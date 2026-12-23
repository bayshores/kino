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
mod camera_op;
pub mod chat;
pub mod check;
pub mod check_facts;
mod clean_background;
mod clip_sounds;
mod color_match;
mod commons;
pub mod connections;
mod controls;
pub mod crew;
mod critique;
mod cut_list;
mod cutout_clear;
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
mod drawn_film;
pub mod edit;
mod explore;
mod explore_grow;
mod face_at_call;
mod film_words;
mod final_gates;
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
mod moment;
mod motion_trace;
mod mouth_curve;
mod move_cutout;
mod move_picks;
mod music_maps;
pub mod needs;
pub mod nobody;
pub mod notes;
mod op_fields;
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
pub mod recorder;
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
mod shoot_op;
mod shot_fix_ops;
pub mod signal;
mod skeleton;
mod snap;
mod sound_code;
mod sound_heard;
mod sound_library;
mod sound_map;
mod sound_rank;
mod sound_search;
mod sound_sheet;
mod soundtrack_finder;
mod speech_measure;
mod stabilize_op;
pub mod stage_media;
mod stage_op;
pub mod status;
mod stop_answer;
mod stop_ask;
mod stop_lines;
mod stop_wait;
pub mod stops;
mod style_spec;
pub mod subject_op;
mod surface_track;
pub mod swarm;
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
        })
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
        let mut report = check_scene(doc, scene, &opts, &ctx)
            .map_err(|e| AgentError::Internal(format!("Quality check failed: {e}")))?;
        font_help::add_glyph_findings(&mut report, doc, scene, &fonts, (None, ctx.real_edit));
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
    use super::*;
    use kino_schema::{
        Board, BoardCrop, BoardFollow, BoardInPoint, BoardPacing, BoardShot, BoardSound,
        BoardSubject, BoardText, create_document,
    };
    use kino_store::global_perf_counters;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use tokio::sync::RwLock as AsyncRwLock;
    use uuid::Uuid;

    pub(crate) fn perf_gate() -> &'static AsyncRwLock<()> {
        static GATE: OnceLock<AsyncRwLock<()>> = OnceLock::new();
        GATE.get_or_init(|| AsyncRwLock::new(()))
    }

    struct TempWorkspace {
        dir: PathBuf,
    }

    impl TempWorkspace {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "kino-agent-test-{tag}-{}",
                &Uuid::new_v4().to_string()[..8]
            ));
            std::fs::create_dir_all(&dir).expect("create temp workspace");
            Self { dir }
        }

        fn service(&self) -> AgentService {
            let mut cfg = ServiceConfig::new(&self.dir);
            cfg.no_outside = true;
            AgentService::open(cfg).expect("open AgentService")
        }
    }

    impl Drop for TempWorkspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    async fn create_sample_project(svc: &AgentService, name: &str) -> String {
        let mut doc = create_document();
        doc.name = name.to_string();
        doc.scenes[0].width = 1280.0;
        doc.scenes[0].height = 720.0;
        doc.scenes[0].duration = 5.0;
        let created = svc
            .store()
            .create_project(doc, None)
            .await
            .expect("create project");
        svc.current_project()
            .set(Some(created.document.id.clone()))
            .expect("set current project");
        created.document.id
    }

    #[tokio::test]
    async fn every_recipe_on_a_field_page_applies() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("field-pages");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Field pages").await;
        let call = |verb, input| svc.call(verb, input, CallerContext::for_channel("test"));
        let base = json!([
            { "op": "add_layer", "layerType": "rectangle", "name": "footage", "properties": { "x": 0, "y": 0, "width": 1280, "height": 720 } },
            { "op": "add_layer", "layerType": "text", "name": "title", "properties": { "text": "Night", "x": 200, "y": 200, "width": 800, "height": 200 } },
            { "op": "add_layer", "layerType": "ellipse", "name": "sun", "properties": { "x": 900, "y": 80, "width": 90, "height": 90 } },
            { "op": "add_layer", "layerType": "rectangle", "name": "panel", "properties": { "x": 560, "y": 200, "width": 300, "height": 300 } },
            { "op": "set_cue", "name": "beat-8", "at": 2 },
        ]);
        let saved = call(ToolVerb::Edit, json!({ "project": pid, "ops": base }))
            .await
            .expect("base layers");
        assert!(saved.ok, "{}", saved.text);
        let mut ran = 0;
        for line in include_str!("field_pages.md").lines() {
            let Some((name, ops)) = line
                .strip_prefix("- ")
                .and_then(|line| line.split_once(": ["))
                .filter(|(_, ops)| ops.starts_with("{\"op\""))
            else {
                continue;
            };
            let ops: Value = serde_json::from_str(&format!("[{ops}"))
                .unwrap_or_else(|why| panic!("{name}: {why}"));
            let tried = call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": ops, "dry_run": true }),
            )
            .await;
            match tried {
                Ok(answer) => assert!(answer.ok, "{name}: {}", answer.text),
                Err(why) => panic!("{name}: {why}"),
            }
            ran += 1;
        }
        assert_eq!(ran, 28);
        let page = call(
            ToolVerb::Library,
            json!({ "topic": "rules", "name": "light", "search": "god-rays" }),
        )
        .await
        .expect("light page");
        assert!(page.text.contains("centerX") && !page.text.contains("rim-light: a thin"));
    }

    #[tokio::test]
    async fn a_name_made_in_an_edit_works_for_its_later_ops_and_programs() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("names-in-one-edit");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Names").await;
        let caller = CallerContext::for_channel("test");
        let word = |name: &str| json!({ "op": "add_layer", "layerType": "text", "name": name, "properties": { "text": name, "z": -1 } });
        let ops = json!([
            word("a"), word("b"), word("tag"),
            { "op": "set_code", "name": "ink", "code": "fn ink(c: vec4f) -> vec4f { return c; }" },
            { "op": "add_layer", "layerType": "rectangle", "name": "page", "properties": { "width": 1280, "height": 720 } },
            { "op": "group_layers", "layers": ["a", "b"], "name": "note" },
            { "op": "update_layer", "layer": "note", "properties": { "opacity": 0.5 } },
            { "op": "add_animation", "layer": "note", "preset": "preset-fade", "start": 0, "duration": 0.5 },
            { "op": "add_animation", "layer": "page", "effect": "program", "start": 0, "duration": 5,
              "code": "//! input note\n//! input tag\n//! use ink\nfn paint(uv: vec2f) -> vec4f { return ink(note(uv)) + tag(uv); }",
              "inputs": { "note": "note", "tag": "tag" } },
        ]);
        let made = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": ops }),
                caller,
            )
            .await
            .expect("one edit");
        assert!(made.ok, "{}", made.text);
        assert!(made.text.contains("ignored z on \"tag\""), "{}", made.text);
        let saved = svc.store().get_project_readonly(&pid).await;
        let doc = &saved.expect("read").expect("project").document;
        let layer = |name: &str| {
            let found = doc.scenes[0].layers.iter().find(|l| l.name == name);
            found.unwrap_or_else(|| panic!("{name}"))
        };
        assert_eq!(
            (layer("note").opacity, layer("note").animations.len()),
            (0.5, 1)
        );
        let program = serde_json::to_value(&layer("page").animations[0]).expect("program");
        let ids = json!({ "note": layer("note").id, "tag": layer("tag").id });
        assert_eq!(program["inputs"], ids, "{program}");

        // A group made as a layer, an empty scene made as long as its layer, a layer moved in
        // time, and a group read by a program with everything in it hidden.
        let send = async |ops: Value| {
            let input = json!({ "project": pid, "ops": ops });
            let caller = CallerContext::for_channel("test");
            svc.call(ToolVerb::Edit, input, caller).await.expect("edit")
        };
        let said = send(json!([
            { "op": "add_scene", "name": "water", "properties": { "id": "water", "duration": 5 } },
            { "op": "add_layer", "scene": "water", "layerType": "text", "name": "drop", "duration": 15,
              "properties": { "text": "drop", "x": 200, "y": 100, "visible": false } },
            { "op": "add_layer", "scene": "water", "layerType": "text", "name": "drip",
              "properties": { "text": "drip", "x": 200, "y": 300, "visible": false } },
            { "op": "add_layer", "scene": "water", "layerType": "group", "name": "words",
              "properties": { "children": ["drop", "drip"], "opacity": 0.5 } },
            { "op": "update_layer", "layer": "drop", "properties": { "x": 10, "y": 20 } },
            { "op": "update_layer", "layer": "drop", "start": 2, "duration": 3 },
            { "op": "add_layer", "scene": "water", "layerType": "rectangle", "name": "sea" },
            { "op": "add_animation", "layer": "sea", "effect": "program", "start": 0, "duration": 5,
              "inputs": { "words": "words" }, "code": "//! input words\nfn paint(uv: vec2f) -> vec4f { return words(uv); }" },
        ]))
        .await;
        for line in [
            "the scene is 15 s long now (was 5 s)",
            "drop is on screen 2-5 s (was 0-15 s)",
            "add_layer group with children -> group_layers",
            "drop is inside the group words, so its x and y count from the group's corner: in the frame it is at 210, 120",
            "words is read by a program but draws nothing",
        ] {
            assert!(said.text.contains(line), "{line}: {}", said.text);
        }
        // letterSpacing is a percentage of the font size, so a pixel value comes out huge.
        let wide = json!([{ "op": "update_layer", "layer": "tag",
            "properties": { "letterSpacing": 60, "fontSize": 200 } }]);
        let said = send(wide).await.text;
        assert!(said.contains("120 px after every letter"), "{said}");
        assert!(said.contains("For 60 px write 30"), "{said}");
        let look = json!({ "project": pid, "targets": ["drop"] });
        let listed = svc.call(ToolVerb::Inspect, look, CallerContext::for_channel("test"));
        let listed = listed.await.expect("inspect").text;
        assert!(listed.contains("2 animations:"), "{listed}");
        assert!(listed.contains("Hide (hide) at 5 s"), "{listed}");

        // A shared piece that changes in a later edit changes the program, and is read back alone.
        let new = json!([{ "op": "set_code", "name": "ink", "code": "fn ink(c: vec4f) -> vec4f { return c * 0.5; }" }]);
        for (verb, input, says) in [
            (
                ToolVerb::Edit,
                json!({ "project": pid, "ops": new }),
                "the piece ink changed, and with it the programs on page",
            ),
            (
                ToolVerb::Inspect,
                json!({ "project": pid, "targets": ["code:ink"] }),
                "return c * 0.5;",
            ),
            (
                ToolVerb::Library,
                json!({ "topic": "op", "name": "velocity" }),
                "\"op\":\"move\"",
            ),
        ] {
            let answer = svc
                .call(verb, input, CallerContext::for_channel("test"))
                .await;
            let answer = answer.expect("an answer");
            assert!(answer.text.contains(says), "{}", answer.text);
        }

        // A new version of a piece that its program cannot use: refused, unless a later op of the
        // same edit gives the layer another program. The old piece may go in that edit too.
        let try_edit = async |ops: Value| {
            let input = json!({ "project": pid, "ops": ops });
            let caller = CallerContext::for_channel("test");
            match svc.call(ToolVerb::Edit, input, caller).await {
                Ok(answer) => (answer.ok, answer.text),
                Err(e) => (false, e.to_string()),
            }
        };
        let other = json!({ "op": "set_code", "name": "ink", "code": "fn dye(c: vec4f) -> vec4f { return c; }" });
        let (ok, said) = try_edit(json!([other])).await;
        assert!(!ok && said.contains("A later op of this edit"), "{said}");
        let gone = json!({ "op": "delete_layer", "layer": "page" });
        let page = json!({ "op": "add_layer", "scene": "s1", "layerType": "rectangle", "name": "sheet",
            "properties": { "width": 1280, "height": 720 } });
        let drawn = json!({ "op": "add_animation", "layer": "sheet", "effect": "program", "start": 0,
            "duration": 5, "code": "//! use ink\nfn paint(uv: vec2f) -> vec4f { return dye(vec4f(uv, 1.0, 1.0)); }" });
        let (ok, said) = try_edit(json!([other, gone, page, drawn])).await;
        assert!(ok, "{said}");
        let none = json!({ "op": "set_code", "name": "ink", "code": null });
        let (ok, said) = try_edit(json!([none, page])).await;
        assert!(!ok && said.contains("still used by sheet"), "{said}");
        let (ok, said) = try_edit(json!([none, { "op": "delete_layer", "layer": "sheet" }])).await;
        assert!(ok, "{said}");
    }

    #[tokio::test]
    async fn status_edit_inspect_check_history_pipeline() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("pipeline");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Launch Promo").await;

        // 1. status (empty scene)
        let st = svc
            .call(ToolVerb::Status, json!({ "project": pid }), caller.clone())
            .await
            .expect("status");
        assert!(st.ok);
        assert_eq!(st.data["rev"], 1);
        assert!(st.text.contains("Launch Promo"));

        // 2. edit with ergonomic aliases + common-mistakes auto-repair (add_text, color:"white", "48px", opacity 80)
        let ed = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "receiptId": "rcpt-001",
                    "ops": [
                        {
                            "op": "add_text",
                            "id": "hero-title",
                            "name": "Hero Title",
                            "text": "Hello Kino",
                            "color": "white",
                            "fontSize": "48px",
                            "fontWeight": "bold",
                            "opacity": 80,
                            "x": 120,
                            "y": 140,
                            "width": 500,
                            "height": 90
                        },
                        {
                            "op": "add_animation",
                            "layer": "Hero Title",
                            "preset": "fade",
                            "start": "0.2s",
                            "duration": "500ms",
                            "easing": "easeOutBack"
                        },
                        { "op": "set_cues", "cues": [
                            { "name": "b1", "time": 0.5, "kind": "beat" },
                            { "name": "b2", "time": 1, "kind": "beat" },
                            { "name": "drop", "time": 1.5, "kind": "marker" },
                            { "name": "b3", "time": 2, "kind": "beat" }
                        ] }
                    ]
                }),
                caller.clone(),
            )
            .await
            .expect("edit");
        assert!(ed.ok, "edit failed: {}", ed.text);
        assert_eq!(ed.data["rev"], 2);
        assert!(!ed.data["fixed"].as_array().unwrap().is_empty());

        // 3. inspect layer at t=0.5s (evaluated frame snapshot)
        let ins = svc
            .call(
                ToolVerb::Inspect,
                json!({ "project": pid, "layer": "L1", "at": 0.5 }),
                caller.clone(),
            )
            .await
            .expect("inspect");
        assert!(ins.ok);
        assert_eq!(ins.data["layer"]["name"], "Hero Title");
        assert_eq!(ins.data["at"], 0.5);
        let fade = &ins.data["layer"]["animations"][0];
        assert_eq!(fade["code"], "A1", "{}", ins.data);
        assert!(fade["from"].is_object() && fade["to"].is_object(), "{fade}");

        // 3b. inspect target forms: filtered cues beside a name (a comma inside [...] stays),
        // selectors, globs, and the original's refusals.
        let inspect = |input: Value| {
            let svc = &svc;
            let caller = caller.clone();
            async move {
                match svc.call(ToolVerb::Inspect, input, caller).await {
                    Ok(r) => (r.ok, r.text, r.data),
                    Err(e) => (false, e.to_string(), Value::Null),
                }
            }
        };
        let (ok, text, data) =
            inspect(json!({ "project": pid, "targets": "cues[kind=beat,from=1],Hero Title" }))
                .await;
        assert!(ok, "{text}");
        assert!(text.starts_with("rev 2\nbeat 2: b2 1, b3 2\n"), "{text}");
        assert_eq!(
            (data["cues"].as_u64(), data["matched"].as_u64()),
            (Some(2), Some(1))
        );
        let (ok, text, _) = inspect(json!({ "project": pid, "ref": "Hero Title" })).await;
        assert!(
            ok && text.contains("inspect has no ref: it takes targets"),
            "{text}"
        );
        let (_, text, _) = inspect(json!({ "project": pid, "target": "cues[from=5]" })).await;
        assert!(text.ends_with("no cues in that time"), "{text}");
        let (ok, text, _) =
            inspect(json!({ "project": pid, "targets": ["cues[kind=drum]"] })).await;
        assert!(
            !ok && text.contains("kind is one of marker, beat"),
            "{text}"
        );
        for selector in [
            "text[fontSize>40]",
            "*[name~=\"hero\"]",
            "hero*",
            "animation[kind=in]",
        ] {
            let (ok, text, data) = inspect(json!({ "project": pid, "targets": [selector] })).await;
            assert!(ok && data["matched"] == 1, "{selector}: {text}");
        }
        let (_, text, data) =
            inspect(json!({ "project": pid, "targets": ["text[fontSize<20]"] })).await;
        assert!(
            text.ends_with("Nothing matched.") && data["matched"] == 0,
            "{text}"
        );
        for (input, says) in [
            (json!({ "targets": ["Hero Titel"] }), "Did you mean"),
            (json!({ "targets": [] }), "targets lists 1 to 10 names"),
            (
                json!({ "targets": ["cuts", "L1"] }),
                "cuts is inspected on its own",
            ),
            (
                json!({ "speech": "Hero Title" }),
                "is a text layer; give the audio",
            ),
        ] {
            let mut input = input;
            input["project"] = json!(pid);
            let (ok, text, _) = inspect(input).await;
            assert!(!ok && text.contains(says), "{says}: {text}");
        }
        let (ok, text, data) =
            inspect(json!({ "project": pid, "targets": ["cuts[from=1]"] })).await;
        assert!(
            ok && text.ends_with(": 0, 0 from 1s\nno cuts: the scene has no video or audio clips")
                && data["cuts"] == 0,
            "{text}"
        );

        // 4. check (155-rule data quality suite)
        let chk = svc
            .call(ToolVerb::Check, json!({ "project": pid }), caller.clone())
            .await
            .expect("check");
        assert!(chk.ok);
        assert!(chk.data["counts"]["error"].is_u64());

        // 5. edit via blocks_bridge (recipe + doodle)
        let blk = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [
                        { "op": "recipe", "name": "headline-reveal", "text": "Rust Engine" },
                        { "op": "doodle", "kind": "underline", "width": 200, "height": 24 }
                    ]
                }),
                caller.clone(),
            )
            .await
            .expect("block edit");
        assert!(blk.ok, "block edit failed: {}", blk.text);
        assert_eq!(blk.data["rev"], 3);
        // The turn's save names the layers it added, so the app can mark them.
        let turns = svc.agent_state().read(&pid).await.expect("state").turns;
        let saved = turns
            .iter()
            .rev()
            .find_map(|t| t.edits.last())
            .expect("an edit record");
        assert!(
            saved["layers"]
                .as_array()
                .is_some_and(|ids| !ids.is_empty()),
            "edit record lists touched layers: {saved}"
        );

        // 6. history list, diff, undo, redo, restore
        let h_list = svc
            .call(
                ToolVerb::History,
                json!({ "project": pid, "action": "list" }),
                caller.clone(),
            )
            .await
            .expect("history list");
        assert!(h_list.ok);
        assert_eq!(h_list.data["rev"], 3);

        let h_diff = svc
            .call(
                ToolVerb::History,
                json!({ "project": pid, "action": "diff", "from": 1, "to": 3 }),
                caller.clone(),
            )
            .await
            .expect("history diff");
        assert!(h_diff.ok);
        assert!(
            !h_diff.data["diff"]["layersAdded"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let h_undo = svc
            .call(
                ToolVerb::History,
                json!({ "project": pid, "action": "undo" }),
                caller.clone(),
            )
            .await
            .expect("history undo");
        assert!(h_undo.ok);
        assert_eq!(h_undo.data["rev"], 4);

        let h_redo = svc
            .call(
                ToolVerb::History,
                json!({ "project": pid, "action": "redo" }),
                caller.clone(),
            )
            .await
            .expect("history redo");
        assert!(h_redo.ok);
        assert_eq!(h_redo.data["rev"], 5);

        let h_restore = svc
            .call(
                ToolVerb::History,
                json!({ "project": pid, "action": "restore", "rev": 2 }),
                caller.clone(),
            )
            .await
            .expect("history restore");
        assert!(h_restore.ok);
        assert_eq!(h_restore.data["rev"], 6);
    }

    #[tokio::test]
    async fn edit_dry_run_and_retry_cache() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("retry");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Retry Test").await;

        // Dry run validates without incrementing revision.
        let dry = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "dryRun": true,
                    "ops": [{ "op": "add_rect", "name": "Card", "width": 200, "height": 100 }]
                }),
                caller.clone(),
            )
            .await
            .expect("dry run");
        assert!(dry.ok);
        assert_eq!(dry.data["dryRun"], true);
        assert_eq!(dry.data["rev"], 1);

        // Bad op caches under E1 and gives fix hint.
        let bad = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [{ "op": "totally_fake_op" }]
                }),
                caller.clone(),
            )
            .await
            .expect("bad op response");
        assert!(!bad.ok);
        let retry_id = bad.data["retryId"].as_str().expect("retryId").to_string();
        assert!(retry_id.starts_with('E'));

        // Retry with patched ops succeeds.
        let retried = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "retry": retry_id,
                    "ops": [{ "op": "add_rect", "name": "Fixed Card", "width": 160, "height": 80 }]
                }),
                caller.clone(),
            )
            .await
            .expect("retry edit");
        assert!(retried.ok);
        assert_eq!(retried.data["rev"], 2);
    }

    #[tokio::test]
    async fn a_note_goes_working_fixed_and_back_and_always_holds_for_later_edits() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("note-life");
        let svc = ws.service();
        let you = CallerContext::for_channel("desktop");
        let agent = CallerContext::for_channel("mcp");
        let pid = create_sample_project(&svc, "Note Life").await;
        let notes = |input: serde_json::Value, caller: CallerContext| {
            let svc = &svc;
            let mut input = input;
            input["project"] = json!(pid);
            async move { svc.call(ToolVerb::Notes, input, caller).await }
        };
        let note_of = |state: &kino_store::AgentState| state.notes[0].clone();
        notes(
            json!({ "action": "add", "text": "Bigger logo", "time": 1.0 }),
            you.clone(),
        )
        .await
        .expect("add");
        svc.agent_state()
            .update(&pid, |s| {
                s.inbox.push(json!({ "text": "N1", "noteId": "N1" }))
            })
            .await
            .expect("inbox");
        // The agent's next call reads the note: working.
        notes(json!({ "action": "list" }), agent.clone())
            .await
            .expect("list");
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(note_of(&state)["status"], "seen");
        // Its reply says fixed; Not yet sends it back with an inbox line the person's call keeps.
        notes(
            json!({ "action": "reply", "id": "N1", "text": "Done" }),
            agent.clone(),
        )
        .await
        .expect("reply");
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(note_of(&state)["status"], "addressed");
        // A note about a pointed range keeps [start, end] and starts at its time.
        let ranged = notes(
            json!({ "action": "add", "text": "Too slow here", "range": [2.1, 3.4] }),
            you.clone(),
        )
        .await
        .expect("range note");
        assert_eq!(ranged.data["note"]["range"], json!([2.1, 3.4]));
        assert_eq!(ranged.data["note"]["time"], json!(2.1));
        assert!(ranged.text.contains("@2.1-3.4"), "{}", ranged.text);
        let backwards = notes(
            json!({ "action": "add", "text": "x", "range": [3.0, 1.0] }),
            you.clone(),
        )
        .await;
        assert!(backwards.is_err());
        // A note pinned on the frame keeps its spot, and the agent reads where it points.
        let pinned = notes(
            json!({ "action": "add", "text": "Logo too big", "time": 1.0,
                    "area": { "x": 640, "y": 360, "width": 1, "height": 1 } }),
            you.clone(),
        )
        .await
        .expect("pinned note");
        assert_eq!(pinned.data["note"]["point"], json!({ "x": 640, "y": 360 }));
        assert!(pinned.text.contains("area 640,360 1×1"), "{}", pinned.text);
        let listed = notes(json!({ "action": "list" }), agent.clone())
            .await
            .expect("list pinned");
        assert!(listed.text.contains("area 640,360 1×1"), "{}", listed.text);
        let bad_area = notes(
            json!({ "action": "add", "text": "x", "area": { "x": 1, "y": 1, "width": 0, "height": 1 } }),
            you.clone(),
        )
        .await;
        assert!(bad_area.is_err());
        notes(json!({ "action": "reopen", "id": "N1" }), you.clone())
            .await
            .expect("reopen");
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(note_of(&state)["status"], "open");
        assert!(state.inbox.iter().any(|i| i["text"] == "N1 not fixed yet"));
        // Always is the person's switch; Looks good closes the note and ends always.
        let refused = notes(
            json!({ "action": "always", "id": "N1", "on": true }),
            agent.clone(),
        )
        .await;
        assert!(refused.is_err());
        notes(
            json!({ "action": "always", "id": "N1", "on": true }),
            you.clone(),
        )
        .await
        .expect("always");
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(note_of(&state)["always"], true);
        notes(json!({ "action": "resolve", "id": "N1" }), you.clone())
            .await
            .expect("resolve");
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(note_of(&state)["status"], "resolved");
        assert_eq!(note_of(&state)["always"], false);
    }

    #[tokio::test]
    async fn the_person_answers_stopped_edits_and_material_needs() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("stopped-needs");
        let svc = ws.service();
        let you = CallerContext::for_channel("desktop");
        let agent = CallerContext::for_channel("mcp");
        let pid = create_sample_project(&svc, "Needs").await;
        // An always note keeps the logo: the agent's edit that deletes it is stopped as S1.
        let call = |verb: ToolVerb, input: serde_json::Value, caller: CallerContext| {
            let svc = &svc;
            let mut input = input;
            input["project"] = json!(pid);
            async move { svc.call(verb, input, caller).await }
        };
        call(
            ToolVerb::Edit,
            json!({ "ops": [{ "op": "add_rect", "name": "Logo", "width": 200, "height": 100 }] }),
            agent.clone(),
        )
        .await
        .expect("add logo");
        call(
            ToolVerb::Notes,
            json!({ "action": "add", "text": "Keep the logo" }),
            you.clone(),
        )
        .await
        .expect("note");
        let early = call(
            ToolVerb::Notes,
            json!({ "action": "keep", "id": "N1", "layers": ["Logo"] }),
            agent.clone(),
        )
        .await
        .unwrap_err();
        assert!(
            early
                .to_string()
                .contains("does not hold for the whole video")
        );
        call(
            ToolVerb::Notes,
            json!({ "action": "always", "id": "N1", "on": true }),
            you.clone(),
        )
        .await
        .expect("always");
        let linked = call(
            ToolVerb::Notes,
            json!({ "action": "keep", "id": "N1", "layers": ["Logo"] }),
            agent.clone(),
        )
        .await
        .expect("keep");
        assert!(
            linked.text.lines().any(|l| l == "N1 keeps L1 Logo"),
            "{}",
            linked.text
        );
        let delete = json!({ "ops": [{ "op": "delete_layer", "layer": "Logo" }] });
        let mut dry = delete.clone();
        dry["dryRun"] = json!(true);
        let dry = call(ToolVerb::Edit, dry, agent.clone()).await.expect("dry");
        assert_eq!(dry.error_code.as_deref(), Some("kept"), "{}", dry.text);
        assert!(
            svc.agent_state()
                .read(&pid)
                .await
                .unwrap()
                .stopped
                .is_empty()
        );
        let stopped = call(ToolVerb::Edit, delete.clone(), agent.clone())
            .await
            .expect("stopped edit");
        assert!(
            stopped.text.starts_with(
                "Not saved: L1 Logo is kept by N1 \"Keep the logo\", which holds for the whole video. The person was asked (S1);"
            ),
            "{}",
            stopped.text
        );
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(state.stopped[0]["summary"], "delete Logo");
        assert_eq!(state.next_stopped, 2);
        let kept = svc
            .call(
                ToolVerb::Notes,
                json!({ "project": pid, "action": "stopped", "id": "S1", "answer": "keep" }),
                you.clone(),
            )
            .await
            .expect("keep");
        assert_eq!(kept.text, "S1 kept");
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert!(state.stopped.is_empty());

        let asked = svc
            .call(ToolVerb::Notes, json!({ "project": pid, "action": "needs", "items": [{
                "what": "a close shot of the product", "why": "the hook needs a detail shot",
                "ask": "Do you have a close shot of the product?",
                "options": [{ "do": "crop the wide shot to the label", "cost": "softer picture", "recommended": true },
                            { "do": "draw the label as a vector card", "cost": "looks drawn" }] }] }), agent.clone())
            .await
            .expect("needs");
        // The agent's call also hears the person's answer to S1 from its inbox.
        assert!(
            asked.text.contains("[inbox] you asked to keep L1 Logo"),
            "{}",
            asked.text
        );
        assert!(asked.text.contains("M1 asked"), "{}", asked.text);
        let refused = svc
            .call(
                ToolVerb::Notes,
                json!({ "project": pid, "action": "needs", "id": "M1", "answer": "drop" }),
                agent.clone(),
            )
            .await;
        assert!(refused.is_err());
        let picked = svc
            .call(
                ToolVerb::Notes,
                json!({ "project": pid, "action": "needs", "id": "M1", "answer": "option 2" }),
                you.clone(),
            )
            .await
            .expect("answer");
        assert_eq!(picked.data["need"]["status"], "planned");
        assert_eq!(picked.data["need"]["answer"]["option"], 2);
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert!(state.inbox.iter().any(|i| i["needId"] == "M1"));
        // A final render waits while the picked option is not made (needs_open); the person's
        // own render goes ahead.
        let doc = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .expect("read")
            .expect("project")
            .document;
        let scene = doc.scenes[0].clone();
        let gate = needs::needs_gate(&state, &agent, &doc, &scene, false, None, || false)
            .expect("refused");
        assert_eq!(gate.error_code.as_deref(), Some("needs_open"));
        assert_eq!(
            gate.text,
            "Not finished: M1 make option 2 (a close shot of the product)."
        );
        assert!(needs::needs_gate(&state, &you, &doc, &scene, false, None, || false).is_none());
        let unmade = call(
            ToolVerb::Notes,
            json!({ "action": "needs", "id": "M1", "status": "made" }),
            agent.clone(),
        )
        .await
        .unwrap_err();
        assert!(
            unmade
                .to_string()
                .contains("made needs layers: the layers that do option 2 (names or codes)."),
            "{unmade}"
        );
        let made = call(
            ToolVerb::Notes,
            json!({ "action": "needs", "id": "M1", "status": "made", "layers": ["Logo"] }),
            agent.clone(),
        )
        .await
        .expect("made");
        assert_eq!(
            made.text.lines().last(),
            Some("M1 made (L1) · all needs done"),
            "{}",
            made.text
        );
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert!(needs::needs_gate(&state, &agent, &doc, &scene, false, None, || false).is_none());
        // A brief-led video of 15 s or more with footage, never checked: needs_unchecked.
        let fresh = kino_store::AgentState {
            brief: Some(json!({ "goal": "a launch video" })),
            ..Default::default()
        };
        let mut long = scene.clone();
        long.duration = 20.0;
        long.layers[0].layer_type = kino_schema::LayerType::Video;
        long.layers[0].src = "/api/media/clip.mp4".into();
        long.layers[0].visible = true;
        let unchecked = needs::needs_gate(&fresh, &agent, &doc, &long, false, None, || false)
            .expect("unchecked");
        assert_eq!(unchecked.error_code.as_deref(), Some("needs_unchecked"));
    }

    async fn edit_call(svc: &AgentService, input: serde_json::Value) -> ToolResponse {
        let caller = CallerContext::for_channel("test");
        svc.call(ToolVerb::Edit, input, caller)
            .await
            .expect("edit call")
    }

    #[tokio::test]
    async fn edit_refuses_fields_kino_does_not_have_and_saves_nothing() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("unknown-fields");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Fields").await;
        let made = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "add_text", "name": "Title", "text": "Hi" }] }),
        )
        .await;
        assert!(made.ok, "{}", made.text);
        assert_eq!(made.data["rev"], 2);

        // A layer property that is not a field is named, with the closest real one.
        let timed = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "update_layers", "layers": ["Title"], "properties": { "startTime": 3 } }
            ] }),
        )
        .await;
        assert!(!timed.ok);
        assert!(timed.text.contains("\"startTime\""), "{}", timed.text);
        let near = timed.data["suggestions"].as_array().expect("suggestions");
        assert!(!near.is_empty());
        let typo = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "update_layer", "layer": "Title", "properties": { "fontSise": 40 } }
            ] }),
        )
        .await;
        assert_eq!(typo.data["suggestions"][0], "fontSize");

        // An op field the op does not have is refused too.
        let flags = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "set_layer_flags", "layers": ["Title"], "hiden": true }
            ] }),
        )
        .await;
        assert!(!flags.ok);
        assert!(flags.text.contains("\"hiden\""), "{}", flags.text);

        // Nothing was saved: the next good edit still starts from revision 2.
        let good = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "update_layer", "layer": "Title", "properties": { "font-size": 40 } }
            ] }),
        )
        .await;
        assert!(good.ok, "{}", good.text);
        assert_eq!(good.data["beforeRev"], 2);
        assert!(good.text.contains("font-size -> fontSize"), "{}", good.text);
    }

    #[tokio::test]
    async fn a_waiver_that_matches_nothing_says_where_its_code_is() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("idle-waiver");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Waivers").await;
        let words = "Many more words than anyone could ever read in a fifth of a second";
        let made = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "add_text", "name": "Quick", "text": words, "start": 1, "duration": 0.2 },
                { "op": "add_text", "name": "Slow", "text": "Hi", "y": 200 }
            ] }),
        )
        .await;
        assert!(made.ok, "{}", made.text);
        let waive = async |code: &str, target: &str| {
            let op =
                json!({ "op": "waive_check", "code": code, "target": target, "reason": "meant" });
            let done = edit_call(&svc, json!({ "project": pid, "ops": [op] })).await;
            assert!(done.ok, "{}", done.text);
            done.text
        };
        let text = waive("reading_time", "Slow").await;
        assert!(
            text.contains("waive_check reading_time on L2 waives nothing: reading_time is on L1"),
            "{text}"
        );
        let text = waive("jump_cut", "Slow").await;
        assert!(text.contains("no finding has jump_cut now"), "{text}");
        let text = waive("reading_time", "Quick").await;
        assert!(!text.contains("waives nothing"), "{text}");
    }

    #[tokio::test]
    async fn edit_retry_applies_fix_by_op_number() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("retry-fix");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Fix").await;
        // Each round uses its own layer name, so a name never matches two layers.
        let ops_for = |name: &str| {
            json!([
                { "op": "add_rect", "name": name, "width": 200, "height": 100 },
                { "op": "update_layers", "layers": [name], "properties": { "startTime": 3 } }
            ])
        };
        let two_ops = ops_for("Card");

        // A field patch: op 1 gets a real property, op 0 stays as sent.
        let bad = edit_call(&svc, json!({ "project": pid, "ops": two_ops })).await;
        assert_eq!(bad.data["opIndex"], 1);
        let code = bad.data["retryId"].as_str().expect("retryId").to_string();
        assert_eq!(
            bad.next.as_deref(),
            Some(r#"library {"topic":"op","name":"update_layers"}"#)
        );
        // The `kino` command is a new process for every call, so the retry uses a new service.
        let fixed = edit_call(
            &ws.service(),
            json!({ "retry": code, "fix": { "1": { "properties": { "opacity": 0.5 } } } }),
        )
        .await;
        assert!(fixed.ok, "{}", fixed.text);
        assert_eq!(fixed.data["opsApplied"], 2);
        assert!(fixed.text.contains("retried"), "{}", fixed.text);
        let doc = svc
            .store()
            .get_project(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        assert_eq!(doc.scenes[0].layers[0].opacity, 0.5);

        // null drops the op.
        let bad = edit_call(&svc, json!({ "project": pid, "ops": ops_for("Dot") })).await;
        let code = bad.data["retryId"].as_str().expect("retryId").to_string();
        let dropped = edit_call(&svc, json!({ "retry": code, "fix": { "1": null } })).await;
        assert!(dropped.ok, "{}", dropped.text);
        assert_eq!(dropped.data["opsApplied"], 1);

        // A field set to null is removed, and a fix without retry is refused.
        let bad = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Bar", "zorder": 3 }] }),
        )
        .await;
        assert!(!bad.ok);
        let code = bad.data["retryId"].as_str().expect("retryId").to_string();
        let removed = edit_call(
            &svc,
            json!({ "retry": code, "fix": { "0": { "zorder": null } } }),
        )
        .await;
        assert!(removed.ok, "{}", removed.text);
        let caller = CallerContext::for_channel("test");
        let alone = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "fix": { "0": null } }),
                caller,
            )
            .await;
        assert!(alone.is_err());

        // The whole edit sent again beside its code replaces it: no layer is made twice.
        let whole = |x: Value| {
            json!([{ "op": "add_layer", "layerType": "rectangle", "name": "Once",
                "properties": { "x": x, "y": 10, "width": 20, "height": 20 } }])
        };
        let bad = edit_call(&svc, json!({ "project": pid, "ops": whole(json!("left")) })).await;
        assert!(!bad.ok, "{}", bad.text);
        let sent = json!({ "project": pid, "retry": bad.data["retryId"],
            "fix": { "0": { "properties": { "x": 10 } } }, "ops": whole(json!(10)) });
        let again = edit_call(&svc, sent).await;
        assert!(again.ok, "{}", again.text);
        let entry = svc.store().get_project(&pid).await.unwrap().unwrap();
        let layers = &entry.document.scenes[0].layers;
        assert_eq!(layers.iter().filter(|l| l.name == "Once").count(), 1);
    }

    #[tokio::test]
    async fn library_fonts_like_ranks_installed_faces_by_the_lettering() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("fonts-like");
        let svc = ws.service();
        let picture = ws.dir.join("title.png");
        crate::font_like::tests::drawn("HAMBURGEFONS", 700.0)
            .save(&picture)
            .expect("picture");
        let like = |input: Value| {
            let svc = &svc;
            async move {
                svc.call(ToolVerb::Library, input, CallerContext::for_channel("test"))
                    .await
            }
        };
        let found =
            like(json!({ "topic": "fonts", "like": picture.to_string_lossy(), "count": 3 }))
                .await
                .expect("fonts like");
        let first = found.text.lines().nth(2).unwrap_or_default();
        assert!(
            found.text.starts_with(&format!(
                "fonts like the lettering in {}",
                picture.display()
            )),
            "{}",
            found.text
        );
        assert!(
            found
                .text
                .contains("the largest of 1 lettering box kino found"),
            "{}",
            found.text
        );
        assert!(
            first.starts_with("1. Inter 700 (distance "),
            "{}",
            found.text
        );
        assert!(
            first.ends_with("set_font {layerIds:[\"<layer>\"], family:\"Inter\", weight:700}"),
            "{first}"
        );
        assert!(
            found.text.contains("faces measured on \"HAMBURGEFONS\""),
            "{}",
            found.text
        );
        assert_eq!(found.data["fonts"].as_array().map(Vec::len), Some(3));
        // A relative path is refused with the original's words.
        let wrong = like(json!({ "topic": "fonts", "like": "title.png" })).await;
        let error = wrong.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(
            error.contains("like takes an absolute path of a picture"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn edit_set_font_sets_text_layers_and_notes_the_rest() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("set-font");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Fonts").await;
        let made = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "add_text", "name": "Headline", "text": "Hello" },
                { "op": "add_rect", "name": "Box", "width": 100, "height": 100 }
            ] }),
        )
        .await;
        assert!(made.ok, "{}", made.text);
        let set = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "set_font", "layers": ["Headline", "Box"], "family": "Montserrat", "weight": 700 }
            ] }),
        )
        .await;
        assert!(set.ok, "{}", set.text);
        assert!(set.text.contains("skipped Box"), "{}", set.text);
        let doc = svc
            .store()
            .get_project(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        let headline = &doc.scenes[0].layers[0];
        assert_eq!(headline.font_family, "Montserrat");
        assert_eq!(headline.font_weight, 700.0);
        // Only shapes: refused, nothing saved.
        let none = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "set_font", "layers": ["Box"], "family": "Inter" }
            ] }),
        )
        .await;
        assert!(!none.ok);
        assert!(none.text.contains("text layers"), "{}", none.text);

        // A family of kino's font catalog this app lacks: its commit-pinned face is fetched from
        // the (stub) font host, checked against its SHA-256, kept under <data>/fonts/faces with the
        // original's face record, and set as the layer's fontSource; a face that does not match its
        // checksum refuses the op.
        let ws = TempWorkspace::new("catalog-font");
        let font = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/Inter-400.ttf"
        ))
        .expect("test font");
        let sha = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&font));
        let commit = "e1ba5d9a00000000000000000000000000000000";
        let row = |id: &str, family: &str, sha: &str| {
            json!({ "id": id, "family": family, "version": "1.0.0", "source": "https://github.com/o/r",
                "commit": commit, "category": "sans-serif",
                "license": { "type": "OFL-1.1", "text": "SIL Open Font License 1.1" },
                "faces": [{ "weight": 400, "style": "normal", "file": format!("{id}.ttf"), "bytes": font.len(), "sha256": sha }] })
        };
        let assets = ws.dir.join("repo/assets");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::write(
            assets.join("foundry-fonts.json"),
            serde_json::to_vec(&json!({ "version": 1, "families": [
                row("testface", "Testface", &sha),
                row("badface", "Badface", &"0".repeat(64)),
            ] }))
            .unwrap(),
        )
        .unwrap();
        let url = |id: &str| format!("https://raw.githubusercontent.com/o/r/{commit}/{id}.ttf");
        *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = Some(
            [
                (url("testface"), font.clone()),
                (url("badface"), font.clone()),
            ]
            .into_iter()
            .collect(),
        );
        let mut cfg = ServiceConfig::new(&ws.dir);
        cfg.repo_root = Some(ws.dir.join("repo"));
        let svc = AgentService::open(cfg).expect("open AgentService");
        let pid = create_sample_project(&svc, "Catalog").await;
        let set = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "add_text", "name": "Headline", "text": "Hello" },
                { "op": "set_font", "layers": ["Headline"], "family": "testface", "weight": 700 }
            ] }),
        )
        .await;
        assert!(set.ok, "{}", set.text);
        assert!(
            set.text
                .contains("Testface has no weight 700: set 400, its nearest"),
            "{}",
            set.text
        );
        let doc = svc
            .store()
            .get_project(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        let headline = &doc.scenes[0].layers[0];
        assert_eq!(
            (
                headline.font_family.as_str(),
                headline.font_source.as_str(),
                headline.font_weight
            ),
            (
                "Testface",
                "/api/fonts/fs-testface--1.0.0--400-normal.ttf",
                400.0
            )
        );
        let faces = ws.dir.join("fonts/faces");
        assert!(faces.join(format!("{sha}.ttf")).is_file());
        let mut fonts = kino_text::FontRegistry::with_bundled();
        crate::stage_media::StageMedia::new(svc.media()).register_fonts(&mut fonts, &doc);
        assert!(
            fonts
                .entries()
                .iter()
                .any(|e| e.id == "testface/1.0.0/400/normal/latin"),
            "the kept face is drawn"
        );
        // Kept: no second fetch (the host is gone).
        *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = None;
        let again = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "set_font", "layers": ["Headline"], "family": "Testface" }] }),
        )
        .await;
        assert!(again.ok, "{}", again.text);
        // A weight the catalog lacks, named on the layer: the receipt says the face drawn now and
        // the one call that loads the nearest.
        let heavy = json!({ "op": "update_layer", "layer": "Headline", "properties": { "fontWeight": 700 } });
        let heavy = edit_call(&svc, json!({ "project": pid, "ops": [heavy] })).await;
        assert!(
            heavy.text.contains("asks Testface 700, not loaded: drawn in Testface 400 now (Testface loaded here: 400); kino's font catalog has Testface 400: set_font {layers:[")
                && heavy.text.contains("], family:\"Testface\", weight:400} loads the nearest"),
            "{}",
            heavy.text
        );
        *crate::font_catalog::tests::FONT_HOST.lock().unwrap() =
            Some([(url("badface"), font.clone())].into_iter().collect());
        let bad = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "set_font", "layers": ["Headline"], "family": "Badface" }] }),
        )
        .await;
        assert!(
            !bad.ok
                && bad
                    .text
                    .contains("Font download did not match the catalog's checksum."),
            "{}",
            bad.text
        );

        // A Google family of the Fontsource list: the list, the family's detail and the face
        // files of the subsets the layer's text uses are fetched once from the (stub) hosts and
        // kept; with no weight asked, the fetched nearest weight is written to the layer.
        let other = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/Inter-500.ttf"
        ))
        .expect("test font");
        let jsdelivr = "https://cdn.jsdelivr.net/fontsource/fonts/stub-sans@5.0.1";
        let stub_host: std::collections::HashMap<String, Vec<u8>> =
            [
                (
                    crate::fontsource::CATALOG_URL.to_string(),
                    serde_json::to_vec(&json!([{ "id": "stub-sans", "family": "Stub Sans", "type": "google",
                        "subsets": ["latin", "cyrillic"], "weights": [400], "styles": ["normal"],
                        "defSubset": "latin", "category": "sans-serif", "license": "OFL-1.1" }]))
                    .unwrap(),
                ),
                (
                    "https://api.fontsource.org/v1/fonts/stub-sans".to_string(),
                    serde_json::to_vec(&json!({ "id": "stub-sans", "family": "Stub Sans", "type": "google",
                        "subsets": ["latin", "cyrillic"], "weights": [400], "styles": ["normal"],
                        "defSubset": "latin", "npmVersion": "5.0.1", "license": { "type": "OFL-1.1", "url": "https://x" },
                        "variants": { "400": { "normal": { "latin": {}, "cyrillic": {} } } },
                        "unicodeRange": { "latin": "U+0000-00FF", "cyrillic": "U+0400-04FF" } }))
                    .unwrap(),
                ),
                (format!("{jsdelivr}/latin-400-normal.ttf"), font.clone()),
                (format!("{jsdelivr}/cyrillic-400-normal.ttf"), other.clone()),
            ]
            .into_iter()
            .collect();
        *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = Some(stub_host);
        // A sketch loads the faces it names before it is drawn, and says which it could not.
        {
            let ws = TempWorkspace::new("sketch-font");
            let svc = AgentService::open(ServiceConfig::new(&ws.dir)).expect("open AgentService");
            let pid = create_sample_project(&svc, "Sketch").await;
            let kept = svc
                .store()
                .get_project_readonly(&pid)
                .await
                .unwrap()
                .unwrap()
                .document;
            let state = svc.agent_state().read(&pid).await.unwrap();
            let mut sketches = Vec::new();
            for family in ["Stub Sans", "Nofont"] {
                let op = json!({ "op": "add_layer", "layerType": "text", "name": "Idea",
                "properties": { "text": "Hi", "fontFamily": family } });
                let scene = &kept.scenes[0].id;
                let made = crate::try_clips::document_with(&svc, &kept, &state, scene, &[op]).await;
                sketches.push(made.expect("a sketch"));
            }
            let idea = sketches[0].scenes[0]
                .layers
                .iter()
                .find(|l| l.name == "Idea");
            assert_eq!(
                idea.map(|l| l.font_source.as_str()),
                Some("/api/fonts/fs-stub-sans--5.0.1--400-normal.ttf")
            );
            assert_eq!(
                crate::face_at_call::missing_line(&svc, &kept, sketches.iter()).as_deref(),
                Some("Fonts that could not be loaded: Nofont 400 (drawn in Inter 400).")
            );
        }
        // A layer naming a catalog face at a weight it has: the face is fetched and set at once.
        let named = json!({ "op": "add_layer", "layerType": "text", "name": "Sub",
            "properties": { "text": "Hi", "fontFamily": "Stub Sans" } });
        let named = edit_call(&svc, json!({ "project": pid, "ops": [named] })).await;
        assert!(
            named.text.contains(
                "Stub Sans 400 loaded from kino's font catalog (it drew in Inter 400 until now)"
            ),
            "{}",
            named.text
        );
        let doc = svc.store().get_project(&pid).await.unwrap().unwrap();
        let sub = doc.document.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Sub");
        assert_eq!(
            sub.map(|l| l.font_source.as_str()),
            Some("/api/fonts/fs-stub-sans--5.0.1--400-normal.ttf")
        );
        let google = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "add_layer", "layerType": "text", "name": "Title",
                  "properties": { "text": "\u{41f}\u{440}\u{438} Hi", "fontWeight": 700 } },
                { "op": "set_font", "layers": ["Title"], "family": "stub sans" }
            ] }),
        )
        .await;
        assert!(google.ok, "{}", google.text);
        let doc = svc
            .store()
            .get_project(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        let title = doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Title")
            .unwrap();
        assert_eq!(
            (
                title.font_family.as_str(),
                title.font_source.as_str(),
                title.font_weight
            ),
            (
                "Stub Sans",
                "/api/fonts/fs-stub-sans--5.0.1--400-normal.ttf",
                400.0
            )
        );
        let other_sha = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&other));
        assert!(
            faces.join(format!("{other_sha}.ttf")).is_file(),
            "the cyrillic subset is kept"
        );
        assert!(ws.dir.join("fonts/catalog.json").is_file());
        assert!(ws.dir.join("fonts/details/stub-sans--5.0.1.json").is_file());
        // Kept: the hosts are gone and the same face is set again; a name neither here nor in
        // the catalog is refused, and a class word is named as one.
        *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = None;
        let again = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "set_font", "layers": ["Title"], "family": "Stub Sans" }] }),
        )
        .await;
        assert!(again.ok, "{}", again.text);
        for (name, said) in [
            (
                "Nofont",
                "Font \u{201c}Nofont\u{201d} is unavailable. Connect to download it",
            ),
            ("condensed", "is a kind of font, not a family name"),
        ] {
            let refused = edit_call(
                &svc,
                json!({ "project": pid, "ops": [{ "op": "set_font", "layers": ["Title"], "family": name }] }),
            )
            .await;
            assert!(
                !refused.ok && refused.text.contains(said),
                "{}",
                refused.text
            );
        }

        // Text no face here draws (Thai in Inter) fetches its Noto family's subsets from the
        // (stub) hosts at its weight nearest 400, and renders register the kept face.
        let ws = TempWorkspace::new("glyph-fallback");
        let thai = "https://cdn.jsdelivr.net/fontsource/fonts/noto-sans-thai@2.0.0";
        *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = Some(
            [
                (
                    crate::fontsource::CATALOG_URL.to_string(),
                    serde_json::to_vec(&json!([{ "id": "noto-sans-thai", "family": "Noto Sans Thai", "type": "google",
                        "subsets": ["latin", "thai"], "weights": [100, 400, 900], "styles": ["normal"],
                        "defSubset": "latin", "category": "sans-serif", "license": "OFL-1.1" }]))
                    .unwrap(),
                ),
                (
                    "https://api.fontsource.org/v1/fonts/noto-sans-thai".to_string(),
                    serde_json::to_vec(&json!({ "id": "noto-sans-thai", "family": "Noto Sans Thai", "type": "google",
                        "subsets": ["latin", "thai"], "weights": [100, 400, 900], "styles": ["normal"],
                        "defSubset": "latin", "npmVersion": "2.0.0", "license": { "type": "OFL-1.1", "url": "https://x" },
                        "variants": { "400": { "normal": { "latin": {}, "thai": {} } } },
                        "unicodeRange": { "latin": "U+0000-00FF", "thai": "U+0E00-0E7F" } }))
                    .unwrap(),
                ),
                (format!("{thai}/latin-400-normal.ttf"), font.clone()),
                (format!("{thai}/thai-400-normal.ttf"), other.clone()),
            ]
            .into_iter()
            .collect(),
        );
        let svc = AgentService::open(ServiceConfig::new(&ws.dir)).expect("open AgentService");
        let pid = create_sample_project(&svc, "Fallback").await;
        let sawasdee = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "text", "name": "Hello",
                "properties": { "text": "Hi \u{e2a}\u{e27}\u{e31}\u{e2a}" } }] }),
        )
        .await;
        *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = None;
        assert!(sawasdee.ok, "{}", sawasdee.text);
        assert!(
            ws.dir
                .join("fonts/faces")
                .join(format!("{other_sha}.ttf"))
                .is_file(),
            "the thai subset is kept"
        );
        let doc = svc
            .store()
            .get_project(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        let mut fonts = kino_text::FontRegistry::with_bundled();
        crate::stage_media::StageMedia::new(svc.media()).register_fonts(&mut fonts, &doc);
        assert!(
            fonts
                .entries()
                .iter()
                .any(|e| e.id == "noto-sans-thai/2.0.0/400/normal/thai"),
            "{:?}",
            fonts.entries().iter().map(|e| &e.id).collect::<Vec<_>>()
        );

        // A catalog face that lacks a character of the text ("∞") is set anyway, with only that
        // character drawn in the first font whose glyphs have it (`missingCharactersHelp`): Noto
        // Sans Symbols 2 lists "∞" in its range and its (stub) file has none, so it is fetched and
        // left out. A character no font has refuses the op with the original's sentence.
        let ws = TempWorkspace::new("missing-characters");
        let hebrew = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/test-fixtures/fonts/noto-sans-hebrew-400-normal.ttf"
        ))
        .expect("test font");
        // A repository font whose glyphs have "∞" (the bundled faces have none).
        let infinity = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../kino-ui/fonts/PlusJakartaSans-Bold.ttf"
        ))
        .expect("test font");
        let family = |id: &str, name: &str, category: &str, ranges: Value| {
            let subsets: Vec<String> = ranges.as_object().unwrap().keys().cloned().collect();
            let first = subsets[0].clone();
            let row = json!({ "id": id, "family": name, "type": "google", "subsets": subsets,
                "weights": [400], "styles": ["normal"], "defSubset": first, "category": category,
                "license": "OFL-1.1" });
            let mut detail = row.clone();
            detail["npmVersion"] = json!("1.0.0");
            detail["license"] = json!({ "type": "OFL-1.1", "url": "https://x" });
            detail["variants"] = json!({ "400": { "normal": subsets.iter().map(|s| (s.clone(), json!({}))).collect::<serde_json::Map<_, _>>() } });
            detail["unicodeRange"] = ranges;
            (row, detail)
        };
        let fams = [
            family(
                "stub-display",
                "Stub Display",
                "display",
                json!({ "latin": "U+0000-00FF" }),
            ),
            family(
                "noto-sans-symbols-2",
                "Noto Sans Symbols 2",
                "sans-serif",
                json!({ "symbols": "U+2200-22FF" }),
            ),
            family(
                "roboto",
                "Roboto",
                "sans-serif",
                json!({ "latin": "U+0000-00FF", "math": "U+2200-22FF" }),
            ),
        ];
        let cdn = |id: &str, subset: &str| {
            format!("https://cdn.jsdelivr.net/fontsource/fonts/{id}@1.0.0/{subset}-400-normal.ttf")
        };
        let mut host: std::collections::HashMap<String, Vec<u8>> = [
            (
                crate::fontsource::CATALOG_URL.to_string(),
                serde_json::to_vec(&fams.iter().map(|f| f.0.clone()).collect::<Vec<_>>()).unwrap(),
            ),
            (cdn("stub-display", "latin"), other.clone()),
            (cdn("noto-sans-symbols-2", "symbols"), hebrew),
            (cdn("roboto", "latin"), font.clone()),
            (cdn("roboto", "math"), infinity),
        ]
        .into_iter()
        .collect();
        for (row, detail) in &fams {
            host.insert(
                format!(
                    "https://api.fontsource.org/v1/fonts/{}",
                    row["id"].as_str().unwrap()
                ),
                serde_json::to_vec(detail).unwrap(),
            );
        }
        *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = Some(host);
        let svc = AgentService::open(ServiceConfig::new(&ws.dir)).expect("open AgentService");
        let pid = create_sample_project(&svc, "Glyphs").await;
        let glow = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "add_text", "name": "Title", "text": "GLOW +\u{221e}" },
                { "op": "set_font", "layers": ["Title"], "family": "Stub Display" }
            ] }),
        )
        .await;
        assert!(
            glow.ok && glow.text.contains(
                "op 1 set_font set Stub Display. Stub Display does not include \"\u{221e}\". Fonts with it (glyphs checked): Roboto 400 (fontSource /api/fonts/fs-roboto--1.0.0--400-normal.ttf)"
            ) && glow.text.contains("Only those characters are drawn in the first font named (a textStyleRanges range on ")
                && !glow.text.contains("Noto Sans Symbols 2 400"),
            "{}",
            glow.text
        );
        let doc = svc
            .store()
            .get_project(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        let title = doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Title")
            .unwrap();
        assert_eq!(
            (title.font_family.as_str(), title.font_source.as_str()),
            (
                "Stub Display",
                "/api/fonts/fs-stub-display--1.0.0--400-normal.ttf"
            )
        );
        assert_eq!(
            serde_json::to_value(&title.text_style_ranges).unwrap(),
            json!([{ "start": 6, "end": 7, "style": { "fontFamily": "Roboto",
                "fontSource": "/api/fonts/fs-roboto--1.0.0--400-normal.ttf", "fontWeight": 400.0 } }])
        );
        let refused = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "add_text", "name": "Mark", "text": "A\u{e000}" },
                { "op": "set_font", "layers": ["Mark"], "family": "Stub Display" }
            ] }),
        )
        .await;
        // library fonts with one character names the fonts whose glyphs have it (fontsLibraryText).
        let with = Box::pin(svc.call(
            ToolVerb::Library,
            json!({ "topic": "fonts", "search": "\u{221e}" }),
            CallerContext::for_channel("test"),
        ))
        .await
        .expect("fonts with");
        assert_eq!(
            with.text,
            "fonts with \"\u{221e}\" (glyphs checked): Roboto 400 /api/fonts/fs-roboto--1.0.0--400-normal.ttf\nTo draw only \"\u{221e}\" in one, give it a textStyleRanges range {start, end, style:{fontFamily, fontWeight, fontSource}} with update_layer; check's missing_glyphs fix is that op."
        );
        // Without its range, check warns missing_glyphs (the face here has no "∞") with the
        // fonts that have it, and fix:"auto" puts the range back (missingGlyphsHelp).
        let bare = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "update_layer", "layer": "Title", "properties": { "textStyleRanges": [] } }
            ] }),
        )
        .await;
        assert!(bare.ok, "{}", bare.text);
        let check = |input: Value| {
            Box::pin(svc.call(ToolVerb::Check, input, CallerContext::for_channel("test")))
        };
        let warned = check(json!({ "project": pid, "rules": ["missing_glyphs"], "pixels": false }))
            .await
            .expect("check")
            .text;
        assert!(
            warned.contains(
                "has characters its font lacks (\"\u{221e}\"); they render as boxes. Roboto 400 (fontSource /api/fonts/fs-roboto--1.0.0--400-normal.ttf) has them (glyphs checked); the fix draws only those characters in Roboto 400. fix(auto): {\"op\":\"update_layer\""
            ),
            "{warned}"
        );
        let fixed = check(
            json!({ "project": pid, "rules": ["missing_glyphs"], "pixels": false,
            "fix": "auto" }),
        )
        .await
        .expect("check fix")
        .text;
        let doc = svc
            .store()
            .get_project(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        let title = doc.scenes[0].layers.iter().find(|l| l.name == "Title");
        assert_eq!(
            serde_json::to_value(title.map(|t| &t.text_style_ranges)).unwrap(),
            json!([{ "start": 6, "end": 7, "style": { "fontFamily": "Roboto",
                "fontSource": "/api/fonts/fs-roboto--1.0.0--400-normal.ttf", "fontWeight": 400.0 } }]),
            "{fixed}"
        );
        *crate::font_catalog::tests::FONT_HOST.lock().unwrap() = None;
        assert!(
            !refused.ok
                && refused.text.contains(
                    "Stub Display does not include \"\u{e000}\". No installed font and no catalog font kino looked at has \"\u{e000}\". Change the text, or project import a font file that has it."
                ),
            "{}",
            refused.text
        );
    }

    #[tokio::test]
    async fn layout_ops_align_distribute_stack_and_fit_layers() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("layout-ops");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Layout").await;
        let rect = |name: &str, x: f64| {
            json!({ "op": "add_layer", "layerType": "rectangle", "name": name,
                "properties": { "x": x, "y": 100, "width": 200, "height": 120 } })
        };
        let made = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                rect("a", 0.0), rect("b", 500.0), rect("c", 600.0),
                { "op": "add_layer", "layerType": "text", "name": "wide", "properties": {
                    "text": "A line too wide for its place", "x": 1100, "y": 600, "width": 1000, "height": 60, "fontSize": 48 } },
                { "op": "align", "layers": ["a", "b", "c"], "to": "top" },
                { "op": "distribute", "layers": ["a", "b", "c"], "axis": "x" },
                { "op": "stack", "layers": ["c", "a"], "direction": "down", "gap": 20, "slot": "A4:B6" },
                { "op": "fit", "layers": ["wide"] }
            ] }),
        )
        .await;
        assert!(made.ok, "{}", made.text);
        let doc = svc
            .store()
            .get_project(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        let layer = |name: &str| {
            doc.scenes[0]
                .layers
                .iter()
                .find(|l| l.name == name)
                .cloned()
                .expect("layer")
        };
        let (a, b, c, wide) = (layer("a"), layer("b"), layer("c"), layer("wide"));
        let safe = kino_blocks::safe_area(1280.0, 720.0);
        let slot = kino_blocks::slot_box(1280.0, 720.0, "A4:B6", 0.0).expect("slot");
        // align: b sits on the top of the safe area.
        assert_eq!(b.y, safe.y);
        // distribute: b lands halfway, a and c keep the ends (0 and 600).
        assert_eq!(b.x, 300.0);
        // stack: c in the slot's corner, a under it 20 px down.
        assert_eq!((c.x, c.y), (slot.x, slot.y));
        assert_eq!((a.x, a.y), (slot.x, slot.y + 120.0 + 20.0));
        // fit: the wide text moved inside the safe area.
        assert!(wide.x >= safe.x && wide.x + wide.width <= safe.x + safe.width + 1.0);
        // Two layers are too few to distribute without within: refused, nothing saved.
        let few = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "distribute", "layers": ["a", "b"] }] }),
        )
        .await;
        assert!(!few.ok);
        assert!(few.text.contains("3 or more layers"), "{}", few.text);
        // align {align} still runs align_layers.
        let old = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "align", "layers": ["a", "b"], "align": "left" }] }),
        )
        .await;
        assert!(old.ok, "{}", old.text);
        assert!(old.text.contains("align_layers"), "{}", old.text);
        let help = svc
            .call(
                ToolVerb::Library,
                json!({ "topic": "op", "name": "fit" }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("library");
        assert!(help.text.contains("readable minimum"), "{}", help.text);
    }

    #[tokio::test]
    async fn place_puts_a_layer_next_to_another_one_or_says_where_there_is_room() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("place");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Place").await;
        let edit = async |ops: Value| edit_call(&svc, json!({ "project": pid, "ops": ops })).await;
        let at = async |name: &str| {
            let entry = svc.store().get_project(&pid).await.unwrap().unwrap();
            let layers = &entry.document.scenes[0].layers;
            let layer = layers.iter().find(|l| l.name == name).expect("layer");
            (layer.x, layer.y)
        };
        let size = json!({ "width": 200, "height": 100 });
        // Named, not measured: under the title by a gap, lined up with its start.
        let made = edit(json!([
            { "op": "add_layer", "layerType": "rectangle", "name": "title",
              "properties": { "x": 160, "y": 200, "width": 400, "height": 120 } },
            { "op": "add_layer", "layerType": "rectangle", "name": "line", "properties": size,
              "place": { "below": "title", "gap": 24 } },
            { "op": "add_layer", "layerType": "rectangle", "name": "tag", "properties": size,
              "place": { "right_of": "title", "gap": 40, "offset": [0, -6] } }
        ]))
        .await;
        assert!(made.ok, "{}", made.text);
        assert_eq!(at("line").await, (160.0, 344.0));
        assert_eq!(at("tag").await, (600.0, 204.0));
        // New words get a box of their own size, so the line under them clears them.
        let words = edit(json!([
            { "op": "add_layer", "layerType": "text", "name": "head",
              "properties": { "text": "Night drive", "x": 160, "y": 420, "fontSize": 104 } },
            { "op": "add_layer", "layerType": "text", "name": "sub", "properties":
              { "text": "the road is empty", "fontSize": 34 },
              "place": { "below": "head", "gap": 12, "align": "left" } }
        ]))
        .await;
        assert!(words.ok && !words.text.contains("wraps"), "{}", words.text);
        assert!(!words.text.contains("overlap"), "{}", words.text);
        let deleted = edit(json!([{ "op": "delete_layer", "layer": "head" },
            { "op": "delete_layer", "layer": "sub" }]))
        .await;
        assert!(deleted.ok, "{}", deleted.text);
        // No room on that side: refused with the sides that have it, and nothing moves.
        let off = edit(json!([{ "op": "place", "layers": ["tag"], "left_of": "title" }])).await;
        assert!(
            !off.ok && off.text.contains("There is room"),
            "{}",
            off.text
        );
        assert_eq!(at("tag").await, (600.0, 204.0));
        // A slot takes the middle of its box unless told otherwise.
        let slot = edit(json!([{ "op": "place", "layers": ["tag"], "slot": "center" }])).await;
        assert!(slot.ok, "{}", slot.text);
        let area = kino_blocks::slot_box(1280.0, 720.0, "center", 0.0).unwrap();
        let (x, y) = at("tag").await;
        assert!((x + 100.0 - area.x - area.width / 2.0).abs() < 0.01);
        assert!((y + 50.0 - area.y - area.height / 2.0).abs() < 0.01);
        // Landing across another layer is said.
        let cut = edit(json!([{ "op": "place", "layers": ["tag"], "right_of": "line", "gap": 0,
            "offset": [-30, 0] }, { "op": "place", "layers": ["tag"], "below": "title", "gap": 60 }]))
        .await;
        assert!(cut.text.contains("cuts into line"), "{}", cut.text);
        // What this version cannot do, or a place with no place, is refused, never guessed.
        for (op, said) in [
            (
                json!({ "op": "place", "layers": ["tag"], "around": "title" }),
                "not built",
            ),
            (
                json!({ "op": "place", "layers": ["tag"] }),
                "needs one of below",
            ),
            (
                json!({ "op": "place", "layers": ["tag"], "slot": "Z9" }),
                "Unknown slot",
            ),
        ] {
            let refused = edit(json!([op])).await;
            assert!(
                !refused.ok && refused.text.contains(said),
                "{}",
                refused.text
            );
        }
    }

    #[tokio::test]
    async fn snap_lines_up_with_what_is_near_only_when_asked() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("snap");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Snap").await;
        let rect = |name: &str, x: f64, y: f64, width: f64| {
            json!({ "op": "add_layer", "layerType": "rectangle", "name": name,
                "properties": { "x": x, "y": y, "width": width, "height": 60 } })
        };
        let place = async |name: &str| {
            let entry = svc.store().get_project(&pid).await.unwrap().unwrap();
            let layers = &entry.document.scenes[0].layers;
            let layer = layers.iter().find(|l| l.name == name).expect("layer");
            (layer.x, layer.y)
        };
        let made = edit_call(
            &svc,
            json!({ "project": pid, "ops": [rect("logo", 200.0, 100.0, 300.0)] }),
        )
        .await;
        assert!(made.ok, "{}", made.text);
        // 5 px off the logo's left edge: the receipt says so and moves nothing.
        let near = edit_call(
            &svc,
            json!({ "project": pid, "ops": [rect("card", 205.0, 400.0, 180.0)] }),
        )
        .await;
        assert!(
            near.text.contains("card sits 5 px off logo's left edge"),
            "{}",
            near.text
        );
        assert_eq!(place("card").await, (205.0, 400.0));
        // Left alone, it is not named again.
        let other = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "update_layer", "layer": "card", "properties": { "opacity": 0.9 } }] }),
        )
        .await;
        assert!(other.ok && !other.text.contains("px off"), "{}", other.text);
        // snap: across onto the logo; nothing is near downward, so y stays.
        let snapped = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "snap", "layers": ["card"], "to": "logo" }] }),
        )
        .await;
        assert!(
            snapped.text.contains("snap: card on logo's left edge"),
            "{}",
            snapped.text
        );
        assert_eq!(place("card").await, (200.0, 400.0));
        // Far from everything, it stays and the receipt says so; no near miss is named.
        let far = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                rect("tag", 900.0, 560.0, 90.0), { "op": "snap", "layers": ["tag"] }] }),
        )
        .await;
        assert!(
            far.text.contains("tag stays, nothing to line up with"),
            "{}",
            far.text
        );
        assert!(!far.text.contains("px off"), "{}", far.text);
        assert_eq!(place("tag").await, (900.0, 560.0));
    }

    #[tokio::test]
    async fn edit_variants_make_scenes_beside_the_original_and_pick_one() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("variants");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Variants").await;
        let composed = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{
                "op": "compose", "format": "16:9", "look": "crisp", "seed": 11,
                "beats": [{ "recipe": "hook-slam", "dur": 2.5, "text": "Stop guessing" }]
            }] }),
        )
        .await;
        assert!(composed.ok, "{}", composed.text);
        let made = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "variants", "scene": "s1", "vary": "layout", "count": 2 }] }),
        )
        .await;
        assert!(made.ok, "{}", made.text);
        let doc = svc
            .store()
            .get_project(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        assert_eq!(doc.scenes.len(), 3);
        let first = doc.scenes[1].variant.clone().expect("variant");
        assert_eq!(first.of, doc.scenes[0].id);
        assert_eq!(doc.scenes[0].variant.as_ref().unwrap().label, "Original");

        // Pick one: it is marked, the others are not.
        let picked_id = doc.scenes[2].id.clone();
        let picked = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "pick_variant", "scene": picked_id }] }),
        )
        .await;
        assert!(picked.ok, "{}", picked.text);
        let doc = svc
            .store()
            .get_project(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        let marks: Vec<Option<bool>> = doc
            .scenes
            .iter()
            .map(|s| s.variant.as_ref().and_then(|v| v.picked))
            .collect();
        assert_eq!(marks, vec![None, None, Some(true)]);

        // The layouts differ, the timing and size variants change what they name, and a scene
        // that is itself a variant has no variants of its own.
        assert_ne!(doc.scenes[0].layers, doc.scenes[1].layers);
        let more = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "variants", "scene": "s1", "vary": "timing", "count": 1 },
                { "op": "variants", "scene": "s1", "vary": "format", "formats": ["9:16"] },
            ] }),
        )
        .await;
        assert!(more.ok, "{}", more.text);
        let doc = svc.store().get_project(&pid).await.unwrap().unwrap();
        // New variants go right after the scene they come from.
        assert_eq!(doc.document.scenes[1].width, 1080.0);
        let label = |at: usize| doc.document.scenes[at].variant.clone().unwrap().label;
        assert_eq!(label(1), "Format 9:16");
        assert!(label(2).starts_with("Feel: "), "{}", label(2));
        let nested = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "variants", "scene": picked_id }] }),
        )
        .await;
        assert!(nested.text.contains("is a variant of"), "{}", nested.text);

        // vary "deck": each variant is built with one of the project's next decks, which the
        // variant keeps; the note says which cards it built.
        let decked = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "variants", "scene": "s1", "vary": "deck", "count": 2 }] }),
        )
        .await;
        assert!(decked.ok, "{}", decked.text);
        assert!(decked.text.contains(" built "), "{}", decked.text);
        let doc = svc.store().get_project(&pid).await.unwrap().unwrap();
        let decks: Vec<Value> = doc
            .document
            .scenes
            .iter()
            .filter_map(|s| {
                s.variant
                    .as_ref()
                    .filter(|v| v.vary == "deck" && v.of != s.id)
            })
            .filter_map(|v| v.deck.clone())
            .collect();
        assert_eq!(decks.len(), 2, "{}", decked.text);
        assert_ne!(decks[0]["seed"], decks[1]["seed"]);

        // Picking a deck variant makes its deal the project's at the next check, locked by the
        // pick.
        let deck_pick = doc
            .document
            .scenes
            .iter()
            .filter(|s| {
                s.variant
                    .as_ref()
                    .is_some_and(|v| v.vary == "deck" && v.of != s.id)
            })
            .nth(1)
            .map(|s| s.id.clone())
            .expect("a deck variant");
        let dealt = svc
            .call(
                ToolVerb::Notes,
                json!({ "project": pid, "action": "deck" }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("deal");
        assert!(dealt.ok, "{}", dealt.text);
        let picked = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "pick_variant", "scene": deck_pick }] }),
        )
        .await;
        assert!(picked.ok, "{}", picked.text);
        let checked = svc
            .call(
                ToolVerb::Check,
                json!({ "project": pid, "pixels": false }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("check");
        assert!(checked.ok, "{}", checked.text);
        let deck = svc
            .agent_state()
            .read(&pid)
            .await
            .unwrap()
            .deck
            .expect("deck");
        assert_eq!(deck["lockedBy"], "pick");
        assert_eq!(deck["seed"], decks[1]["seed"]);
        assert_eq!(deck["reroll"], decks[1]["reroll"]);
    }

    #[tokio::test]
    async fn compose_draws_the_text_it_is_given_and_changes_only_what_is_named() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("compose");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Compose").await;
        let scene = async || {
            let saved = svc.store().get_project(&pid).await.unwrap().unwrap();
            saved.document.scenes[0].clone()
        };
        let text = |scene: &kino_schema::Scene, id: &str| {
            let layer = scene.layers.iter().find(|layer| layer.id == id);
            layer.map(|layer| layer.text.clone())
        };
        // Two beats, and a layer of the agent's own in the same edit, timed on a beat's name.
        let made = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "compose", "type": "explainer", "duration": 8, "beats": [
                    { "recipe": "headline-reveal", "id": "open", "text": "Plan less" },
                    { "recipe": "hook-slam", "id": "slam", "text": "Make more", "transition": "push" },
                ] },
                { "op": "add_layer", "layerType": "rectangle", "id": "mine" },
            ] }),
        )
        .await;
        assert!(made.ok, "{}", made.text);
        let first = scene().await;
        assert_eq!(first.duration, 8.0);
        assert_eq!(text(&first, "open").as_deref(), Some("Plan less"));
        assert_eq!(text(&first, "slam").as_deref(), Some("Make more"));
        assert!(first.layers.iter().any(|layer| layer.id == "mine"));

        // A beat changed by its name composes the scene again; the rest stays.
        let changed = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "recipe", "name": "hook-slam", "id": "slam", "text": "Ship more" },
                { "op": "recipe", "name": "headline-reveal", "id": "late", "at": "with:slam+0.5", "text": "Right now" },
            ] }),
        )
        .await;
        assert!(changed.ok, "{}", changed.text);
        let second = scene().await;
        assert_eq!(text(&second, "open").as_deref(), Some("Plan less"));
        assert_eq!(text(&second, "slam").as_deref(), Some("Ship more"));
        assert!(second.layers.iter().any(|layer| layer.id == "mine"));
        assert!(second.layers.iter().any(|layer| layer.id == "late"));

        // A field the recipe does not have is refused by name, and nothing is saved.
        let wrong = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "recipe", "name": "hook-slam", "title": "No" }] }),
        )
        .await;
        assert!(wrong.text.contains("no field \"title\""), "{}", wrong.text);
        assert_eq!(scene().await, second);

        // On an empty white scene a recipe brings the background its text is read on; a push
        // moves between two recipes, and another look changes the background again.
        let plain = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "add_scene", "id": "plain", "background": "#ffffff" },
                { "op": "recipe", "name": "headline-reveal", "id": "a", "scene": "plain", "at": 0, "look": "editorial", "text": "First point" },
                { "op": "recipe", "name": "headline-reveal", "id": "b", "scene": "plain", "at": 2, "text": "Second point" },
                { "op": "recipe", "name": "push", "scene": "plain", "out": "a", "in": "b" },
            ] }),
        )
        .await;
        assert!(plain.ok, "{}", plain.text);
        assert!(plain.text.contains("background #"), "{}", plain.text);
        assert!(plain.text.contains("push: a \u{2192} b"), "{}", plain.text);
        let looked = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "apply_look", "scene": "plain", "look": "bold" }] }),
        )
        .await;
        assert!(looked.text.contains("#141414"), "{}", looked.text);
    }

    #[tokio::test]
    async fn hear_media_measures_a_real_waveform_tempo_and_beats() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("hear-media");
        let svc = ws.service();
        // Eight seconds of clicks at 100 beats a minute.
        let rate = 22_050u32;
        let mut left = vec![0.0f32; rate as usize * 8];
        for beat in 0..13 {
            let at = (beat as f64 * 0.6 * f64::from(rate)) as usize;
            for (i, sample) in left.iter_mut().skip(at).take(400).enumerate() {
                *sample = 0.9 * (1.0 - i as f32 / 400.0) * if i % 2 == 0 { 1.0 } else { -1.0 };
            }
        }
        let audio = kino_audio::StereoAudio::new(left.clone(), left, rate, rate, 2);
        // Straight into the media folder: importing needs ffprobe, which the agent CI job lacks.
        let id = "0123abcd-0000-4000-8000-00000000c11c.wav";
        let wav = svc.media().media_path(id);
        std::fs::create_dir_all(wav.parent().expect("media dir")).expect("media dir");
        kino_audio::write_wav_file(&wav, &audio, kino_audio::WavSampleFormat::Pcm16).expect("wav");
        let heard = crate::look::hear_media(&svc, id).await.expect("heard");
        assert!((heard.duration - 8.0).abs() < 0.05, "{heard:?}");
        assert!(heard.peaks.iter().any(|&p| p > 0.5), "{heard:?}");
        let bpm = heard.bpm.expect("bpm");
        assert!((bpm - 100.0).abs() < 3.0, "{bpm}");
        assert!(heard.beats.len() >= 8, "{heard:?}");
        assert!(crate::look::hear_media(&svc, "missing.wav").await.is_none());

        // detect_beats through edit measures the sound first and keeps the beats beside the file,
        // as the original does; sent again, it reads them back instead of measuring again.
        let pid = create_sample_project(&svc, "Beats").await;
        let src = format!("/api/media/{id}");
        let beats = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "add_layer", "layerType": "audio", "name": "Clicks", "properties": { "src": src } },
                { "op": "detect_beats", "layer": "Clicks" },
            ] }),
        ))
        .await;
        assert!(beats.ok, "{}", beats.text);
        let kept = format!("{}.beats", wav.display());
        let saved: Value =
            serde_json::from_slice(&std::fs::read(&kept).expect("beats kept")).unwrap();
        assert_eq!(
            saved["version"],
            json!(kino_audio_plan::beats::BEAT_ANALYSIS_VERSION)
        );
        assert!(
            (saved["bpm"].as_f64().expect("bpm") - 100.0).abs() < 3.0,
            "{saved}"
        );
        let receipt = &beats.data["reports"][0]["report"];
        assert_eq!(
            (receipt["layer"].clone(), receipt["bpm"].clone()),
            (json!("Clicks"), saved["bpm"].clone())
        );
        let written = std::fs::metadata(&kept).unwrap().modified().unwrap();
        let again = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "detect_beats", "layer": "Clicks" }] }),
        ))
        .await;
        assert!(again.ok, "{}", again.text);
        assert_eq!(
            std::fs::metadata(&kept).unwrap().modified().unwrap(),
            written
        );
        // fit_music gets the beats and the song's shape (kept as `.song`); 8 s is too short to
        // have sections, so the engine says the song has no drop instead of a missing field.
        let fit = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "fit_music", "layer": "Clicks" }] }),
        ))
        .await;
        assert!(fit.text.contains("the song has no drop"), "{}", fit.text);
        let song: Value = serde_json::from_slice(
            &std::fs::read(format!("{}.song", wav.display())).expect("song kept"),
        )
        .unwrap();
        assert_eq!(
            (song["version"].clone(), song["vocals"].clone()),
            (json!(7), json!("none"))
        );
    }

    #[tokio::test]
    async fn add_captions_replace_takes_a_found_songs_kept_lrclib_lines() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("lyrics");
        let svc = ws.service();
        let rate = 16_000u32;
        let silence = vec![0.0f32; rate as usize * 3];
        let audio = kino_audio::StereoAudio::new(silence.clone(), silence, rate, rate, 2);
        let id = "0123abcd-0000-4000-8000-0000000017c5.wav";
        let wav = svc.media().media_path(id);
        std::fs::create_dir_all(wav.parent().expect("media dir")).expect("media dir");
        kino_audio::write_wav_file(&wav, &audio, kino_audio::WavSampleFormat::Pcm16).expect("wav");
        // A song kino found (credit yt:), its LRCLIB answer kept beside it: no whisper, no network
        // (the test service has no outside connections).
        let credit = json!({ "id": "yt:abc", "title": "Song", "creator": "Singer" });
        std::fs::write(
            format!("{}.json", wav.display()),
            json!({ "id": id, "duration": 3.0, "credit": credit }).to_string(),
        )
        .expect("record");
        let lines = json!([{ "text": "First sung line", "start": 0.5 }, { "text": "Second one", "start": 1.5 }]);
        let kept = json!({ "version": 1, "found": true, "source": "lrclib", "artist": "Singer", "title": "Song", "lines": lines });
        std::fs::write(crate::lyrics_lookup::sidecar(&wav), kept.to_string()).expect("lyrics");
        let pid = create_sample_project(&svc, "Lyrics").await;
        let edited = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "add_layer", "layerType": "audio", "name": "Song", "properties": { "src": format!("/api/media/{id}") } },
                { "op": "add_layer", "layerType": "text", "name": "Lyric", "properties": { "text": "lyric line 1", "width": 900, "height": 200 } },
                { "op": "add_captions", "speech": "Song", "replace": "placeholders" },
            ] }),
        ))
        .await;
        assert!(edited.ok, "{}", edited.text);
        let report = edited.data["reports"]
            .as_array()
            .and_then(|r| {
                r.iter()
                    .find(|r| r["operationType"] == json!("add_captions"))
            })
            .map(|r| r["report"].clone())
            .unwrap_or_default();
        assert_eq!(
            (report["source"].clone(), report["song"].clone()),
            (json!("lrclib"), json!("Singer - Song")),
            "{}",
            edited.data
        );
        let doc = svc
            .store()
            .get_project(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        let lyric = doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Lyric")
            .expect("lyric");
        assert_eq!(lyric.text, "First sung line");
    }

    #[tokio::test]
    async fn speech_ops_read_the_kept_transcript_levels_and_sync_curves() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("speech-ops");
        let svc = ws.service();
        // Four seconds of clicks; the words are a transcript kept beside the file, as whisper
        // would have kept it.
        let rate = 16_000u32;
        let mut left = vec![0.0f32; rate as usize * 4];
        for beat in 0..7 {
            let at = (beat as f64 * 0.55 * f64::from(rate)) as usize;
            for (i, sample) in left.iter_mut().skip(at).take(300).enumerate() {
                *sample = 0.8 * (1.0 - i as f32 / 300.0) * if i % 2 == 0 { 1.0 } else { -1.0 };
            }
        }
        let audio = kino_audio::StereoAudio::new(left.clone(), left, rate, rate, 2);
        let id = "0123abcd-0000-4000-8000-00000000c12c.wav";
        let wav = svc.media().media_path(id);
        std::fs::create_dir_all(wav.parent().expect("media dir")).expect("media dir");
        kino_audio::write_wav_file(&wav, &audio, kino_audio::WavSampleFormat::Pcm16).expect("wav");
        let model = crate::transcripts::current_model_name();
        let words = json!({ "version": 2, "model": model, "duration": 4.0, "tail": 4.0, "words": [
            { "text": "Hello", "start": 0.2, "end": 0.6, "p": 0.95 },
            { "text": "um", "start": 0.8, "end": 1.0, "p": 0.9 },
            { "text": "world.", "start": 1.2, "end": 1.7, "p": 0.95 },
        ] });
        crate::audio_measure::keep(&wav, &format!(".words-{model}"), &words);
        let pid = create_sample_project(&svc, "Speech").await;
        let src = format!("/api/media/{id}");
        // The style bible names a caption font this app has: add_captions with no fontFamily
        // takes it (`briefPicks` subtitle) and says so in the receipt.
        let brief = json!({ "style": { "fonts": { "caption": { "family": "Montserrat", "weight": "800" } } } });
        svc.agent_state()
            .update(&pid, |state| state.brief = Some(brief))
            .await
            .expect("brief");
        // add_captions {speech} reads the kept words; keep_line {line} finds the line in them;
        // cut_speech cuts word 1 ("um").
        let edited = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "add_layer", "layerType": "audio", "name": "Voice", "properties": { "src": src } },
                { "op": "add_layer", "layerType": "audio", "name": "Take", "properties": { "src": src } },
                { "op": "add_captions", "speech": "Voice" },
                { "op": "keep_line", "layer": "Voice", "line": "hello" },
                { "op": "cut_speech", "layer": "Voice", "words": [1] },
            ] }),
        ))
        .await;
        assert!(edited.ok, "{}", edited.text);
        let reports = edited.data["reports"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let kept_line = reports
            .iter()
            .find(|r| r["operationType"] == json!("keep_line"))
            .expect("keep_line receipt");
        assert_eq!(kept_line["report"]["line"], json!("Hello"), "{kept_line}");
        // The leveled line is measured in the scene's mix (capKeptLinePeak): its peak against the
        // limiter's -1 dBFS ceiling, in the ways line or a note.
        assert_eq!(
            kept_line["report"]["peak"]["ceilingDbfs"],
            json!(-1.0),
            "{kept_line}"
        );
        let said = format!(
            "{} {}",
            kept_line["report"]["ways"], kept_line["report"]["notes"]
        );
        assert!(
            said.contains(", measured; limiter ceiling -1 dBFS"),
            "{said}"
        );
        let doc = svc
            .store()
            .get_project(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        let texts: Vec<&str> = doc.scenes[0]
            .layers
            .iter()
            .map(|l| l.text.as_str())
            .collect();
        assert!(texts.iter().any(|t| t.contains("Hello")), "{texts:?}");
        assert!(
            edited.text.contains(
                "add_captions face from the style bible's caption font Montserrat; fontFamily changes it"
            ),
            "{}",
            edited.text
        );
        let caption = doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.text.contains("Hello"))
            .expect("caption");
        assert_eq!(
            (caption.font_family.as_str(), caption.font_weight),
            ("Montserrat", 800.0)
        );
        // A look drawn in its own face (editorial: Noto Serif), a fontFamily sent, or a kind face
        // this app does not have leaves the op as sent.
        for (op, brief) in [
            (
                json!({ "type": "add_captions", "look": "editorial" }),
                json!({ "style": { "fonts": { "caption": { "family": "Montserrat" } } } }),
            ),
            (
                json!({ "type": "add_captions", "fontFamily": "Inter" }),
                json!({ "style": { "fonts": { "caption": { "family": "Montserrat" } } } }),
            ),
            (
                json!({ "type": "add_captions" }),
                json!({ "fields": { "ask": { "text": "a podcast interview" } } }),
            ),
        ] {
            let mut sent = op.as_object().cloned().unwrap();
            assert_eq!(
                crate::speech_measure::caption_face(&svc, &doc, &mut sent, Some(&brief)).await,
                None
            );
            assert_eq!(Value::Object(sent), op);
        }
        // inspect speech:"Voice" (the line kept: "Hello") and the [file] form (every word of the
        // file) read the same kept transcript.
        for (input, words) in [
            (json!({ "project": pid, "speech": "Voice" }), 1),
            (
                json!({ "project": pid, "targets": ["speech:Voice[file]"] }),
                3,
            ),
        ] {
            let read = svc
                .call(ToolVerb::Inspect, input, CallerContext::for_channel("test"))
                .await
                .expect("inspect speech");
            assert!(
                read.ok && read.text.contains("saved transcript"),
                "{}",
                read.text
            );
            assert_eq!(read.data["words"], words, "{}", read.text);
        }
        // inspect cuts lists each cut with the kept words around it and the loudness change from
        // the waveform peaks kept beside the file (<file>.peaks).
        let peaks = kino_audio::AudioPeaksEnvelope::from_sidecar(
            kino_audio::extract_waveform_peaks_default(&audio),
        );
        std::fs::write(
            format!("{}.peaks", wav.display()),
            serde_json::to_vec(&peaks).unwrap(),
        )
        .expect("peaks");
        let cuts = svc
            .call(
                ToolVerb::Inspect,
                json!({ "project": pid, "targets": "cuts" }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("inspect cuts");
        // The cut voice's two pieces meet where "um" was cut, while Take plays on under them.
        assert!(
            cuts.ok
                && cuts.text.starts_with("rev 2\ncuts in s1 (1.8 s): 1 · words from whisper")
                && cuts.text.contains("\n0.8s L1 > L3 (L2 plays on) · before \"…Hello\" + \"…Hello\" MID-SENTENCE · after \"world.…\" · +0 dB"),
            "{}",
            cuts.text
        );
        assert_eq!(cuts.data["cuts"], 1);
        // duck_audio dips Take under the voice's kept words, by each sound's measured loudness,
        // kept as <file>.lufs.
        let ducked = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "duck_audio", "layer": "Take", "under": "Voice" }] }),
        ))
        .await;
        assert!(ducked.ok, "{}", ducked.text);
        let lufs: Value = serde_json::from_slice(
            &std::fs::read(format!("{}.lufs", wav.display())).expect("lufs"),
        )
        .unwrap();
        assert_eq!(
            (lufs["version"].clone(), lufs["step"].clone()),
            (json!(1), json!(0.1))
        );
        // sync_clips matches the two clips' sound curves, kept as <file>.sync. Even clicks look
        // alike at every beat, so the engine finds 0 s but is not sure enough to move the clip.
        let synced = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "sync_clips", "layer": "Take", "to": "Voice" }] }),
        ))
        .await;
        assert!(
            synced
                .text
                .contains("0 s of \\\"Take\\\" = 0 s of \\\"Voice\\\"")
                || synced.text.contains("0 s of \"Take\" = 0 s of \"Voice\""),
            "{}",
            synced.text
        );
        assert!(std::path::Path::new(&format!("{}.sync", wav.display())).is_file());

        // Check hands reference_range each measured reference's look and heard voice, and the
        // whole lines the clips say (the original's rangeRefs and sceneLines), read only.
        let records = ws.dir.join("inspire/records");
        std::fs::create_dir_all(&records).expect("records dir");
        let heard = json!({ "voice": [[0.5, 2.0]], "change": { "at": 4.0 }, "lufs": -14.0 });
        for (id, look) in [("r1", 0.4), ("r2", 0.5)] {
            let mut record = json!({ "id": id, "title": id, "channel": "local file",
                "duration": 12.0, "look": { "brightness": look, "contrast": 0.3 } });
            if id == "r1" {
                record["heard"] = heard.clone();
                // Vision OCR text recorded in the reference fingerprint.
                record["fingerprint"] = json!({ "version": 1, "seconds": 12.0,
                    "vision": { "text": true }, "text": { "share": 0.4, "onPlain": 0.5,
                    "counts": { "whole": 2, "words": 4 } } });
            } else {
                record["look"]["darkShare"] = json!(0.25);
                record["file"] = json!(wav.to_string_lossy());
            }
            std::fs::write(records.join(format!("{id}.json")), record.to_string()).expect("record");
        }
        svc.agent_state()
            .update(&pid, |state| {
                let take = "color, type, sound: the whole look";
                let refs = json!({ "saved": ["r1", "r2"], "takes": { "r1": take, "r2": take } });
                state.extra.insert("references".into(), refs);
            })
            .await
            .expect("saved references");
        let state = svc.agent_state().read(&pid).await.expect("state");
        let entry = svc.store().get_project_readonly(&pid).await;
        let entry = entry.expect("read").expect("project");
        let facts = crate::check_facts::gather(&svc, &pid, &entry.document, &state, None);
        let looks: Vec<_> = facts
            .range_refs
            .iter()
            .map(|r| {
                (
                    r.id.as_str(),
                    r.fingerprint.as_ref().and_then(|f| f.brightness),
                )
            })
            .collect();
        assert_eq!(looks, [("r1", Some(0.4)), ("r2", Some(0.5))]);
        // reference_range's text row: 6 entrances over 12 s are 5 per 10 s; r2 read no text.
        let texts: Vec<_> = facts
            .range_refs
            .iter()
            .filter_map(|r| r.fingerprint.as_ref())
            .map(|f| (f.text_entrances_per_10s, f.text_share, f.text_on_plain))
            .collect();
        assert_eq!(
            texts,
            [(Some(5.0), Some(0.4), Some(0.5)), (None, None, None)]
        );
        let voice = facts.range_refs[0].heard.as_ref().expect("heard");
        assert_eq!(
            (
                voice.voice.clone(),
                voice.change.as_ref().and_then(|c| c.at)
            ),
            (Some(vec![vec![0.5, 2.0]]), Some(4.0))
        );
        assert!(facts.range_refs[1].heard.is_none() && !facts.range_refs[1].heard_pending);
        let dark = facts.range_refs[1].fingerprint.as_ref();
        assert_eq!(dark.and_then(|f| f.dark_share), Some(0.25));
        // reference_drift reads the same references (the original's `references: refs`).
        let mut ctx = kino_quality::CheckContext::default();
        facts.apply(&mut ctx, &entry.document.scenes[0].id);
        let shares: Vec<_> = ctx
            .references
            .iter()
            .map(|r| {
                (
                    r.id.as_str(),
                    r.fingerprint.as_ref().and_then(|f| f.text_share),
                )
            })
            .collect();
        assert_eq!(shares, [("r1", Some(0.4)), ("r2", None)]);
        // A full check that listens queues r2's sound measure once (measureHeardLater): pending
        // until its heard facts are kept on the record, then read from it.
        let later = crate::ref_heard::Later {
            listen: true,
            ytdlp: None,
            repo_root: None,
        };
        crate::ref_heard::measure_later(&ws.dir, &state, &later);
        let facts = crate::check_facts::gather(&svc, &pid, &entry.document, &state, None);
        assert!(facts.range_refs[1].heard_pending && !facts.range_refs[0].heard_pending);
        let mut kept = None;
        for _ in 0..600 {
            kept = crate::references::read_record(&ws.dir, "r2").and_then(|r| r.heard);
            if kept.is_some() && !crate::ref_heard::is_pending("r2") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let kept = kept.expect("r2 heard");
        assert!(kept["by"] == "whisper" || (kept["by"] == "none" && kept["voice"].is_null()));
        assert!(
            kept["lufs"].is_number() && kept.get("change").is_some(),
            "{kept}"
        );
        let facts = crate::check_facts::gather(&svc, &pid, &entry.document, &state, None);
        assert!(facts.range_refs[1].heard.is_some() && !facts.range_refs[1].heard_pending);
        // A whole line only Take plays (the cut Voice pieces play part of it), in scene seconds.
        let said = json!({ "version": 2, "model": model, "duration": 4.0, "tail": 4.0, "words": [
            { "text": "We", "start": 0.25, "end": 0.5, "p": 0.95 },
            { "text": "ship", "start": 0.5, "end": 0.75, "p": 0.95 },
            { "text": "it", "start": 0.75, "end": 1.0, "p": 0.95 },
            { "text": "today.", "start": 1.0, "end": 1.5, "p": 0.95 },
        ] });
        crate::audio_measure::keep(&wav, &format!(".words-{model}"), &said);
        let facts = crate::check_facts::gather(&svc, &pid, &entry.document, &state, None);
        let line = kino_quality::ClipLineSpec {
            layer: "L2".into(),
            text: "We ship it today.".into(),
            from: 0.25,
            to: 1.5,
            slowed: false,
        };
        assert_eq!(facts.clip_lines, [line]);
        // Only the video scene's context gets them.
        let mut ctx = kino_quality::CheckContext::default();
        facts.apply(&mut ctx, &entry.document.scenes[0].id);
        assert_eq!((ctx.clip_lines.len(), ctx.range_refs.len()), (1, 2));
        // keep_line {sound} reads the clip's classified sounds kept beside the file (`.sounds-v1`,
        // as the kino-measure helper's --sounds answer would have kept them) as events.
        let laugh_id = "0123abcd-0000-4000-8000-00000000c12d.wav";
        let laugh_wav = svc.media().media_path(laugh_id);
        std::fs::copy(&wav, &laugh_wav).expect("second clip");
        crate::audio_measure::keep(
            &laugh_wav,
            ".sounds-v1",
            &json!({ "version": 1, "windows": [
                { "t": 0.0, "d": 0.4, "top": [["laughter", 0.9]], "db": -20.0 },
                { "t": 0.2, "d": 0.4, "top": [["laughter", 0.85]], "db": -21.0 },
            ] }),
        );
        let laugh = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "add_layer", "layerType": "audio", "name": "Laugh", "properties": { "src": format!("/api/media/{laugh_id}") } },
                { "op": "keep_line", "layer": "Laugh", "sound": "laughter" },
            ] }),
        ))
        .await;
        assert!(laugh.ok, "{}", laugh.text);
        let laughed = laugh.data["reports"]
            .as_array()
            .and_then(|r| r.iter().find(|r| r["operationType"] == json!("keep_line")))
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            laughed["report"]["sound"]["label"],
            json!("laughter"),
            "{laughed}"
        );
    }

    #[tokio::test]
    async fn an_imported_sound_keeps_peaks_so_cuts_read_its_level() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("import-peaks");
        let svc = ws.service();
        // FFmpeg decodes the peaks (nothing plays); skipped without it.
        let ffmpeg = std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_ok_and(|out| out.status.success());
        if !ffmpeg {
            println!("skipped: ffmpeg is not on this computer");
            return;
        }
        // A steady 2 s tone; the layer plays its first second, so the scene cuts to silence at 1 s.
        let rate = 16_000u32;
        let tone: Vec<f32> = (0..rate * 2)
            .map(|i| 0.5 * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin())
            .collect();
        let audio = kino_audio::StereoAudio::new(tone.clone(), tone, rate, rate, 2);
        let wav = ws.dir.join("tone.wav");
        kino_audio::write_wav_file(&wav, &audio, kino_audio::WavSampleFormat::Pcm16).expect("wav");
        let pid = create_sample_project(&svc, "Peaks").await;
        let caller = CallerContext::for_channel("test");
        let imported = Box::pin(svc.call(
            ToolVerb::Project,
            json!({ "action": "import", "file": wav, "project": pid }),
            caller.clone(),
        ))
        .await
        .expect("import");
        let src = imported.data["media"]["src"].as_str().expect("src");
        let edited = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "audio",
                "name": "Tone", "properties": { "src": src, "mediaDuration": 1 } }] }),
        ))
        .await;
        assert!(edited.ok, "{}", edited.text);
        let inspect_cuts = || async {
            svc.call(
                ToolVerb::Inspect,
                json!({ "project": pid, "targets": "cuts" }),
                caller.clone(),
            )
            .await
            .expect("inspect cuts")
        };
        let cuts = inspect_cuts().await;
        // The tone's level comes from the peaks the import kept, so the cut has a dB change.
        assert!(
            cuts.ok && cuts.text.contains("\n1s L1 > nothing") && cuts.text.ends_with("· -60 dB"),
            "{}",
            cuts.text
        );

        // An imported song is measured once in the background (prepareImported): its beats and
        // song shape kept beside it. A 40 s click track at 120 bpm, kick and bass from 16 s.
        let rate = 22_050u32;
        let click: Vec<f32> = (0..rate * 40)
            .map(|i| {
                let t = f64::from(i) / f64::from(rate);
                let beat = t % 0.5;
                let tick = if beat < 0.01 {
                    0.05 * (t * 6000.0 * std::f64::consts::TAU).sin()
                } else {
                    0.0
                };
                let low = if t >= 16.0 {
                    0.8 * (-beat * 12.0).exp() * (t * 60.0 * std::f64::consts::TAU).sin()
                        + 0.3 * (t * 80.0 * std::f64::consts::TAU).sin()
                } else {
                    0.0
                };
                (tick + low) as f32
            })
            .collect();
        let track = kino_audio::StereoAudio::new(click.clone(), click, rate, rate, 2);
        let song_wav = ws.dir.join("song.wav");
        kino_audio::write_wav_file(&song_wav, &track, kino_audio::WavSampleFormat::Pcm16)
            .expect("song wav");
        let song_pid = create_sample_project(&svc, "Song").await;
        let song = Box::pin(svc.call(
            ToolVerb::Project,
            json!({ "action": "import", "file": song_wav, "project": song_pid }),
            caller.clone(),
        ))
        .await
        .expect("import song");
        let song_src = song.data["media"]["src"].as_str().expect("song src");
        let song_id = kino_store::parse_media_source(song_src)
            .expect("song src")
            .id;
        let song_file = svc.media().media_path(&song_id);
        let shape_file = std::path::PathBuf::from(format!("{}.song", song_file.display()));
        let waited = std::time::Instant::now();
        while !shape_file.is_file() && waited.elapsed().as_secs() < 60 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        println!("song measured in the background: {:?}", waited.elapsed());
        let shape_time = || {
            std::fs::metadata(&shape_file)
                .and_then(|m| m.modified())
                .ok()
        };
        let measured_at = shape_time().expect("the import kept the song's shape");
        // The order reads it as the song's facts once it is a soundtrack candidate; never a new
        // measure, and none before it is one.
        let song_state = svc.agent_state().read(&song_pid).await.expect("state");
        assert_eq!(
            crate::audio_measure::song_facts(&svc, &song_pid, &song_state),
            None
        );
        svc.media()
            .update_record(&song_id, |record| {
                let mut record = record.clone();
                record
                    .extra
                    .insert("credit".into(), json!({ "id": "yt:click" }));
                Some(record)
            })
            .await
            .expect("credit");
        let song_state = svc
            .agent_state()
            .update(&song_pid, |state| {
                let candidates = json!({ "candidates": [{ "id": "yt:click" }] });
                state.extra.insert("soundtrack".into(), candidates);
                state.clone()
            })
            .await
            .expect("candidates");
        let facts = crate::audio_measure::song_facts(&svc, &song_pid, &song_state)
            .expect("the measured song's facts");
        let drop = facts
            .sections
            .iter()
            .find(|part| part.kind == "drop")
            .expect("a drop");
        assert!(
            (drop.at - 16.0).abs() < 0.6
                && (facts.grid.beat - 0.5).abs() < 0.01
                && facts.seconds > 39.0,
            "{facts:?}"
        );
        // detect_beats and fit_music find the kept files; nothing is measured again.
        crate::audio_measure::measure(&song_file, true).expect("measure");
        assert_eq!(shape_time(), Some(measured_at));

        // A file imported before peaks were kept gets them where the original made them.
        let id = kino_store::parse_media_source(src).expect("library src").id;
        let kept =
            std::path::PathBuf::from(format!("{}.peaks", svc.media().media_path(&id).display()));
        let forget = || std::fs::remove_file(&kept).expect("remove peaks");
        forget();
        assert!(inspect_cuts().await.text.ends_with("dB unknown"));
        // manage media peaks keeps them from the decode it does anyway.
        let heard = svc
            .call(
                ToolVerb::Project,
                json!({ "action": "manage", "id": pid, "options": { "resource": "media", "action": "peaks", "id": id } }),
                caller.clone(),
            )
            .await
            .expect("peaks");
        assert!(heard.ok && kept.is_file(), "{}", heard.text);
        assert!(inspect_cuts().await.text.ends_with("· -60 dB"));
        // A full check hears the sound clips it checks.
        forget();
        let checked = svc
            .call(
                ToolVerb::Check,
                json!({ "project": pid, "rules": ["music_hard_stop"] }),
                caller.clone(),
            )
            .await
            .expect("check");
        assert!(kept.is_file(), "{}", checked.text);
        // It measures the clip's loudness in LUFS (`.lufs`), and every data check (status, look,
        // review) reads it and the song's saved shape: the loudest section the scene plays.
        let file = svc.media().media_path(&id);
        assert!(
            std::path::PathBuf::from(format!("{}.lufs", file.display())).is_file(),
            "{}",
            checked.text
        );
        std::fs::write(
            format!("{}.song", file.display()),
            r#"{"version":7,"sections":[{"kind":"intro","at":0,"weight":3},{"kind":"verse","at":0.3,"weight":0.5},{"kind":"drop","at":0.5,"weight":1},{"kind":"drop","at":1.5,"weight":2}]}"#,
        )
        .expect("song shape");
        let entry = svc.store().get_project_readonly(&pid).await;
        let mut document = (*entry.expect("read").expect("project").document).clone();
        document.scenes[0].layers[0].name = "Song".to_string();
        let state = svc.agent_state().read(&pid).await.expect("state");
        let facts = crate::check_facts::gather(&svc, &pid, &document, &state, None);
        let heard = &facts.speech[&document.scenes[0].id][0];
        let levels = heard.levels.as_ref().expect("levels");
        assert!(levels.step == 0.1 && levels.lufs.iter().any(|v| v.is_finite()));
        // Not the intro, nor the drop at 1.5 s the layer never plays.
        let change = heard.change.as_ref().expect("change");
        assert_eq!((change.time, change.kind.as_str()), (0.5, "drop"));
        // check reads the song from the mix it measures (mixReadoutFor): the mix over the second
        // before and after each cue it plays, read as a default render plays it, then how long
        // the song is out or under half its volume.
        let started = std::time::Instant::now();
        let checked = Box::pin(svc.call(
            ToolVerb::Check,
            json!({ "project": pid, "pixels": false }),
            caller.clone(),
        ))
        .await
        .expect("check");
        println!("check with the song readout: {:?}", started.elapsed());
        let lines: Vec<&str> = checked.text.lines().collect();
        let mix_at = lines.iter().position(|l| l.starts_with("mix: "));
        let after_mix = &lines[mix_at.map_or(lines.len(), |at| at + 1)..];
        assert!(
            after_mix.iter().any(|l| l.starts_with("cue: drop at 0.5 s: the mix ")
                && l.contains(" (momentary 0.4 s readings, energy mean; the mix as a default render plays it: loudness \"auto\" ")
                && l.ends_with(" dB, then the limiter at its starting -1 dBFS)"))
                && after_mix
                    .iter()
                    .any(|l| l.contains(": out ") && l.contains(" s runtime")),
            "{}",
            checked.text
        );
        // A saved reference with measured loudness leads the "mix:" line's "auto", as a render's:
        // its target and why (the measure is kept under the references too).
        let records = ws.dir.join("inspire/records");
        std::fs::create_dir_all(&records).expect("records dir");
        let record = json!({ "id": "r1", "title": "r1", "channel": "local file",
            "duration": 12.0, "heard": { "lufs": -20.0 } });
        std::fs::write(records.join("r1.json"), record.to_string()).expect("record");
        std::fs::write(records.join("r2.json"), record.to_string()).expect("record");
        svc.agent_state()
            .update(&pid, |state| {
                let refs = json!({ "saved": ["r1", "r2"] });
                state.extra.insert("references".into(), refs);
            })
            .await
            .expect("saved references");
        let led = Box::pin(svc.call(
            ToolVerb::Check,
            json!({ "project": pid, "pixels": false }),
            caller.clone(),
        ))
        .await
        .expect("check");
        let mix_line = |text: &str| {
            text.lines()
                .find(|l| l.starts_with("mix: "))
                .unwrap_or_default()
                .to_string()
        };
        assert!(
            !mix_line(&checked.text).contains(" references")
                && mix_line(&led.text).contains(
                    "loudness \"auto\" (the render default, target -18 references: median of 2 saved references (r1 -20, r2 -20) (-20 kept inside -18 to -9)) adds "
                ),
            "{}",
            led.text
        );
        // A try round's sketch clip (render_stretch with its sound) is leveled to them too, and
        // the round keeps the loudness it asked for (sketchLoudness).
        let state = svc.agent_state().read(&pid).await.expect("state");
        let refs = crate::references::saved_loudness(&svc.config().data_dir, &state);
        assert_eq!(
            crate::try_clips::asked_loudness(&refs),
            Some(json!({ "lufs": -18.0,
                "why": "median of 2 saved references (r1 -20, r2 -20) (-20 kept inside -18 to -9)" }))
        );
        assert_eq!(crate::try_clips::asked_loudness(&[]), None);
        // References saved after the film was built leave its level alone.
        let mut late = state.clone();
        late.extra.insert(
            "firstBuild".into(),
            json!({ "rev": 1, "saved": [], "studied": [] }),
        );
        let late = crate::references::saved_loudness(&svc.config().data_dir, &late);
        assert_eq!(crate::try_clips::asked_loudness(&late), None);
        // Without one, the round levels to its loudest sketch, inside -30 to -6 LUFS.
        let loudest = crate::try_clips::loudest_level;
        assert_eq!(loudest(&[Some(-19.0), None, Some(-15.3)]), Some(-15.3));
        assert_eq!(
            (loudest(&[Some(-3.0)]), loudest(&[None])),
            (Some(-6.0), None)
        );
        let doc = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        // The video stream's own bytes (copied, not decoded): a leveled sketch keeps them.
        let video_md5 = |file: &std::path::Path| {
            let out = std::process::Command::new("ffmpeg")
                .args(["-hide_banner", "-loglevel", "error", "-i"])
                .arg(file)
                .args(["-map", "0:v:0", "-c", "copy", "-f", "md5", "-"])
                .output()
                .expect("ffmpeg");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let sketch_lufs = |refs: Vec<crate::loudness::RefLoudness>, level, name: &str| {
            let (svc, doc, out) = (svc.clone(), doc.clone(), ws.dir.join(name));
            async move {
                let scene_id = doc.scenes[0].id.clone();
                let made = tokio::task::spawn_blocking(move || {
                    let leveled = crate::render::render_stretch(
                        &svc,
                        Arc::clone(&doc),
                        &scene_id,
                        (0.0, 1.0),
                        &out,
                        Some(&refs),
                    )?;
                    assert!(leveled.is_some(), "the sketch's sound was heard");
                    // A quieter sketch gets the loudest one's level by its sound alone
                    // (levelClip): the video stream is copied, never drawn or encoded again.
                    if let Some(level) = level {
                        let drawn = video_md5(&out);
                        let again = crate::render::level_stretch(
                            &svc,
                            &doc,
                            &scene_id,
                            (0.0, 1.0),
                            &out,
                            &refs,
                            level,
                        )?;
                        assert!(again.is_some() && video_md5(&out) == drawn, "{drawn}");
                    }
                    Ok::<_, String>(out)
                })
                .await
                .expect("render worker")
                .expect("sketch clip");
                let said = std::process::Command::new("ffmpeg")
                    .args(["-hide_banner", "-nostats", "-i"])
                    .arg(&made)
                    .args(["-af", "ebur128", "-f", "null", "-"])
                    .output()
                    .expect("ffmpeg");
                let said = String::from_utf8_lossy(&said.stderr).to_string();
                let at = said.rfind("I:").expect("integrated");
                said[at + 2..]
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<f64>().ok())
                    .expect("lufs")
            }
        };
        let (led, own, quieter) = (
            sketch_lufs(refs, None, "led.mp4").await,
            sketch_lufs(Vec::new(), None, "own.mp4").await,
            // A quieter sketch's sound brought to the loudest one's level.
            sketch_lufs(Vec::new(), Some(-24.0), "level.mp4").await,
        );
        assert!(
            (led + 18.0).abs() < 1.0 && (own - led).abs() > 3.0 && (quieter + 24.0).abs() < 1.0,
            "{led} {own} {quieter}"
        );
        // A stretch from 0.6 s plays the scene's sound from 0.6 s (the original's audioStart): the
        // tone that stops at 1 s goes quiet 0.4 s into the clip, drawn and leveled alike.
        let quiet_at = |file: &std::path::Path| {
            let out = std::process::Command::new("ffmpeg")
                .args(["-hide_banner", "-nostats", "-i"])
                .arg(file)
                .args(["-af", "silencedetect=n=-40dB:d=0.1", "-f", "null", "-"])
                .output()
                .expect("ffmpeg");
            let said = String::from_utf8_lossy(&out.stderr).to_string();
            let at = said.find("silence_start: ").expect("silence");
            said[at + 15..]
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<f64>().ok())
                .expect("seconds")
        };
        let (svc_s, doc_s, late) = (svc.clone(), doc.clone(), ws.dir.join("late.mp4"));
        let (drawn_at, leveled_at) = tokio::task::spawn_blocking(move || {
            let scene_id = doc_s.scenes[0].id.clone();
            let span = (0.6, 2.0);
            crate::render::render_stretch(
                &svc_s,
                Arc::clone(&doc_s),
                &scene_id,
                span,
                &late,
                Some(&[]),
            )
            .expect("late stretch");
            let drawn_at = quiet_at(&late);
            crate::render::level_stretch(&svc_s, &doc_s, &scene_id, span, &late, &[], -24.0)
                .expect("level late stretch");
            (drawn_at, quiet_at(&late))
        })
        .await
        .expect("render worker");
        assert!(
            (drawn_at - 0.4).abs() < 0.08 && (leveled_at - 0.4).abs() < 0.08,
            "{drawn_at} {leveled_at}"
        );
        // A stretch is leveled by its own sound (the original's levelClip over from..to): with the
        // tone 20 dB quieter after 1 s, the stretch from 1.2 s lands on the asked level, not 20 dB
        // under it as the whole scene's loud first second would put it.
        let mut quiet_doc = (*doc).clone();
        let mut quiet = quiet_doc.scenes[0].layers[0].clone();
        (quiet.id, quiet.media_start, quiet.volume) = ("quiet".into(), 1.0, 0.1);
        quiet_doc.scenes[0].layers.push(quiet);
        let (svc_q, quiet_clip) = (svc.clone(), ws.dir.join("quiet.mp4"));
        let quiet_lufs = tokio::task::spawn_blocking(move || {
            let scene_id = quiet_doc.scenes[0].id.clone();
            let span = (1.2, 2.0);
            let quiet_doc = Arc::new(quiet_doc);
            let made = crate::render::render_stretch(
                &svc_q,
                Arc::clone(&quiet_doc),
                &scene_id,
                span,
                &quiet_clip,
                Some(&[]),
            );
            made.expect("quiet stretch");
            crate::render::level_stretch(
                &svc_q,
                &quiet_doc,
                &scene_id,
                span,
                &quiet_clip,
                &[],
                -24.0,
            )
            .expect("level quiet stretch");
            crate::ref_heard::file_lufs(&quiet_clip)
        })
        .await
        .expect("render worker")
        .expect("quiet lufs");
        assert!((quiet_lufs + 24.0).abs() < 1.0, "{quiet_lufs}");
        // place_sounds reads each sound's peaks for its loudest moment.
        forget();
        let scene = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap()
            .document
            .scenes[0]
            .id
            .clone();
        let placed = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "place_sounds", "sceneId": scene,
                "sounds": [{ "at": 0.5, "src": src }] }] }),
        ))
        .await;
        assert!(placed.ok && kept.is_file(), "{}", placed.text);
        // The agent's form: at names the imported file by its name, and it is placed there.
        let placed = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "place_sounds", "scene": scene,
                "at": [{ "at": 0.3, "sound": "tone.wav" }] }] }),
        ))
        .await;
        assert!(placed.ok, "{}", placed.text);
        let doc = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap()
            .document;
        let effects: Vec<&kino_schema::Layer> = doc.scenes[0]
            .layers
            .iter()
            .filter(|l| l.id.starts_with("sfx-"))
            .collect();
        assert!(
            effects
                .iter()
                .any(|l| l.src == src && (l.media_start - 0.3).abs() < 0.5),
            "{}",
            placed.text
        );
        // An unknown name beside a known one: the known sound is placed, and the receipt gives the
        // nearest names and the call for the other.
        let partly = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "dryRun": true, "ops": [{ "op": "place_sounds", "scene": scene,
                "at": [{ "at": 0.6, "sound": "tone.wav" }, { "at": 1.2, "sound": "sfx:clickk" }] }] }),
        ))
        .await;
        let retry = format!(
            "Place only these: edit {{ops:[{{op:\"place_sounds\", scene:\"{scene}\", at:[{{at:1.2, sound:\"sfx:click-"
        );
        assert!(
            partly.ok
                && partly
                    .text
                    .contains("not placed, no such sound: \"clickk\" at 1.2 (nearest: sfx:click-")
                && partly.text.contains(&retry),
            "{}",
            partly.text
        );
        // Refusals in the original's words: an unknown action, a time without a sound, words no
        // sound has.
        for (at, says) in [
            (json!(["a9"]), "place_sounds: no action \"a9\" in "),
            (
                json!([0.3]),
                "place_sounds at 0.3: say what the sound is ({at:0.3, what:\"whoosh\"})",
            ),
            (
                json!([{ "at": 0.2, "what": "zzqx" }]),
                "place_sounds: no library sound for \"zzqx\". Nearest library kinds: swish, click, impact",
            ),
            (
                json!([{ "at": 0.2, "sound": "nope.wav" }]),
                "place_sounds: no sound \"nope.wav\" in the media library.",
            ),
        ] {
            let refused = Box::pin(edit_call(
                &svc,
                json!({ "project": pid, "ops": [{ "op": "place_sounds", "scene": scene, "at": at }] }),
            ))
            .await;
            assert!(
                !refused.ok && refused.text.contains(says),
                "{}",
                refused.text
            );
        }
        // at:"all" reads the scene's visible actions and answers with the pass, even when it
        // places nothing.
        let started = std::time::Instant::now();
        let pass = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "place_sounds", "scene": scene, "at": "all" }] }),
        ))
        .await;
        assert!(pass.ok, "{}", pass.text);
        println!("at:\"all\" with nothing to place: {:?}", started.elapsed());

        // A loud click over a quiet bed passes the limiter, even after "auto" (held by the
        // click's peak): the click comes down to the room the bed leaves, and the bed keeps
        // its level.
        let wave = |name: &str, seconds: f32, amplitude: f32| {
            let samples: Vec<f32> = (0..(rate as f32 * seconds) as u32)
                .map(|i| amplitude * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin())
                .collect();
            let audio = kino_audio::StereoAudio::new(samples.clone(), samples, rate, rate, 2);
            let path = ws.dir.join(name);
            kino_audio::write_wav_file(&path, &audio, kino_audio::WavSampleFormat::Pcm16)
                .expect("wav");
            path
        };
        let room = create_sample_project(&svc, "Room").await;
        for file in [wave("bed.wav", 1.5, 0.05), wave("hit.wav", 0.01, 0.9)] {
            let imported = Box::pin(svc.call(
                ToolVerb::Project,
                json!({ "action": "import", "file": file, "project": room }),
                caller.clone(),
            ))
            .await
            .expect("import");
            assert!(imported.ok, "{}", imported.text);
            if file.ends_with("bed.wav") {
                let bed = imported.data["media"]["src"].as_str().expect("src");
                let added = Box::pin(edit_call(
                    &svc,
                    json!({ "project": room, "ops": [{ "op": "add_layer", "layerType": "audio",
                        "name": "Bed", "properties": { "src": bed } }] }),
                ))
                .await;
                assert!(added.ok, "{}", added.text);
            }
        }
        let room_scene = svc
            .store()
            .get_project_readonly(&room)
            .await
            .unwrap()
            .unwrap()
            .document
            .scenes[0]
            .id
            .clone();
        let started = std::time::Instant::now();
        let hit = Box::pin(edit_call(
            &svc,
            json!({ "project": room, "ops": [{ "op": "place_sounds", "scene": room_scene,
                "under": -24, "at": [{ "at": 0.5, "sound": "hit.wav" }] }] }),
        ))
        .await;
        println!("place_sounds over a bed: {:?}", started.elapsed());
        let receipt = &hit.data["reports"][0]["report"];
        let summary = receipt["summary"].as_str().unwrap_or_default();
        assert!(
            hit.ok
                && summary.contains(" · peak: sfx-")
                && summary.contains(" dB over the rest of the mix (-26 dBFS) at 0.")
                && summary.contains(" (the rest of the mix leaves room for -"),
            "{receipt}"
        );
        let doc = svc
            .store()
            .get_project_readonly(&room)
            .await
            .unwrap()
            .unwrap()
            .document;
        let bed = doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Bed")
            .expect("bed");
        let effect = doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.id.starts_with("sfx-"))
            .expect("hit");
        assert!(
            bed.animations.iter().all(|a| a.name() == "Auto tail fade") && effect.volume < 1.0,
            "{:?} {}",
            bed.animations,
            effect.volume
        );
        let mix = crate::mix_peaks::mix_peaks_of(&svc, &doc.scenes[0], false, &[]).await;
        let mix = mix.expect("a mix");
        assert!(mix.places.is_empty(), "{:?}", mix.places);
        // The same click put down by hand at twice its level passes the limiter: check names the
        // place on its "mix:" line, and check {fix:"auto"} turns it down and measures the mix
        // before and after.
        let added = Box::pin(edit_call(
            &svc,
            json!({ "project": room, "ops": [{ "op": "add_layer", "layerType": "audio",
                "name": "Click", "properties": { "src": effect.src, "mediaStart": 1.0,
                "mediaDuration": effect.media_duration,
                "mediaSourceDuration": effect.media_source_duration, "volume": 2.0 } }] }),
        ))
        .await;
        assert!(added.ok, "{}", added.text);
        let started = std::time::Instant::now();
        let checked = Box::pin(svc.call(
            ToolVerb::Check,
            json!({ "project": room, "pixels": false }),
            caller.clone(),
        ))
        .await
        .expect("check");
        println!("check with a mix line: {:?}", started.elapsed());
        let mix = checked
            .text
            .lines()
            .find(|l| l.starts_with("mix: "))
            .unwrap_or_default();
        assert!(
            mix.contains(" with render loudness \"off\"")
                && mix.contains("1 s +")
                && mix.contains("; check {fix:\"auto\"} turns down 1 of 1 place"),
            "{}",
            checked.text
        );
        let fixed = Box::pin(svc.call(
            ToolVerb::Check,
            json!({ "project": room, "pixels": false, "fix": "auto", "rules": ["mix"] }),
            caller.clone(),
        ))
        .await
        .expect("check fix");
        assert!(
            fixed.text.contains(" in one edit (now rev ")
                && fixed.text.contains(", mix at 1 s; each under fixed below")
                && fixed.text.contains("  fixed mix 1 s (")
                && fixed
                    .text
                    .lines()
                    .any(|l| l.starts_with("mix fix: the limiter works at 1 -> ")),
            "{}",
            fixed.text
        );
        // data.applied says the same: the ops saved, the new revision and the mix line.
        let applied = &fixed.data["applied"];
        assert!(
            applied["ops"].as_u64().is_some_and(|ops| ops > 0)
                && applied["rev"] == fixed.data["rev"]
                && applied["mix"]
                    .as_str()
                    .is_some_and(|mix| mix.starts_with("mix fix: the limiter works at 1 -> ")),
            "{applied}"
        );

        // A library sound comes into the media library once, with its credit, and is reused: a
        // sound kino makes itself (footsteps) everywhere; a pack's sound when its download is kept
        // (copied from KINO_SOUND_PACKS or this Mac's kino data; never downloaded here, unless a
        // hand run sets KINO_SOUND_DOWNLOAD=1).
        let packs = std::env::var_os("KINO_SOUND_PACKS")
            .map(PathBuf::from)
            .or_else(|| {
                let home = std::env::var_os("HOME")?;
                Some(crate::setup::home_data_dir(std::path::Path::new(&home)).join("sound-library"))
            });
        let kept_packs = ws.dir.join("sound-library");
        std::fs::create_dir_all(&kept_packs).expect("packs");
        for pack in packs
            .and_then(|dir| std::fs::read_dir(dir).ok())
            .into_iter()
            .flatten()
            .flatten()
        {
            if pack.path().extension().is_some_and(|e| e != "part") {
                let _ = std::fs::copy(pack.path(), kept_packs.join(pack.file_name()));
            }
        }
        let svc = if std::env::var("KINO_SOUND_DOWNLOAD").as_deref() == Ok("1") {
            AgentService::open(ServiceConfig::new(&ws.dir)).expect("open")
        } else {
            svc
        };
        let place = |at: Value| {
            Box::pin(edit_call(
                &svc,
                json!({ "project": pid, "ops": [{ "op": "place_sounds", "scene": scene, "at": at }] }),
            ))
        };
        let credited = |prefix: &str| {
            svc.media()
                .read_all_records()
                .expect("records")
                .into_iter()
                .filter(|r| {
                    r.extra
                        .get("credit")
                        .and_then(|c| c["id"].as_str())
                        .is_some_and(|id| id.starts_with(prefix))
                })
                .collect::<Vec<_>>()
        };
        for round in 0..2 {
            let started = std::time::Instant::now();
            let placed = place(json!([{ "at": 0.2 + round as f64, "what": "footstep" }])).await;
            assert!(placed.ok, "{}", placed.text);
            println!(
                "place_sounds what:\"footstep\" (round {round}): {:?}",
                started.elapsed()
            );
            let made = credited("sfx:footstep");
            assert_eq!(made.len(), 1, "{}", placed.text);
            assert_eq!(
                made[0].extra["credit"]["line"].as_str().unwrap_or_default(),
                format!(
                    "\"{}\" made by kino (synthesized, no source file)",
                    &made[0].extra["credit"]["id"].as_str().unwrap_or_default()[4..]
                )
            );
        }
        let have = |file: &str| kept_packs.join(file).is_file() || !svc.config().no_outside;
        if have("artisticdude-swishes.zip") {
            let placed = place(json!([{ "at": 0.4, "sound": "sfx:swish-1" }])).await;
            assert!(placed.ok, "{}", placed.text);
            let made = credited("sfx:swish-1");
            assert!(
                made.len() == 1
                    && made[0].name.as_deref() == Some("swish-1.wav")
                    && made[0].extra["credit"]["line"]
                        .as_str()
                        .is_some_and(|l| l.starts_with("\"swish-1\" from ")),
                "{made:?}"
            );
        } else {
            println!("skipped the pack sound: artisticdude-swishes.zip is not kept here");
        }
        // The pass gives a giant word (a visible action) a library click when the keyboard pack is
        // kept; offline without it, the pack cannot come in and the edit says why.
        let big = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "text", "name": "Big",
                "properties": { "text": "GO", "fontSize": 300, "x": 640, "y": 360 } }] }),
        ))
        .await;
        assert!(big.ok, "{}", big.text);
        let pass = place(json!("all")).await;
        if have("unicaegames-keyboard.zip") {
            assert!(
                pass.ok
                    && !credited("sfx:").iter().all(|r| r.extra["credit"]["id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("sfx:footstep") || id == "sfx:swish-1")),
                "{}",
                pass.text
            );
        } else {
            assert!(
                !pass.ok && pass.text.contains("The sound library could not download "),
                "{}",
                pass.text
            );
        }

        // Without a checkout (as the packaged app runs) library sounds finds its catalog through
        // kino_platform::discover_asset.
        let library = |input: Value| Box::pin(svc.call(ToolVerb::Library, input, caller.clone()));
        let sounds = library(json!({ "topic": "sounds", "search": "whoosh" }))
            .await
            .expect("library sounds");
        assert!(
            svc.config().repo_root.is_none()
                && sounds.data["sounds"]
                    .as_array()
                    .is_some_and(|list| !list.is_empty())
                && sounds
                    .text
                    .contains("\nsfx:swish-1 to swish-13 0.1-0.2s: swish whoosh"),
            "{}",
            sounds.text
        );

        // A library track is measured for its beat when it comes in (a kept 1.5 s click track).
        let catalog = crate::sound_library::load_catalog(&svc).expect("catalog");
        let track = &catalog.music[0];
        assert!(track.url.ends_with(".mp3"), "{}", track.url);
        let clicks: Vec<f32> = (0..rate * 3 / 2)
            .map(|i| if i % (rate / 4) < 80 { 0.8 } else { 0.0 })
            .collect();
        let click_audio = kino_audio::StereoAudio::new(clicks.clone(), clicks, rate, rate, 2);
        let kept_track = kept_packs.join(format!("music-{}.mp3", track.id));
        kino_audio::write_wav_file(
            &kept_track,
            &click_audio,
            kino_audio::WavSampleFormat::Pcm16,
        )
        .expect("click track");
        let music = Box::pin(svc.call(
            ToolVerb::Project,
            json!({ "action": "import", "file": format!("music:{}", track.id) }),
            caller.clone(),
        ))
        .await
        .expect("music import");
        let music_id = music.data["media"]["id"].as_str().expect("media id");
        let beats = PathBuf::from(format!(
            "{}.beats",
            svc.media().media_path(music_id).display()
        ));
        assert!(beats.is_file(), "{}", music.text);

        // Openverse (a local stub here; nothing leaves this computer): off until Settings turns
        // sound search on, then found sounds list with their license and import with their credit.
        let off = library(json!({ "topic": "sounds", "name": "openverse", "search": "door slam" }))
            .await
            .expect_err("search off");
        assert!(off.to_string().contains("Sound search is off"), "{off}");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("stub");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let heads = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let id = "0e3c2b4a-1111-2222-3333-444455556666";
        let record = json!({ "id": id, "title": "Door slam", "creator": "ann", "license": "cc0",
            "duration": 500, "url": format!("{base}/files/door.wav"), "provider": "freesound",
            "foreign_landing_url": "https://freesound.org/s/1/" });
        let listing = json!({ "result_count": 2, "results": [record.clone(),
            { "id": "x", "title": "No", "license": "by-nc", "duration": 500, "url": format!("{base}/files/no.wav") }] });
        let door = {
            let short: Vec<f32> = tone_half(rate);
            let path = ws.dir.join("door.wav");
            let audio = kino_audio::StereoAudio::new(short.clone(), short, rate, rate, 2);
            kino_audio::write_wav_file(&path, &audio, kino_audio::WavSampleFormat::Pcm16)
                .expect("door");
            std::fs::read(&path).expect("door bytes")
        };
        // The same stub as Wikimedia Commons: one recording, and a busy answer.
        let commons = json!({ "query": { "pages": { "9": { "pageid": 9, "index": 1,
            "title": "File:Harbor foghorn.wav", "videoinfo": [{ "duration": 0.5, "size": 100,
                "mime": "audio/wav", "url": format!("{base}/files/door.wav"),
                "descriptionurl": "https://commons.wikimedia.org/wiki/File:Harbor_foghorn.wav",
                "extmetadata": { "LicenseShortName": { "value": "CC0" },
                    "Artist": { "value": "<b>Cy</b>" } } }] } } } });
        let older = commons.clone();
        // A clip with a small picture, found on the second try of a busy search.
        let clips = json!({ "query": { "pages": { "8": { "pageid": 8, "index": 1,
            "title": "File:Harbor.webm", "videoinfo": [{ "duration": 9, "size": 100,
                "mime": "video/webm", "width": 640, "height": 360,
                "url": format!("{base}/files/harbor.webm"),
                "thumburl": format!("{base}/files/thumb.png"),
                "extmetadata": { "LicenseShortName": { "value": "CC0" } } }] } } } });
        let too_busy = json!({ "error": { "code": "cirrussearch-too-busy-error",
            "info": "Search is currently too busy. Please try again later." } });
        let thumb = {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbImage::from_pixel(330, 186, image::Rgb([200, 40, 40]))
                .write_to(&mut png, image::ImageFormat::Png)
                .expect("thumb");
            png.into_inner()
        };
        let seen = heads.clone();
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut crowded = 1;
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut head = Vec::new();
                let mut byte = [0u8; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut byte).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => head.extend_from_slice(&byte[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&head).to_lowercase();
                let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                seen.lock().expect("heads").push(head);
                if path.contains("busy") {
                    let _ = socket
                        .write_all(b"HTTP/1.1 429 Too Many Requests\r\nretry-after: 75\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                        .await;
                    continue;
                }
                let (kind, body) = if path.starts_with("/w/api.php?") {
                    if path.contains("web") {
                        ("text/html", b"<html>".to_vec())
                    } else if path.contains("filetype%3avideo") && crowded > 0 {
                        crowded -= 1;
                        ("application/json", too_busy.to_string().into_bytes())
                    } else if path.contains("filetype%3avideo") {
                        ("application/json", clips.to_string().into_bytes())
                    } else {
                        ("application/json", commons.to_string().into_bytes())
                    }
                } else if path.starts_with("/v1/audio/?") {
                    ("application/json", listing.to_string().into_bytes())
                } else if path == format!("/v1/audio/{id}/") {
                    ("application/json", record.to_string().into_bytes())
                } else if path == "/files/door.wav" {
                    ("audio/wav", door.clone())
                } else if path == "/files/thumb.png" {
                    ("image/png", thumb.clone())
                } else {
                    ("text/plain", Vec::new())
                };
                let status = if body.is_empty() {
                    "404 Not Found"
                } else {
                    "200 OK"
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            }
        });
        crate::sound_search::stub_api(Some(format!("{base}/v1/audio/")));
        let mut settings = svc.dashboard_state().settings();
        settings.sounds.search = true;
        svc.dashboard_state()
            .replace_settings(settings)
            .await
            .expect("settings");
        let found =
            library(json!({ "topic": "sounds", "name": "openverse", "search": "door  slam" }))
                .await
                .expect("openverse search");
        assert_eq!(
            found.text,
            format!(
                "1 commercial-use sounds for \"door slam\" (10 s or less; Freesound previews are MP3s):\nopenverse:{id} 'Door slam' 0.5s by ann (freesound, CC0)\nImport one: project {{action:\"import\", file:\"<id>\"}}; kino keeps its credit (license, creator, page) with the file.\nFreesound is not searched: no Freesound API key in kino Settings (optional, free).\nMade using Openverse. Not endorsed or certified by Openverse."
            )
        );
        let brought = Box::pin(svc.call(
            ToolVerb::Project,
            json!({ "action": "import", "file": format!("openverse:{}", id.to_uppercase()) }),
            caller.clone(),
        ))
        .await
        .expect("openverse import");
        assert!(
            brought.text.ends_with("\ncredit kept with the file: \"Door slam\" by ann, CC0 (https://freesound.org/s/1/) (Freesound preview (MP3), not the original file).")
                && brought.data["media"]["credit"]["source"] == "openverse",
            "{}",
            brought.text
        );
        crate::sound_search::stub_api(None);
        crate::commons::stub_api(Some(format!("{base}/w/api.php")));
        let ask = |search: &str| {
            library(json!({ "topic": "sounds", "name": "commons", "search": search }))
        };
        let found = ask("foghorn").await.expect("commons search");
        assert!(
            found
                .text
                .ends_with("\ncommons:9 \"Harbor foghorn\" 0:01 1 MB, CC0, Cy"),
            "{}",
            found.text
        );
        assert_eq!(
            found.next.as_deref(),
            Some(r#"project {"action":"import","file":"commons:9"}"#)
        );
        let brought = Box::pin(svc.call(
            ToolVerb::Project,
            json!({ "action": "import", "file": "commons:9" }),
            caller.clone(),
        ))
        .await
        .expect("commons import");
        assert_eq!(
            brought.data["media"]["credit"]["creator"], "Cy",
            "{}",
            brought.text
        );
        for (search, said) in [
            ("web", "sent a web page instead of data"),
            ("busy", "asked kino to wait 75 s (HTTP 429)"),
        ] {
            let refused = ask(search).await.expect("answer");
            assert!(
                !refused.ok && refused.text.contains(said),
                "{}",
                refused.text
            );
        }
        // The wait Commons named holds the next search back: it is not sent. (A test's second
        // is a millisecond.)
        let held = ask("another").await.expect("answer");
        assert!(held.text.contains("so it was not asked"), "{}", held.text);
        // An answer kept longer than a day is still given while Commons does not answer.
        let kept = crate::footage_finder::search_cache_file(
            &svc.config().data_dir,
            "commons\naudio\nold busy horn",
        );
        std::fs::create_dir_all(kept.parent().expect("folder")).expect("cache");
        std::fs::write(&kept, json!({ "at": 1, "results": older }).to_string()).expect("kept");
        let old = ask("old busy horn").await.expect("answer");
        assert!(old.text.contains("commons:9 "), "{}", old.text);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        // A song search that finds none names kino's own tracks.
        let songs = library(json!({ "topic": "soundtrack", "source": "commons",
            "search": "calm piano" }))
        .await
        .expect("songs");
        assert!(
            songs.text.contains("0 songs for") && songs.text.contains("\nmusic:"),
            "{}",
            songs.text
        );
        let clips = library(json!({ "topic": "footage", "search": "harbor" }))
            .await
            .expect("clips");
        assert!(
            clips.text.contains("commons:8 \"Harbor\""),
            "{}",
            clips.text
        );
        // A busy search is asked again, and a full answer is kept: no new request.
        ask("foghorn").await.expect("kept answer");
        let asked = |words: &str| -> Vec<String> {
            let heads = heads.lock().expect("heads");
            let found = heads.iter().filter(|h| h.contains(words)).cloned();
            found.collect()
        };
        let tries = asked("filetype%3avideo+harbor");
        assert_eq!(tries.len(), 2, "{tries:?}");
        assert_eq!(asked("another").len(), 0);
        assert_eq!(asked("filetype%3aaudio+foghorn").len(), 1);
        // Its small picture, drawn on one sheet and kept for the next search.
        let sheet = &clips.data["images"][0];
        let drawn = image::open(sheet["path"].as_str().expect("path")).expect("sheet");
        assert!(sheet["data"].is_string() && drawn.to_rgb8().get_pixel(120, 60)[0] > 150);
        let thumbs = std::fs::read_dir(ws.dir.join("footage/thumbs")).expect("thumbs");
        assert_eq!(thumbs.count(), 1);
        crate::commons::stub_api(None);
        server.abort();
        heads.lock().expect("heads").truncate(3);
        // Each request named kino and asked for nothing about the person.
        let heads = heads.lock().expect("heads").clone();
        assert!(
            heads.len() == 3
                && heads.iter().all(|h| h
                    .contains("\r\nuser-agent: kino (https://github.com/bayshores/kino)\r\n")
                    && !h.contains("cookie")
                    && !h.contains("authorization")),
            "{heads:?}"
        );
    }

    /// A 0.5 s tone at `rate` (a found sound in the Openverse stub).
    fn tone_half(rate: u32) -> Vec<f32> {
        (0..rate / 2)
            .map(|i| 0.4 * (i as f32 * 660.0 * std::f32::consts::TAU / rate as f32).sin())
            .collect()
    }

    #[tokio::test]
    async fn board_shots_keep_their_clip_sound_with_keep_line() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("board-keep");
        let svc = ws.service();
        // A five-second clip with sound (made by ffmpeg, nothing plays); skipped without ffmpeg.
        let clip = ws.dir.join("talk.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x406080:s=160x90:d=5",
            ])
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=300:duration=5:sample_rate=48000",
            ])
            .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
            .arg(&clip)
            .status()
            .is_ok_and(|s| s.success());
        if !made {
            println!("skipped: ffmpeg is not on this computer");
            return;
        }
        let pid = create_sample_project(&svc, "Board keep").await;
        let caller = CallerContext::for_channel("test");
        let imported = Box::pin(svc.call(
            ToolVerb::Project,
            json!({ "action": "import", "file": clip, "project": pid }),
            caller,
        ))
        .await
        .expect("import");
        let name = imported.data["media"]["name"].as_str().expect("name");
        let src = imported.data["media"]["src"].as_str().expect("src");
        // library media finds a file by part of its name and lists the one video's shots.
        let media = |search: &str| {
            Box::pin(svc.call(
                ToolVerb::Library,
                json!({ "topic": "media", "search": search }),
                CallerContext::for_channel("test"),
            ))
        };
        let found = media("TAL").await.expect("media");
        assert!(
            found
                .text
                .starts_with(&format!("{src} '{name}' video/mp4 160×90 "))
                && found.text.contains(
                    "s · 1 shot\nshots: 1 (no cuts found) · crop with look {mode:\"source\", layer}"
                )
                && found.data["total"] == 1,
            "{}",
            found.text
        );
        // A video imported before kino found shots gets them now, kept in its record.
        let id = kino_store::parse_media_source(src).expect("media src").id;
        svc.media()
            .update_record(&id, |now| {
                let mut next = now.clone();
                for key in ["shots", "holds", "shotsFound"] {
                    next.extra.remove(key);
                }
                Some(next)
            })
            .await
            .expect("forget shots");
        let again = media("TAL").await.expect("media");
        let kept = svc.media().read_record(&id).expect("record").expect("kept");
        assert!(
            again.text.contains("\nshots: 1 (no cuts found) · crop")
                && kept.extra["shots"].as_array().map(Vec::len) == Some(1)
                && kept.extra["shotsFound"]["version"] == 5,
            "{}",
            again.text
        );
        let none = media("nothing-like-it").await.expect("media");
        assert_eq!(
            none.text,
            "No media matches. project {action:\"import\", file} adds a local file."
        );
        // The clip's sound is also the music, so the board covers its 5 s; shot 1 keeps 0.5 to
        // 1.5 s of its own sound.
        let shot = json!({ "cue": 0, "dur": 5, "pacing": "free", "media": name,
            "in": 0, "crop": "whole", "subject": "none", "follow": "steady",
            "sound": { "keep": [0.5, 1.5] }, "text": "none", "why": "the clip's own words" });
        let boarded = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "add_layer", "layerType": "audio", "name": "Song", "properties": { "src": src } },
                { "op": "board", "music": "Song", "shots": [shot] },
            ] }),
        ))
        .await;
        assert!(boarded.ok, "{}", boarded.text);
        let built = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "compose", "from": "board" }] }),
        ))
        .await;
        assert!(
            built.text.contains(
                "board: 1 shot keeps the clip's own sound (1 s, keep_line, subtitle off)"
            ),
            "{}",
            built.text
        );
        // board {snap:"beats"}: with the song's saved shape (a drop at 2 s) and beats (every
        // 0.5 s from 0.25 s), the cut after the drop moves onto every other beat from it.
        let file = svc.media().media_path(src.rsplit('/').next().expect("id"));
        let song =
            json!({ "version": 7, "sections": [{ "at": 2.0, "kind": "drop", "weight": 1.0 }] });
        let grid: Vec<f64> = (0..10).map(|i| 0.25 + f64::from(i) * 0.5).collect();
        std::fs::write(format!("{}.song", file.display()), song.to_string()).expect("song");
        let beats = json!({ "bpm": 120, "period": 0.5, "beats": grid });
        std::fs::write(format!("{}.beats", file.display()), beats.to_string()).expect("beats");
        let first = json!({ "cue": 0, "dur": 2.2, "pacing": "free", "media": name, "in": 0,
            "crop": "whole", "subject": "none", "follow": "steady", "sound": "none", "text": "none", "why": "open" });
        let second = json!({ "cue": 2.2, "dur": 2.8, "pacing": "beat_cut", "media": name, "in": 2.2,
            "crop": "whole", "subject": "none", "follow": "steady", "sound": "none", "text": "none", "why": "drop" });
        let snapped = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "board", "snap": "beats", "music": "Song", "shots": [first, second] },
            ] }),
        ))
        .await;
        assert!(
            snapped.ok
                && snapped.text.contains(
                    "snap: 1 cut after the drop at 2 s moved onto the beat (every 2 beats; most 0.05 s): 2.2->2.25"
                ),
            "{}",
            snapped.text
        );
    }

    #[tokio::test]
    async fn compose_footage_builds_an_edit_from_the_clips_and_again_replaces_it() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("compose-footage");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Orbit trailer").await;
        // Its fields are checked before anything is measured.
        let empty = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "compose", "footage": [] }] }),
        ))
        .await;
        assert!(
            empty
                .text
                .contains("footage is a list of 1 to 12 imported clips"),
            "{}",
            empty.text
        );
        // An eight-second moving clip, no sound (made by ffmpeg); skipped without ffmpeg.
        let clip = ws.dir.join("moving.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .args(["testsrc2=s=320x180:d=8:r=24", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status()
            .is_ok_and(|s| s.success());
        if !made {
            eprintln!("skipped: ffmpeg is not on this computer");
            return;
        }
        let caller = CallerContext::for_channel("test");
        let import = json!({ "action": "import", "file": clip, "project": pid });
        Box::pin(svc.call(ToolVerb::Project, import, caller))
            .await
            .expect("import");
        let compose =
            json!({ "project": pid, "ops": [{ "op": "compose", "footage": ["moving"] }] });
        // A dry run shows the whole plan in words and saves nothing.
        let mut dry = compose.clone();
        dry["dry_run"] = json!(true);
        let planned = Box::pin(edit_call(&svc, dry)).await;
        let plan = planned.data["plan"].as_array().cloned().unwrap_or_default();
        assert!(
            planned.ok
                && plan.len() > 2
                && plan
                    .iter()
                    .any(|l| l.as_str().is_some_and(|l| l.starts_with("shot 1: ")))
                && planned.data.get("finished").is_none(),
            "{}",
            planned.text
        );
        let built = Box::pin(edit_call(&svc, compose.clone())).await;
        // The edit is finished before it is saved: check's safe fixes, what is left, and the
        // next call; the receipt keeps 2 lines of the plan.
        let finished = &built.data["finished"];
        // The synthetic 320x180 clip upscaled to 1920x1080 always leaves at least one
        // `soft_upscale` error regardless of which seeded deck treatment the project UUID deals,
        // so finished.next must deterministically route to check {fix:"auto"}.
        assert!(
            finished["errors"].as_u64().is_some_and(|n| n >= 1)
                && finished["left"].as_array().is_some_and(|items| {
                    items
                        .iter()
                        .any(|item| item.as_str().is_some_and(|s| s.contains("soft_upscale")))
                }),
            "{}",
            built.data
        );
        assert!(
            finished["fixed"].is_u64()
                && finished["next"].as_str() == Some("check {\"fix\":\"auto\"}")
                && built.data["plan"].as_array().is_some_and(|p| p.len() == 2),
            "{}",
            built.data
        );
        assert!(
            built.ok
                && built
                    .text
                    .contains("compose 'Scene 1' from footage: 1920×1080 ")
                && !built.text.contains(".0 s, ")
                && built.text.contains("brand orbit made for this edit: "),
            "{}",
            built.text
        );
        let made_ids = |doc: &kino_schema::Document| {
            doc.scenes[0].footage.clone().expect("footage")["made"].clone()
        };
        let first = svc
            .store()
            .get_project(&pid)
            .await
            .expect("project")
            .expect("saved")
            .document;
        let made = made_ids(&first);
        assert!(
            made.as_array()
                .is_some_and(|m| m.iter().any(|id| id == "shot-1")),
            "{made}"
        );
        assert_eq!(
            first.scenes[0].background,
            kino_schema::Paint::Solid("#0A0A0C".into())
        );
        // Composing again replaces only what it made.
        let again = Box::pin(edit_call(&svc, compose)).await;
        assert!(again.ok, "{}", again.text);
        let second = svc
            .store()
            .get_project(&pid)
            .await
            .expect("project")
            .expect("saved")
            .document;
        assert_eq!(made_ids(&second), made);
        assert_eq!(second.scenes[0].layers.len(), first.scenes[0].layers.len());
        // In a tall frame the wide clip is a card over its blurred copy, until the people scan
        // saved beside the file (with saliency) says where the eye goes: then it fills the frame
        // around it.
        let shot_kind = |doc: &kino_schema::Document| {
            let shot = doc.scenes[0].layers.iter().find(|l| l.id == "shot-1");
            shot.map(|l| l.layer_type).expect("shot-1")
        };
        let tall = json!({ "project": pid, "ops": [{ "op": "compose", "footage": ["moving"], "format": "9:16" }] });
        let card = Box::pin(edit_call(&svc, tall.clone())).await;
        assert!(card.ok, "{}", card.text);
        let store = svc.store();
        let carded = store.get_project(&pid).await.expect("read").expect("saved");
        let carded = carded.document;
        // Default framing fills the 9:16 frame (blur-fill card default retired in P1).
        assert_eq!(shot_kind(&carded), kino_schema::LayerType::Video);
        let src = carded.scenes[0].layers.iter().find(|l| l.id == "shot-1");
        let id = src
            .and_then(|l| l.src.rsplit('/').next())
            .expect("media id");
        let samples: Vec<Value> = (0..16)
            .map(|i| json!({ "t": f64::from(i) * 0.5, "faces": [], "subjects": [{ "box": [0.1, 0.3, 0.12, 0.3], "kind": "saliency" }] }))
            .collect();
        let sidecar = svc.media().sidecar_path(id, ".subjects-v1");
        let scan = json!({ "version": 1, "saliency": true, "samples": samples });
        std::fs::write(&sidecar, scan.to_string()).expect("people scan");
        let filled = Box::pin(edit_call(&svc, tall)).await;
        assert!(filled.ok, "{}", filled.text);
        let filled = store.get_project(&pid).await.expect("read").expect("saved");
        let filled = filled.document;
        let shot = filled.scenes[0].layers.iter().find(|l| l.id == "shot-1");
        let shot = shot.expect("shot-1");
        assert!(
            shot.layer_type == kino_schema::LayerType::Video && shot.width > 1080.0,
            "{shot:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn record_keeps_the_video_with_its_pointer_and_clicks() {
        let _guard = perf_gate().read().await;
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
        let compact = recorder::compact_recording(&meta, &events);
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
        // Keeping the video needs FFmpeg, which the agent CI job does not install.
        let clip = ws.dir.join("clip.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=gray:s=160x120:d=1",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&clip)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("skipping the keep half: no ffmpeg on PATH");
            return;
        }
        // A stand-in helper: start writes a finished folder, stop says it stopped.
        let helper = ws.dir.join("kino-recorder.sh");
        let mut events_text = String::new();
        for event in &events {
            events_text.push_str(&format!("{event}\n"));
        }
        std::fs::write(ws.dir.join("events.jsonl"), events_text).expect("events");
        std::fs::write(
            &helper,
            format!(
                r#"#!/bin/sh
echo '{{"event":"ready"}}'
while IFS= read -r line; do
  id=$(echo "$line" | sed 's/^{{"id":\([0-9]*\).*/\1/')
  case "$line" in
    *'"method":"permissions"'*) echo "{{\"id\":$id,\"result\":{{\"screen\":true,\"accessibility\":true,\"inputMonitoring\":true}}}}" ;;
    *'"method":"start"'*)
      folder=$(echo "$line" | sed 's/.*"folder":"\([^"]*\)".*/\1/')
      mkdir -p "$folder"; cp '{clip}' "$folder/screen.mp4"; cp '{events}' "$folder/events.jsonl"
      echo '{meta}' > "$folder/recording.json"
      echo "{{\"id\":$id,\"result\":{{\"target\":{{\"kind\":\"window\",\"app\":\"Notes\"}}}}}}" ;;
    *'"method":"mark"'*) echo "{{\"id\":$id,\"result\":{{\"label\":\"open Export\",\"t\":1.0}}}}" ;;
    *'"method":"stop"'*) echo "{{\"id\":$id,\"result\":{{\"state\":\"stopped\",\"stopped\":\"agent\"}}}}" ;;
  esac
done
"#,
                clip = clip.display(),
                events = ws.dir.join("events.jsonl").display(),
                meta = json!({ "state": "stopped", "stopped": "agent", "frame": { "width": 800, "height": 600 }, "duration": 2.0 }),
            ),
        )
        .expect("helper");
        std::fs::set_permissions(&helper, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("chmod");
        svc.recorder().use_helper(&helper);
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
        let mark = record(json!({ "step": "mark", "label": "open Export" }))
            .await
            .expect("mark");
        assert!(mark.text.contains("at 1 s"), "{}", mark.text);
        let done = record(json!({ "step": "stop" })).await.expect("stop");
        assert_eq!(done.data["clicks"], json!(1), "{}", done.text);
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

    /// Footage that follows and steadies: track keeps a path on the scene, pin makes a layer
    /// follow it, stabilize plays a steadied copy. They run on the kino-cutout helper
    /// (KINO_CUTOUT_HELPER, or kino.app's own); without it each is refused in plain words.
    #[tokio::test]
    async fn footage_follows_and_steadies() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("footage");
        let svc = &ws.service();
        let created = svc.store().create_project(create_document(), None).await;
        let clips = created.expect("clip project").document.id;
        let clips = clips.as_str();
        let edit = |ops: Value| {
            let input = json!({ "project": clips, "ops": ops });
            async move {
                svc.call(ToolVerb::Edit, input, CallerContext::for_channel("test"))
                    .await
                    .expect("edit")
            }
        };
        let doc = || async {
            let found = svc.store().get_project(clips).await.expect("read");
            found.expect("project").document
        };
        // engine "color" (no helper, no FFmpeg): a gray card on a white screenshot keeps its fill
        // with keepInside, and the layer itself plays "<name> (clear).png".
        let tile = ws.dir.join("tile.png");
        let card = image::RgbaImage::from_fn(40, 30, |x, y| {
            let on_card = (10..30).contains(&x) && (8..22).contains(&y);
            image::Rgba(if on_card {
                [200, 200, 200, 255]
            } else {
                [255; 4]
            })
        });
        card.save(&tile).expect("tile.png");
        let import = json!({ "action": "import", "file": tile, "project": clips });
        let caller = CallerContext::for_channel("test");
        let imported = svc.call(ToolVerb::Project, import, caller).await;
        let tile_src = imported.expect("import").data["media"]["src"]
            .as_str()
            .expect("src")
            .to_string();
        let tile_layer = json!({ "op": "add_layer", "layerType": "image", "name": "Tile",
            "properties": { "src": tile_src, "x": 0, "y": 0, "width": 400, "height": 300 } });
        let grow = json!({ "op": "cut_out", "layer": "Tile", "engine": "color", "grow": 2 });
        let refused = edit(json!([tile_layer, grow])).await;
        assert!(
            !refused.ok && refused.text.contains("grow is for the subject engines"),
            "{}",
            refused.text
        );
        let cleared = edit(json!([tile_layer,
            { "op": "cut_out", "layer": "Tile", "engine": "color", "keepInside": true }
        ]))
        .await;
        assert!(
            cleared.ok
                && cleared
                    .text
                    .contains("cleared #ffffff (border) and the layer now plays tile (clear).png")
                && cleared.text.contains("76.7% clear, 0% partly"),
            "{}",
            cleared.text
        );
        let plays = doc().await.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Tile")
            .map(|l| l.src.clone());
        assert!(plays.is_some_and(|src| src != tile_src));
        // A shaky clip: a still pattern seen through a window that jumps a few pixels a frame.
        let walk = ws.dir.join("walk.mp4");
        let made_walk = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "smptehdbars=s=480x270:d=2:r=30",
            ])
            .args([
                "-vf",
                "crop=320:180:x='80+12*sin(n*1.7)':y='45+9*cos(n*2.3)'",
            ])
            .args(["-pix_fmt", "yuv420p"])
            .arg(&walk)
            .status()
            .is_ok_and(|s| s.success());
        if !made_walk {
            eprintln!("skipping track, pin and stabilize: no ffmpeg here");
            return;
        }
        let import = json!({ "action": "import", "file": walk, "project": clips });
        let imported = svc
            .call(
                ToolVerb::Project,
                import,
                CallerContext::for_channel("test"),
            )
            .await
            .expect("import");
        let walk_src = imported.data["media"]["src"].as_str().expect("src");
        let added = edit(json!([
            { "op": "add_layer", "layerType": "video", "name": "Walk",
              "properties": { "src": walk_src, "x": 0, "y": 0, "width": 1920, "height": 1080 } },
            { "op": "add_layer", "layerType": "text", "name": "Tag",
              "properties": { "text": "Tag", "x": 100, "y": 100, "width": 200, "height": 80 } },
        ]))
        .await;
        assert!(added.ok, "{}", added.text);
        let no_track = edit(json!([{ "op": "pin", "layer": "Tag", "to": "dot" }])).await;
        assert!(
            !no_track.ok && no_track.text.contains("make one first with track"),
            "{}",
            no_track.text
        );
        let tracked = edit(json!([
            { "op": "track", "layer": "Walk", "at": 1, "point": [50, 50], "name": "dot" }
        ]))
        .await;
        let helper = kino_platform::helpers::HelperDiscovery::for_current_process(None)
            .resolve(kino_platform::helpers::HelperKind::Cutout);
        if helper.is_none() {
            assert!(
                !tracked.ok && tracked.text.contains("kino-cutout helper"),
                "{}",
                tracked.text
            );
            let steadied = edit(json!([{ "op": "stabilize", "layer": "Walk" }])).await;
            assert!(
                !steadied.ok && steadied.text.contains("kino-cutout helper"),
                "{}",
                steadied.text
            );
            let cut = edit(json!([{ "op": "cut_out", "layer": "Walk" }])).await;
            assert!(
                !cut.ok && cut.text.contains("kino-cutout helper"),
                "{}",
                cut.text
            );
            // A move's own cut-out is optional: without the engine the move goes on and tints.
            let flash =
                json!([{ "op": "move", "name": "backdrop-flash", "layer": "Walk", "at": 0.3 }]);
            let flash = edit(flash).await;
            assert!(
                flash.ok
                    && flash.text.contains("no cut-out made (")
                    && flash.text.contains("the move goes on without it")
                    && !flash.text.contains("made the subject"),
                "{}",
                flash.text
            );
            return;
        }
        Box::pin(cut_out_body(&ws, svc, clips)).await;
        assert!(
            tracked.ok && tracked.text.contains("frames at 30 fps"),
            "{}",
            tracked.text
        );
        let pinned = edit(json!([
            { "op": "pin", "layer": "Tag", "to": "dot", "offset": [0, -80] }
        ]))
        .await;
        assert!(pinned.ok, "{}", pinned.text);
        let pinned_doc = doc().await;
        let scene = &pinned_doc.scenes[0];
        let dot = &scene.tracks.as_ref().expect("tracks")[0];
        // The tracked point starts in the middle of the full-frame clip at file second 1.
        let mid = dot.samples.iter().find(|s| (s[0] - 1.0).abs() < 0.02);
        let mid = mid.expect("a sample at 1 s");
        assert!(
            (mid[1] - 960.0).abs() < 60.0 && (mid[2] - 540.0).abs() < 60.0,
            "{mid:?}"
        );
        let tag = scene.layers.iter().find(|l| l.name == "Tag").expect("tag");
        let pin = tag.pin.as_ref().expect("pin");
        assert_eq!(
            (pin.path.len(), pin.offset),
            (dot.samples.len(), [0.0, -80.0])
        );
        let freed = edit(json!([{ "op": "pin", "layer": "Tag", "to": null }])).await;
        assert!(
            freed.ok && freed.text.contains("unpinned"),
            "{}",
            freed.text
        );
        let steadied = edit(json!([{ "op": "stabilize", "layer": "Walk", "smooth": 1 }])).await;
        let replaced = steadied.text.contains("plays /api/media/");
        assert!(
            steadied.ok && (replaced || steadied.text.contains("kept original")),
            "{}",
            steadied.text
        );
        if replaced {
            let steady_doc = doc().await;
            let walk_layer = steady_doc.scenes[0]
                .layers
                .iter()
                .find(|l| l.name == "Walk");
            let plays = walk_layer.map(|l| l.src.as_str());
            assert!(plays.is_some_and(|src| src != walk_src), "{plays:?}");
        }
    }

    #[tokio::test]
    async fn a_layer_lies_on_a_flat_rectangle_of_a_moving_shot() {
        let ws = TempWorkspace::new("surface");
        let svc = ws.service();
        // A still picture seen by a camera that slides 44 pixels right and 14 down in a second.
        let file = ws.dir.join("wall.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "nullsrc=s=480x270:d=2:r=30",
            ])
            .args([
                "-vf",
                "geq=lum='128+90*sin(X/9)*cos(Y/7+X/31)':cb=128:cr=128,loop=-1:1,crop=320:180:x='20+n*1.5':y='20+n/2',trim=duration=2",
            ])
            .args(["-pix_fmt", "yuv444p"])
            .arg(&file)
            .status()
            .is_ok_and(|s| s.success());
        if !made {
            eprintln!("skipping the surface: no ffmpeg here");
            return;
        }
        let call = async |tool: ToolVerb, args: Value| {
            let answer = svc.call(tool, args, CallerContext::for_channel("test"));
            let answer = Box::pin(answer).await.expect("an answer");
            assert!(answer.ok, "{}", answer.text);
            answer
        };
        let made = svc.store().create_project(create_document(), None).await;
        let id = made.expect("a project").document.id;
        let import = json!({ "action": "import", "file": file, "project": id });
        let imported = call(ToolVerb::Project, import).await;
        let src = &imported.data["media"]["src"];
        let ops = json!([
            { "op": "add_layer", "layerType": "video", "name": "Wall",
              "properties": { "src": src, "x": 0, "y": 0, "width": 1920, "height": 1080 } },
            { "op": "add_layer", "layerType": "text", "name": "Tag",
              "properties": { "text": "Tag", "x": 100, "y": 100, "width": 200, "height": 80 } },
            { "op": "track", "layer": "Wall", "at": 0, "name": "page",
              "corners": [[40, 30], [90, 30], [90, 80], [40, 80]] },
            { "op": "pin", "layer": "Tag", "to": "page", "fill": true },
        ]);
        let edited = call(ToolVerb::Edit, json!({ "project": id, "ops": ops })).await;
        let said = "\"Tag\" lies on \"page\" in perspective";
        assert!(edited.text.contains(said), "{}", edited.text);
        let document = svc
            .store()
            .get_project(&id)
            .await
            .unwrap()
            .unwrap()
            .document;
        let scene = &document.scenes[0];
        let tag = scene.layers.iter().find(|l| l.name == "Tag").expect("tag");
        let context = kino_anim::evaluate::EvalContext::layer_default();
        for (t, wanted) in [(0.0, (1248.0, 594.0)), (1.0, (984.0, 510.0))] {
            let now = kino_anim::evaluate::evaluate_layer(tag, t, &context).expect("a place");
            let center = (now.x + tag.width / 2.0, now.y + tag.height / 2.0);
            let off = (center.0 - wanted.0).hypot(center.1 - wanted.1);
            assert!(off < 2.0, "{t} s: {center:?}, not {wanted:?}");
            assert!((now.scale_x * tag.width - 960.0).abs() < 12.0);
        }
    }

    #[tokio::test]
    async fn a_part_with_no_subject_is_tried_once() {
        let ws = TempWorkspace::new("cutout-tried");
        let svc = ws.service();
        let media = format!("{}.webm", uuid::Uuid::new_v4());
        let mut layer = kino_schema::create_layer(kino_schema::LayerType::Video);
        layer.src = format!("/api/media/{media}");
        layer.media_source_duration = 10.0;
        let part = json!({
            "media": media, "range": [0, 5], "fps": 10.0, "frames": 100, "settings": {},
        });
        layer.extra.insert("cutoutPart".into(), part);
        let mut doc = kino_schema::create_document();
        let mut scene = kino_schema::create_scene_with_id("s1");
        scene.duration = 2.0;
        scene.layers = vec![layer];
        doc.scenes = vec![scene];
        // It plays 0-2 s and holds 0.5 s: every edit asks for the rest until it was tried.
        let notes = crate::cutout_op::grow(&svc, &mut doc).await.expect("asked");
        assert!(notes[0].contains("could not be"), "{notes:?}");
        let part = doc.scenes[0].layers[0].extra.get_mut("cutoutPart");
        part.expect("the part")["tried"] = json!([0, 21]);
        let notes = crate::cutout_op::grow(&svc, &mut doc).await.expect("kept");
        assert!(notes.is_empty(), "{notes:?}");
    }

    /// cut_out with the helper: a red square on navy, as a picture and as a clip. The picture's
    /// subject and matte become PNGs; the clip's subject a WebM whose copy sits above the text
    /// that behind names, and a later op of the same edit names the new layer.
    async fn cut_out_body(ws: &TempWorkspace, svc: &AgentService, clips: &str) {
        let edit = |ops: Value| {
            let input = json!({ "project": clips, "ops": ops });
            async move {
                svc.call(ToolVerb::Edit, input, CallerContext::for_channel("test"))
                    .await
                    .expect("edit")
            }
        };
        let square = "drawbox=x=100:y=60:w=60:h=60:color=0xe61919:t=fill";
        let card = ws.dir.join("card.png");
        let boxed = ws.dir.join("box.mp4");
        for (input, extra, file) in [
            (
                "color=c=0x19285a:s=320x180:d=1",
                vec!["-frames:v", "1"],
                &card,
            ),
            (
                "color=c=0x19285a:s=320x180:r=10:d=1",
                vec!["-pix_fmt", "yuv420p"],
                &boxed,
            ),
        ] {
            let made = std::process::Command::new("ffmpeg")
                .args([
                    "-v", "error", "-y", "-f", "lavfi", "-i", input, "-vf", square,
                ])
                .args(extra)
                .arg(file)
                .status();
            assert!(made.is_ok_and(|s| s.success()), "ffmpeg made {file:?}");
        }
        let mut srcs = Vec::new();
        for file in [&card, &boxed] {
            let import = json!({ "action": "import", "file": file, "project": clips });
            let imported = svc
                .call(
                    ToolVerb::Project,
                    import,
                    CallerContext::for_channel("test"),
                )
                .await
                .expect("import");
            srcs.push(
                imported.data["media"]["src"]
                    .as_str()
                    .expect("src")
                    .to_string(),
            );
        }
        let added = edit(json!([
            { "op": "add_layer", "layerType": "image", "name": "Card",
              "properties": { "src": srcs[0], "x": 0, "y": 0, "width": 640, "height": 360 } },
            { "op": "add_layer", "layerType": "video", "name": "Box",
              "properties": { "src": srcs[1], "x": 640, "y": 0, "width": 640, "height": 360 } },
            { "op": "add_layer", "layerType": "text", "name": "Title",
              "properties": { "text": "Behind", "x": 700, "y": 100, "width": 400, "height": 120 } },
        ]))
        .await;
        assert!(added.ok, "{}", added.text);
        let picture = edit(json!([
            { "op": "cut_out", "layer": "Card" },
            { "op": "cut_out", "layer": "Card", "output": "matte", "invert": true },
        ]))
        .await;
        assert!(
            picture.ok && picture.text.contains("card (subject).png"),
            "{}",
            picture.text
        );
        assert!(
            picture.text.contains("card (matte).png"),
            "{}",
            picture.text
        );
        // engine given and a cut-out of the same layer and output made with another engine (here
        // marked "person"): the new one takes its place in the stack, its ID and its name.
        let entry = svc.store().get_project(clips).await.expect("read");
        let entry = entry.expect("project");
        let mut marked = entry.document;
        let layers = &mut marked.scenes[0].layers;
        let at = layers.iter().position(|l| l.name == "Card-subject");
        let at = at.expect("Card-subject");
        let old_id = layers[at].id.clone();
        layers[at]
            .extra
            .insert("cutoutEngine".into(), json!("person"));
        let saved = svc
            .store()
            .update_project(clips, marked, entry.revision, Default::default())
            .await;
        saved.expect("marked person");
        let swapped =
            edit(json!([{ "op": "cut_out", "layer": "Card", "engine": "subject" }])).await;
        assert!(
            swapped.ok
                && swapped.text.contains("replaced the cut-out \"Card-subject\" made with the person engine by this subject one (same place, ID and name)"),
            "{}",
            swapped.text
        );
        let entry = svc.store().get_project(clips).await.expect("read");
        let layers = entry.expect("project").document.scenes[0].layers.clone();
        let subjects = layers
            .iter()
            .filter(|l| l.extra.get("cutoutOutput") == Some(&json!("subject")))
            .count();
        let now = &layers[at];
        assert_eq!(
            (now.id.as_str(), now.name.as_str(), subjects),
            (old_id.as_str(), "Card-subject", 1)
        );
        assert_eq!(now.extra.get("cutoutEngine"), Some(&json!("subject")));
        let clip = edit(json!([
            { "op": "cut_out", "layer": "Box", "behind": "Title" },
            { "op": "update_layer", "layer": "Box-subject", "properties": { "opacity": 0.9 } },
        ]))
        .await;
        // behind with no engine: no people scan, so the person engine tries first and the
        // subject engine's cut-out is kept.
        assert!(
            clip.ok
                && clip.text.contains("box (subject).webm")
                && clip.text.contains("10 frames")
                && clip
                    .text
                    .contains("; the person engine found no one in \"Box\" (")
                && clip
                    .text
                    .contains("behind kept the subject engine's cut-out ("),
            "{}",
            clip.text
        );
        // drop mends that cut-out in place: same ID, nothing right of 40% is left, and a mark that
        // found nothing is named.
        let entry = svc.store().get_project(clips).await.expect("read");
        let layers = entry.expect("project").document.scenes[0].layers.clone();
        let old = layers.iter().find(|l| l.name == "Box-subject");
        let old = old.expect("Box-subject").clone();
        let mended = edit(json!([
            { "op": "cut_out", "layer": "Box", "drop": [[40, 0, 60, 100], { "point": [5, 5], "to": 0.5 }] }
        ]))
        .await;
        assert!(
            mended.ok
                && mended.text.contains("replaced the cut-out \"Box-subject\"")
                && mended.text.contains("drop [5, 5] found no"),
            "{}",
            mended.text
        );
        let entry = svc.store().get_project(clips).await.expect("read");
        let layers = entry.expect("project").document.scenes[0].layers.clone();
        let now = layers.iter().filter(|l| l.name.starts_with("Box-subject"));
        let now: Vec<_> = now.collect();
        assert_eq!((now.len(), &now[0].id, now[0].opacity), (1, &old.id, 0.9));
        assert_ne!(now[0].src, old.src);
        let right = |l: &kino_schema::Layer| {
            let rows = l.extra["subjectPath"].as_array().expect("path").clone();
            rows.iter()
                .filter_map(|r| r[3].as_f64())
                .fold(0.0, f64::max)
        };
        assert!(
            right(now[0]) < right(&old),
            "{:?}",
            now[0].extra["subjectPath"]
        );
        // An empty list goes back to the cut-out with no marks, kept from before.
        let back = edit(json!([{ "op": "cut_out", "layer": "Box", "keep": [] }])).await;
        assert!(back.ok && back.text.contains("cached"), "{}", back.text);
        let again = edit(json!([{ "op": "cut_out", "layer": "Box", "name": "Box again" }])).await;
        assert!(again.ok && again.text.contains("cached"), "{}", again.text);
        // Past the wait (none here, 50 s in the app) the edit answers that the cut-out is still
        // being made and changes nothing; it goes on, so the same edit sent again gets it.
        let grown = json!([{ "op": "cut_out", "layer": "Box", "grow": 1, "name": "Box grown" }]);
        crate::cutout_op::NO_WAIT.with(|wait| wait.set(true));
        let early = edit(grown.clone()).await;
        crate::cutout_op::NO_WAIT.with(|wait| wait.set(false));
        assert!(
            !early.ok
                && early.text.contains("the cut-out of \"Box\" is still being made (0% done); nothing was changed. Send the same edit again in a minute: the finished cut-out is kept, so it then answers at once.")
                && early.next.as_deref().is_some_and(|n| n.starts_with("edit {") && n.contains("\"retry\"")),
            "{} | {:?}",
            early.text,
            early.next
        );
        // With other ops, those are saved; the cut_out and the op that uses its copy are put off
        // with the call that sends them again.
        crate::cutout_op::NO_WAIT.with(|wait| wait.set(true));
        let others = edit(json!([
            grown[0],
            { "op": "update_layer", "layer": "Title", "properties": { "opacity": 0.7 } },
            { "op": "update_layer", "layer": "Box grown", "properties": { "opacity": 0.5 } },
        ]))
        .await;
        crate::cutout_op::NO_WAIT.with(|wait| wait.set(false));
        assert!(
            others.ok
                && others.text.contains("deferred [0,2]: the cut-out of \"Box\" is still being made (")
                && others.text.contains("These ops were not applied (the other ops of the edit were saved). Send them again in a minute: the finished cut-out is kept, so it then answers at once.")
                && others.next.as_deref().is_some_and(|n| n.starts_with("edit {\"ops\":[{") && n.contains("Box grown") && !n.contains("Title")),
            "{} | {:?}",
            others.text,
            others.next
        );
        let entry = svc.store().get_project(clips).await.expect("read");
        let layers = entry.expect("project").document.scenes[0].layers.clone();
        let title = layers.iter().find(|l| l.name == "Title").expect("title");
        assert_eq!(title.opacity, 0.7);
        assert!(!layers.iter().any(|l| l.name == "Box grown"));
        let later = edit(grown).await;
        assert!(
            later.ok && later.text.contains("\"Box grown\" plays"),
            "{}",
            later.text
        );
        // A clip whose picture starts 0.3 s after its file (sound from 0): the cut-out holds its
        // first picture 3 frames (at 10 fps) so it lines up with the clip (`leadPad`: 10 + 3).
        let late = ws.dir.join("late.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=48000:cl=mono",
            ])
            .args(["-itsoffset", "0.3", "-f", "lavfi", "-i"])
            .arg("color=c=0x19285a:s=320x180:r=10:d=1")
            .args([
                "-map", "0:a", "-map", "1:v", "-vf", square, "-pix_fmt", "yuv420p",
            ])
            .args(["-c:a", "aac", "-t", "1.3"])
            .arg(&late)
            .status();
        assert!(made.is_ok_and(|s| s.success()), "ffmpeg made late.mp4");
        let import = json!({ "action": "import", "file": late, "project": clips });
        let caller = CallerContext::for_channel("test");
        let imported = svc.call(ToolVerb::Project, import, caller).await;
        let late_src = imported.expect("import").data["media"]["src"].clone();
        let late_cut = edit(json!([
            { "op": "add_layer", "layerType": "video", "name": "Late",
              "properties": { "src": late_src, "x": 0, "y": 360, "width": 640, "height": 360 } },
            { "op": "cut_out", "layer": "Late" },
        ]))
        .await;
        assert!(late_cut.ok, "{}", late_cut.text);
        let entry = svc.store().get_project(clips).await.expect("read");
        let late_doc = entry.expect("project").document;
        let copy = late_doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Late-subject");
        let (_, late_file) = crate::track_op::library_file(svc, copy.expect("Late-subject"))
            .expect("the cut-out's file");
        let counted = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-select_streams", "v:0", "-count_frames"])
            .args(["-show_entries", "stream=nb_read_frames", "-of", "csv=p=0"])
            .arg(&late_file)
            .output()
            .expect("ffprobe");
        assert_eq!(String::from_utf8_lossy(&counted.stdout).trim(), "13");
        // A short shot of a longer clip cuts out only what it plays. Asked again it is the kept
        // one, and an edit that makes the copy play a later part cuts that part out too.
        let long = ws.dir.join("long.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg("color=c=0x19285a:s=320x180:r=10:d=8")
            .args(["-vf", square, "-pix_fmt", "yuv420p"])
            .arg(&long)
            .status();
        assert!(made.is_ok_and(|s| s.success()), "ffmpeg made long.mp4");
        let import = json!({ "action": "import", "file": long, "project": clips });
        let caller = CallerContext::for_channel("test");
        let imported = svc.call(ToolVerb::Project, import, caller).await;
        let long_src = imported.expect("import").data["media"]["src"].clone();
        let part = edit(json!([
            { "op": "add_layer", "layerType": "video", "name": "Long",
              "properties": { "src": long_src, "x": 640, "y": 360, "width": 640, "height": 360,
                              "mediaDuration": 1 } },
            { "op": "cut_out", "layer": "Long" },
        ]))
        .await;
        assert!(
            part.ok && part.text.contains("only the clip's 0-1.6 s were cut out"),
            "{}",
            part.text
        );
        let kept = edit(json!([{ "op": "cut_out", "layer": "Long", "name": "Long again" }])).await;
        assert!(kept.ok && kept.text.contains("cached"), "{}", kept.text);
        let slipped = edit(json!([
            { "op": "update_layer", "layer": "Long-subject", "properties": { "mediaOffset": 5 } }
        ]))
        .await;
        assert!(
            slipped.ok
                && slipped
                    .text
                    .contains("\"Long-subject\" now plays the clip's 5-6"),
            "{}",
            slipped.text
        );
        let quiet = edit(json!([
            { "op": "update_layer", "layer": "Long-subject", "properties": { "opacity": 0.8 } }
        ]))
        .await;
        assert!(
            quiet.ok && !quiet.text.contains("now plays"),
            "{}",
            quiet.text
        );
        // The picture and the clip without their subject: navy where the red square was, in a
        // copy right above the layer, and the subject goes on top of that.
        let cleaned = edit(json!([
            { "op": "cut_out", "layer": "Card", "output": "background" },
            { "op": "cut_out", "layer": "Late", "output": "background" },
        ]))
        .await;
        assert!(
            cleaned.ok && cleaned.text.contains("\"Late-background\" hides \"Late\""),
            "{}",
            cleaned.text
        );
        let entry = svc.store().get_project(clips).await.expect("read");
        let layers = entry.expect("project").document.scenes[0].layers.clone();
        let place = |name: &str| layers.iter().position(|l| l.name == name).expect("layer");
        // Asked for again it takes the first one's place, which would hide it.
        let again =
            edit(json!([{ "op": "cut_out", "layer": "Card", "output": "background" }])).await;
        assert!(
            again.ok
                && (again.text).contains("replaced the cut-out \"Card-background\" (same place"),
            "{}",
            again.text
        );
        assert_eq!(place("Late-background"), place("Late") + 1);
        assert_eq!(place("Late-subject"), place("Late") + 2);
        for name in ["Card-background", "Late-background"] {
            let (_, file) = crate::track_op::library_file(svc, &layers[place(name)]).expect("file");
            let seen = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(&file)
                .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
                .output()
                .expect("ffmpeg");
            let square = &seen.stdout[(90 * 320 + 130) * 3..][..3];
            assert!(square[0] < 60 && square[2] > 60, "{name}: {square:?}");
        }
        // points keep the object under them (followed through the clip); a point on the navy
        // background finds none, and points must be in % of the picture.
        let picked = edit(json!([
            { "op": "cut_out", "layer": "Box", "points": [[40, 50]], "time": 0.5, "name": "Box picked" }
        ]))
        .await;
        assert!(
            picked.ok
                && picked.text.contains("10 frames")
                && picked
                    .text
                    .contains("points kept 1 object picked at frame 5"),
            "{}",
            picked.text
        );
        let nothing = edit(json!([
            { "op": "cut_out", "layer": "Box", "points": [[90, 90]] }
        ]))
        .await;
        assert!(
            !nothing.ok
                && nothing
                    .text
                    .contains("Apple Vision found no object under points [90,90] at 0 s"),
            "{}",
            nothing.text
        );
        for (ops, said) in [
            (
                json!({ "points": [[120, 0]] }),
                "points must be 1 to 8 points",
            ),
            (json!({ "exclude": [[5, 5]] }), "exclude goes with points"),
            (
                json!({ "drop": [{ "box": [90, 0, 30, 10] }] }),
                "drop must be a list of up to 24 places in % of the clip's own picture",
            ),
            (
                json!({ "keep": [[5, 5]], "output": "outline" }),
                "does not apply to output \"outline\"",
            ),
            (
                json!({ "points": [[40, 50]], "engine": "person" }),
                "points pick among",
            ),
        ] {
            let mut op = json!({ "op": "cut_out", "layer": "Box" });
            op.as_object_mut()
                .expect("op")
                .extend(ops.as_object().expect("fields").clone());
            let refused = edit(json!([op])).await;
            assert!(
                !refused.ok && refused.text.contains(said),
                "{}",
                refused.text
            );
        }
        // Line art traces the cut-out's subject (its alpha is the matte), on twos.
        let lines = edit(json!([{ "op": "trace_image", "layer": "Box", "lines": true }])).await;
        assert!(
            lines.ok
                && lines
                    .text
                    .contains("\"lines\" draws 5 drawings (5 a second, matte cut-out)"),
            "{}",
            lines.text
        );
        // outline: a path of the square's edge every 2 frames, shown only in its own span.
        let refused = edit(json!([
            { "op": "cut_out", "layer": "Box", "output": "outline", "grow": 2 }
        ]))
        .await;
        assert!(
            !refused.ok
                && refused
                    .text
                    .contains("does not apply to output \"outline\""),
            "{}",
            refused.text
        );
        let traced = edit(json!([
            { "op": "cut_out", "layer": "Box", "output": "outline", "step": 2, "width": 4,
              "color": "#00ff88", "at": 0.2, "dur": 0.5 }
        ]))
        .await;
        assert!(
            traced.ok
                && traced.text.contains("\"Box-outline\" traces the outline")
                && traced.text.contains("5 shapes every 2 frames")
                && traced.text.contains("shows 0.2-0.7 s"),
            "{}",
            traced.text
        );
        let found = svc.store().get_project(clips).await.expect("read");
        let document = found.expect("project").document;
        let layers = &document.scenes[0].layers;
        let at = |name: &str| layers.iter().position(|l| l.name == name);
        let outline = &layers[at("Box-outline").expect("the outline")];
        let morph = outline.animations.iter().find_map(|a| match a {
            kino_schema::Animation::Custom(t) => t.keys.as_ref().map(Vec::len),
            _ => None,
        });
        assert_eq!(
            (outline.layer_type.as_str(), outline.stroke_width, morph),
            ("path", 4.0, Some(5))
        );
        assert!(outline.path.starts_with('M') && outline.path.ends_with(" Z"));
        let shows: Vec<&str> = outline.animations.iter().map(|a| a.id()).collect();
        assert!(
            shows.iter().any(|id| id.ends_with(".show"))
                && shows.iter().any(|id| id.ends_with(".hide")),
            "{shows:?}"
        );
        let subject = &layers[at("Box-subject").expect("the clip's cut-out")];
        assert_eq!(
            subject.extra.get("cutoutOf"),
            Some(&json!(layers[at("Box").unwrap()].id))
        );
        assert_eq!(subject.opacity, 0.9);
        assert!(subject.src.ends_with(".webm") && subject.allow_overlap == Some(true));
        // The square fills the middle of the frame: x 100-160 of 320, y 60-120 of 180.
        let share = subject
            .extra
            .get("subjectBox")
            .and_then(Value::as_array)
            .expect("box");
        let share: Vec<f64> = share.iter().filter_map(Value::as_f64).collect();
        assert!(
            (share[0] - 0.3125).abs() < 0.03 && (share[3] - 0.667).abs() < 0.03,
            "{share:?}"
        );
        // Its shape over time: a square covering about 6% of the frame, all of its outline straight.
        let shapes = subject.extra.get("subjectShapes").and_then(Value::as_array);
        let first = shapes.and_then(|rows| rows.first()).expect("shapes");
        assert!(
            (first[1].as_f64().unwrap_or(0.0) - 0.0625).abs() < 0.02
                && first[2].as_f64() > Some(0.8),
            "{shapes:?}"
        );
        // Box, then the text, then its cut-out: the text is behind the subject.
        assert!(
            at("Box") < at("Title") && at("Title") < at("Box-subject"),
            "{layers:?}"
        );
        let card_cut = &layers[at("Card-subject").expect("the picture's cut-out")];
        assert!(card_cut.src.ends_with(".png") && at("Card") < at("Card-subject"));
        assert!(at("Card-matte").is_some());
        // A move that takes a subject makes its own cut-out, shown only in its frames.
        let flash = edit(json!([
            { "op": "add_layer", "layerType": "image", "name": "Still",
              "properties": { "src": srcs[0], "x": 0, "y": 400, "width": 640, "height": 360 } },
            { "op": "move", "name": "backdrop-flash", "layer": "Still", "at": 0.3 },
        ]))
        .await;
        assert!(
            flash.ok
                && flash
                    .text
                    .contains("made the subject Still-subject (cut_out of Still)"),
            "{}",
            flash.text
        );
        let found = svc.store().get_project(clips).await.expect("read");
        let document = found.expect("project").document;
        let own = document.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Still-subject");
        let own = own.expect("the move's cut-out");
        assert_eq!(own.extra.get("cutoutFor"), Some(&json!("backdrop-flash")));
    }

    #[test]
    fn reach_ops_copy_apply_and_use_saved_pieces() {
        let _guard = perf_gate().blocking_read();
        // The body runs deep calls (rendering, shader checks): it gets its own
        // thread with a larger stack than the 2 MiB test default.
        std::thread::Builder::new()
            .name("reach-ops".into())
            .stack_size(32 << 20)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("test runtime")
                    .block_on(Box::pin(reach_ops_copy_body()));
            })
            .expect("start the test thread")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    }

    async fn reach_ops_copy_body() {
        let ws = TempWorkspace::new("reach");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let source = create_sample_project(&svc, "Source").await;
        let target = create_sample_project(&svc, "Target").await;
        let call = |verb: ToolVerb, input: Value| {
            let svc = &svc;
            let caller = caller.clone();
            async move { svc.call(verb, input, caller).await.expect("call") }
        };
        let edit = |project: &str, ops: Value| {
            call(ToolVerb::Edit, json!({ "project": project, "ops": ops }))
        };
        let manage = |project: &str, options: Value| {
            call(
                ToolVerb::Project,
                json!({ "action": "manage", "id": project, "options": options }),
            )
        };
        let layers = |doc: &kino_schema::Document| -> Vec<(String, f64, usize)> {
            doc.scenes[0]
                .layers
                .iter()
                .map(|l| (l.name.clone(), l.x, l.animations.len()))
                .collect()
        };
        let doc_of = |id: String| {
            let svc = &svc;
            async move {
                svc.store()
                    .get_project(&id)
                    .await
                    .expect("read")
                    .expect("project")
                    .document
            }
        };

        let made = edit(&source, json!([
            { "op": "add_layer", "layerType": "text", "name": "Title", "properties": { "text": "Hi", "x": 100, "y": 80 } },
            { "op": "add_animation", "layer": "Title", "preset": "preset-fade", "start": 0.5, "duration": 0.6 },
        ])).await;
        assert!(made.ok, "{}", made.text);

        // copy_layers brings Title across projects; copy_animations puts its fade on another layer.
        let copied = edit(&target, json!([
            { "op": "add_layer", "layerType": "text", "name": "Label", "properties": { "text": "Yo" } },
            { "op": "copy_layers", "fromProject": "Source", "layers": ["Title"] },
            { "op": "copy_animations", "fromProject": "Source", "sourceAnimations": ["Title.in"], "layers": ["Label"] },
        ])).await;
        assert!(copied.ok, "{}", copied.text);
        let names = layers(&doc_of(target.clone()).await);
        assert!(
            names.iter().any(|(n, _, a)| n == "Title" && *a == 1),
            "{names:?}"
        );
        assert!(
            names.iter().any(|(n, _, a)| n == "Label" && *a == 1),
            "{names:?}"
        );

        // A saved easing and a saved text effect apply by name.
        let saved = manage(&target, json!({ "resource": "easings", "action": "save", "name": "Snap", "easing": "back-out" })).await;
        assert!(saved.ok, "{}", saved.text);
        let effect = manage(&source, json!({ "resource": "effects", "action": "save", "name": "Rise", "sourceAnimation": "Title.in" })).await;
        assert!(effect.ok, "{}", effect.text);
        let applied = edit(&target, json!([
            { "op": "apply_easing", "name": "Snap", "animations": ["Label.in"] },
            { "op": "add_layer", "layerType": "text", "name": "Plain", "properties": { "text": "Ok" } },
            { "op": "apply_text_effect", "name": "Rise", "layers": ["Plain"], "time": 1 },
        ])).await;
        assert!(applied.ok, "{}", applied.text);
        let doc = doc_of(target.clone()).await;
        let label = doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Label")
            .expect("label");
        let eased = serde_json::to_value(&label.animations[0]).expect("json");
        assert_eq!(eased["easing"], json!("back-out"), "{eased}");
        let plain = doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Plain")
            .expect("plain");
        assert_eq!(plain.animations.len(), 1);
        assert!((plain.animations[0].start() - 1.0).abs() < 1e-9);

        // A piece saved from the source goes into the target at a time and a place, renamed.
        let piece = manage(
            &source,
            json!({ "resource": "pieces", "action": "save", "name": "Badge", "layers": ["Title"] }),
        )
        .await;
        assert!(piece.ok, "{}", piece.text);
        assert_eq!(piece.data["layers"], json!(1), "{}", piece.data);
        let listed = manage(&target, json!({ "resource": "pieces", "action": "list" })).await;
        assert!(
            listed.text.contains("Badge (layers Title)"),
            "{}",
            listed.text
        );
        let used = edit(
            &target,
            json!([{ "op": "use_piece", "piece": "Badge", "at": 2, "x": 400, "name": "Badge" }]),
        )
        .await;
        assert!(used.ok, "{}", used.text);
        let doc = doc_of(target.clone()).await;
        let badge = doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Badge")
            .expect("badge");
        assert!((badge.x - 400.0).abs() < 1e-6, "x {}", badge.x);
        assert!(
            (badge.animations[0].start() - 2.0).abs() < 1e-6,
            "{:?}",
            badge.animations
        );

        // copy_scene adds the source's scene; an unknown piece is refused by name.
        let scened = edit(
            &target,
            json!([{ "op": "copy_scene", "fromProject": source }]),
        )
        .await;
        assert!(scened.ok, "{}", scened.text);
        assert_eq!(doc_of(target.clone()).await.scenes.len(), 2);
        let missing = edit(&target, json!([{ "op": "use_piece", "piece": "Nope" }])).await;
        assert!(
            !missing.ok && missing.text.contains("Nope"),
            "{}",
            missing.text
        );

        // Export and import round-trip the piece file.
        let out = ws.dir.join("badge.kinopiece");
        let exported = manage(
            &target,
            json!({ "resource": "pieces", "action": "export", "piece": "Badge", "out": out }),
        )
        .await;
        assert!(exported.ok && out.is_file(), "{}", exported.text);
        let deleted = manage(
            &target,
            json!({ "resource": "pieces", "action": "delete", "piece": "Badge" }),
        )
        .await;
        assert!(deleted.ok, "{}", deleted.text);
        let imported = manage(
            &target,
            json!({ "resource": "pieces", "action": "import", "file": out }),
        )
        .await;
        assert!(imported.ok, "{}", imported.text);

        // One copy can be named in the same edit; count makes numbered copies, also named in
        // the same edit; a move carries.
        let geometry = edit(&source, json!([
            { "op": "duplicate_layers", "layers": ["Title"] },
            { "op": "update_layer", "layer": "Title copy", "properties": { "y": 300 } },
            { "op": "duplicate_layers", "layers": ["Title"], "count": 2, "layout": "line", "spacing": { "x": 50, "y": 0 } },
            { "op": "update_layer", "layer": "Title 3", "properties": { "y": 333 } },
            { "op": "multi_transform", "layers": ["Title"], "action": { "kind": "move", "dx": 10, "dy": 0 } },
            { "op": "import_svg", "svg": "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'><rect width='20' height='20' fill='#f00'/></svg>", "name": "Mark", "x": 5 },
        ])).await;
        assert!(geometry.ok, "{}", geometry.text);
        let names = layers(&doc_of(source.clone()).await);
        for wanted in ["Title copy", "Title 2", "Title 3", "Mark"] {
            assert!(
                names.iter().any(|(n, _, _)| n == wanted),
                "{wanted}: {names:?}"
            );
        }
        assert!(
            names
                .iter()
                .any(|(n, x, _)| n == "Title" && (*x - 110.0).abs() < 1e-6),
            "{names:?}"
        );
        let placed = doc_of(source.clone()).await;
        assert!(
            placed.scenes[0]
                .layers
                .iter()
                .any(|l| l.name == "Title 3" && (l.y - 333.0).abs() < 1e-6),
            "{names:?}"
        );
        // at puts copy n at the n-th time, its animations moved by the difference; vary steps a
        // field over the places in time order; vary without at is refused.
        let dotted = edit(&source, json!([
            { "op": "add_layer", "layerType": "rectangle", "name": "Dot", "properties": { "width": 40, "height": 40 } },
            { "op": "add_animation", "layer": "Dot", "preset": "preset-fade", "start": 0.5, "duration": 0.4 },
        ])).await;
        assert!(dotted.ok, "{}", dotted.text);
        let timed = edit(&source, json!([
            { "op": "duplicate_layers", "layers": ["Dot"], "at": [1, "with:Dot+1.5"], "vary": { "opacity": [1, 0.5] } },
        ])).await;
        assert!(
            timed.ok && timed.text.contains("copies at 1 2 s (with:Dot+1.5 at 2)"),
            "{}",
            timed.text
        );
        let dots = doc_of(source.clone()).await;
        for (name, start, opacity) in [("Dot", 0.5, 1.0), ("Dot 2", 1.0, 0.75), ("Dot 3", 2.0, 0.5)]
        {
            let layer = dots.scenes[0]
                .layers
                .iter()
                .find(|l| l.name == name)
                .unwrap_or_else(|| panic!("{name}: {:?}", layers(&dots)));
            assert!(
                (layer.animations[0].start() - start).abs() < 1e-9
                    && (layer.opacity - opacity).abs() < 1e-9,
                "{name}: {:?} opacity {}",
                layer.animations,
                layer.opacity
            );
        }
        let refused = edit(
            &source,
            json!([{ "op": "duplicate_layers", "layers": ["Title"], "vary": { "x": [0, 1] } }]),
        )
        .await;
        assert!(
            !refused.ok && refused.text.contains("vary works with at"),
            "{}",
            refused.text
        );

        // A clip splits in two and the piece is named "<name> 2".
        let mut clip_doc = create_document();
        let mut clip = kino_schema::create_layer(kino_schema::LayerType::Video);
        clip.name = "Clip".into();
        clip.src = "/api/media/aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa.mp4".into();
        clip.media_duration = 4.0;
        clip.media_source_duration = 10.0;
        clip_doc.scenes[0].layers.push(clip);
        let clips = svc
            .store()
            .create_project(clip_doc, None)
            .await
            .expect("clip project")
            .document
            .id;
        let cut = edit(
            &clips,
            json!([
                { "op": "split_layer", "layer": "Clip", "at": 1.5 },
                { "op": "update_layer", "layer": "Clip 2", "properties": { "opacity": 0.5 } },
            ]),
        )
        .await;
        assert!(cut.ok, "{}", cut.text);

        // A picture traces into flat-color paths named "<name> 1", largest first.
        let mut art = image::RgbaImage::from_pixel(40, 30, image::Rgba([255, 255, 255, 255]));
        for (x, y, pixel) in art.enumerate_pixels_mut() {
            if (8..28).contains(&x) && (6..22).contains(&y) {
                *pixel = image::Rgba([220, 30, 30, 255]);
            }
        }
        std::fs::create_dir_all(svc.media().media_path("")).expect("media folder");
        art.save(svc.media().media_path("art-1.png")).expect("art");
        let mut pic = kino_schema::create_layer(kino_schema::LayerType::Image);
        pic.name = "Pic".into();
        pic.src = "/api/media/art-1.png".into();
        (pic.x, pic.y, pic.width, pic.height) = (100.0, 50.0, 400.0, 300.0);
        let mut pic_doc = create_document();
        pic_doc.scenes[0].layers.push(pic);
        let pics = svc
            .store()
            .create_project(pic_doc, None)
            .await
            .expect("picture project")
            .document
            .id;
        let traced = edit(
            &pics,
            json!([
                { "op": "trace_image", "layer": "Pic", "colors": 2, "name": "Mark" },
                { "op": "update_layer", "layer": "Mark", "properties": { "rotation": 0 } },
            ]),
        )
        .await;
        assert!(traced.ok, "{}", traced.text);
        let faded = edit(
            &pics,
            json!([{ "op": "update_layer", "layer": "Mark 1", "properties": { "opacity": 0.5 } }]),
        )
        .await;
        assert!(faded.ok, "{}", faded.text);
        let traced_doc = doc_of(pics.clone()).await;
        let group = traced_doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Mark")
            .expect("group");
        // The red square is 8 to 28 of 40 picture pixels across the 400 px layer at x 100.
        assert!(group.x > 150.0 && group.x < 200.0, "group at {}", group.x);
        let red = traced_doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Mark 1")
            .expect("path");
        assert_eq!(red.parent_id.as_deref(), Some(group.id.as_str()));
        assert!((red.opacity - 0.5).abs() < 1e-9);

        // Brand kits, saved source material, and a picture cut into pieces of real pixels.
        let kit = edit(
            &pics,
            json!([
                { "op": "set_brand", "name": "Acme", "colors": { "accent": "#f80" }, "fonts": ["Inter"] },
                { "op": "source", "name": "README", "text": "Acme makes rockets." },
                { "op": "split_image", "layer": "Pic", "boxes": [
                    { "name": "top", "rect": [0, 0, 100, 50] },
                    { "name": "bottom", "rect": [0, 50, 100, 50] },
                ] },
                { "op": "update_layer", "layer": "Pic-top", "properties": { "opacity": 0.5 } },
            ]),
        )
        .await;
        assert!(kit.ok, "{}", kit.text);
        let kit_doc = doc_of(pics.clone()).await;
        let brand = &kit_doc.brands.as_ref().expect("brands")[0];
        assert_eq!(
            brand.colors.as_ref().and_then(|c| c.accent.as_deref()),
            Some("#ff8800")
        );
        assert_eq!(kit_doc.sources.as_ref().map(Vec::len), Some(1));
        let names: Vec<&str> = kit_doc.scenes[0]
            .layers
            .iter()
            .map(|l| l.name.as_str())
            .collect();
        assert!(
            !names.contains(&"Pic") && names.contains(&"Pic-bottom-px"),
            "{names:?}"
        );
        let top = kit_doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Pic-top")
            .expect("top");
        assert!(
            top.clip_content
                && (top.opacity - 0.5).abs() < 1e-9
                && (top.height - 150.0).abs() < 0.01
        );
        // frame makes a camera group around a layer and moves it so a region fills the frame.
        let framed = edit(
            &pics,
            json!([
                { "op": "frame", "layer": "Pic-bottom", "rect": [0, 0, 50, 50], "at": 1 },
                { "op": "update_layer", "layer": "Pic-bottom camera", "properties": { "opacity": 0.9 } },
            ]),
        )
        .await;
        assert!(framed.ok, "{}", framed.text);
        let framed_doc = doc_of(pics.clone()).await;
        let camera = framed_doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Pic-bottom camera")
            .expect("camera");
        let moved = serde_json::to_value(&camera.animations[0]).expect("animation");
        assert_eq!(moved["name"], "Camera move");
        assert!(
            moved["to"]["scaleX"].as_f64().unwrap_or(0.0) > 1.0,
            "{moved}"
        );
        // mark_subject keeps the agent's subject box on a video layer; box:null removes it.
        let marked = edit(
            &pics,
            json!([
                { "op": "add_layer", "layerType": "video", "name": "Clip", "properties": { "src": "clip.mp4", "width": 640, "height": 360 } },
                { "op": "mark_subject", "layer": "Clip", "t": 1, "box": [40, 10, 25, 80], "part": "face" },
            ]),
        )
        .await;
        assert!(marked.ok, "{}", marked.text);
        let clip_doc = doc_of(pics.clone()).await;
        let clip = clip_doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Clip")
            .expect("clip");
        assert_eq!(clip.extra["subjectBoxes"]["boxes"][0]["part"], "face");
        let wrong = edit(
            &pics,
            json!([{ "op": "mark_subject", "layer": "Clip", "t": 1, "box": [0.4, 0.1, 0.2, 0.8] }]),
        )
        .await;
        assert!(
            !wrong.ok && wrong.text.contains("not 0-1"),
            "{}",
            wrong.text
        );
        let unmarked = edit(
            &pics,
            json!([{ "op": "mark_subject", "layer": "Clip", "t": 1, "box": null }]),
        )
        .await;
        assert!(unmarked.ok, "{}", unmarked.text);
        let clip_doc = doc_of(pics.clone()).await;
        let clip = clip_doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Clip")
            .expect("clip");
        assert!(!clip.extra.contains_key("subjectBoxes"));
        let gone = edit(
            &pics,
            json!([{ "op": "remove_brand", "name": "Acme" }, { "op": "source", "name": "readme", "text": null }]),
        )
        .await;
        assert!(gone.ok, "{}", gone.text);
        let missing = edit(&pics, json!([{ "op": "remove_brand", "name": "Acme" }])).await;
        assert!(
            !missing.ok && missing.text.contains("No brand kit"),
            "{}",
            missing.text
        );
        // board saves the storyboard; compose {from:"board"} builds one layer per shot.
        let record: kino_store::MediaRecord = serde_json::from_value(json!({
            "id": "a1-0001.png", "src": "/api/media/a1-0001.png", "name": "art.png",
            "mime": "image/png", "width": 40, "height": 30,
        }))
        .expect("record");
        svc.media()
            .write_record("a1-0001.png", &record)
            .await
            .expect("media record");
        let length = doc_of(pics.clone()).await.scenes[0].duration;
        let none = |cue: f64, dur: f64| {
            json!({ "cue": cue, "dur": dur, "pacing": "free", "media": "none", "in": "none",
                "crop": "none", "subject": "none", "follow": "none", "sound": "none" })
        };
        let mut picture = none(0.0, 1.0);
        picture["media"] = json!("art.png");
        picture["crop"] = json!("whole");
        picture["follow"] = json!("steady");
        picture["text"] = json!("none");
        picture["why"] = json!("open on the art");
        let mut card = none(1.0, length - 1.0);
        card["text"] = json!({ "text": "Hello" });
        card["why"] = json!("say hello");
        let boarded = edit(
            &pics,
            json!([{ "op": "board", "music": "none", "shots": [picture, card] }]),
        )
        .await;
        assert!(boarded.ok, "{}", boarded.text);
        let board = doc_of(pics.clone()).await.board.expect("board");
        assert_eq!((board.rev, board.shots.len()), (1, 2));
        let built = edit(&pics, json!([{ "op": "compose", "from": "board" }])).await;
        assert!(built.ok, "{}", built.text);
        let built_doc = doc_of(pics.clone()).await;
        let kind_of = |name: &str| {
            built_doc.scenes[0]
                .layers
                .iter()
                .find(|l| l.name == name)
                .map(|l| l.layer_type)
        };
        assert_eq!(
            (kind_of("board-S1"), kind_of("board-S2")),
            (
                Some(kino_schema::LayerType::Image),
                Some(kino_schema::LayerType::Text)
            )
        );

        // outlineGlow on add_layer becomes plain fill, strokes and shadows at the text's 48 px.
        let glowed = edit(
            &pics,
            json!([{ "op": "add_layer", "layerType": "text", "name": "Glow", "properties": { "text": "Hi", "outlineGlow": true } }]),
        )
        .await;
        assert!(glowed.ok, "{}", glowed.text);
        let glow_doc = doc_of(pics.clone()).await;
        let glow = glow_doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Glow")
            .expect("glow");
        assert_eq!(
            (
                glow.strokes.as_ref().map(Vec::len),
                glow.shadows.as_ref().map(Vec::len)
            ),
            (Some(1), Some(2))
        );
        // generate:"splatter" turns a new layer into a path drawn as a splat; a text layer refuses it.
        let splat = edit(
            &pics,
            json!([{ "op": "add_layer", "name": "Splat", "properties": { "generate": "splatter", "splatter": "splash" } }]),
        )
        .await;
        assert!(
            splat.ok && splat.text.contains("path (splatter)"),
            "{}",
            splat.text
        );
        let splat_doc = doc_of(pics.clone()).await;
        let splat_layer = splat_doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Splat")
            .expect("splat");
        assert_eq!(
            (splat_layer.layer_type.as_str(), splat_layer.width),
            ("path", 360.0)
        );
        let wrong = edit(
            &pics,
            json!([{ "op": "update_layer", "layer": "Glow", "properties": { "splatter": true } }]),
        )
        .await;
        assert!(
            !wrong.ok && wrong.text.contains("splatter draws a path layer"),
            "{}",
            wrong.text
        );

        // A cue marks a moment; shift inserts a second there; a cue can follow a layer by name.
        let timeline = create_sample_project(&svc, "Timeline").await;
        let timed = edit(&timeline, json!([
            { "op": "add_layer", "layerType": "text", "name": "Head", "properties": { "text": "Go" } },
            { "op": "add_animation", "layer": "Head", "preset": "preset-fade", "start": 2, "duration": 0.5 },
            { "op": "set_cue", "name": "drop", "at": 1 },
            { "op": "shift", "at": "cue:drop", "by": 1 },
            { "op": "set_cue", "name": "end", "at": "after:Head" },
        ])).await;
        assert!(timed.ok, "{}", timed.text);
        let doc = doc_of(timeline.clone()).await;
        let head = &doc.scenes[0].layers[0];
        assert_eq!(
            (doc.scenes[0].duration, head.animations[0].start()),
            (6.0, 3.0)
        );
        let cues = doc.cues.clone().unwrap_or_default();
        assert!(
            cues.iter()
                .any(|c| c.name == "end" && (c.time - 3.5).abs() < 1e-9),
            "{cues:?}"
        );
        // A template keeps its first and last 15% and stretches the middle; use_template copies
        // it into a new scene with a field set, retimed, and a later op can name that scene.
        let scene = doc.scenes[0].id.clone();
        let templated = edit(&timeline, json!([
            { "op": "make_template", "scene": scene },
            { "op": "retime", "scene": scene, "duration": 8 },
            { "op": "use_template", "template": scene, "id": "copy", "values": { "head": "Hi" }, "duration": 4 },
            { "op": "retime", "scene": "copy", "duration": 5 },
            { "op": "remove_cue", "name": "drop" },
        ])).await;
        assert!(templated.ok, "{}", templated.text);
        let doc = doc_of(timeline.clone()).await;
        assert_eq!(doc.scenes[0].duration, 8.0);
        assert!((doc.scenes[0].layers[0].animations[0].start() - 4.0).abs() < 1e-9);
        assert_eq!(
            (doc.scenes[1].id.as_str(), doc.scenes[1].duration),
            ("copy", 5.0)
        );
        assert_eq!(doc.scenes[1].layers[0].text, "Hi");
        assert!(
            !doc.cues
                .unwrap_or_default()
                .iter()
                .any(|c| c.name == "drop")
        );
        Box::pin(retime_snaps_cuts_to_the_song(&svc, &caller)).await;

        // Footage fixes: lift_dark lifts a dark clip with a curve read from its rendered frames,
        // deblock_upscaled measures a blown-up clip's block grid, match_references needs 2
        // measured references.
        let unmatched = edit(&pics, json!([{ "op": "match_references" }])).await;
        assert!(
            unmatched
                .text
                .contains("needs 2 saved references with a measured brightness (0 now)"),
            "{}",
            unmatched.text
        );
        let dark = ws.dir.join("dark.mp4");
        let made_clip = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=0x202020:s=160x90:d=10",
            ])
            .args(["-pix_fmt", "yuv420p"])
            .arg(&dark)
            .status()
            .is_ok_and(|s| s.success());
        if made_clip {
            let clips = svc
                .store()
                .create_project(create_document(), None)
                .await
                .expect("clip project")
                .document
                .id;
            let imported = call(
                ToolVerb::Project,
                json!({ "action": "import", "file": dark, "project": clips }),
            )
            .await;
            let src = imported.data["media"]["src"].as_str().expect("src");
            let added = edit(
                &clips,
                json!([{ "op": "add_layer", "layerType": "video", "name": "Clip",
                "properties": { "src": src, "x": 0, "y": 0, "width": 1920, "height": 1080 } }]),
            )
            .await;
            assert!(added.ok, "{}", added.text);
            let lifted = edit(
                &clips,
                json!([{ "op": "lift_dark", "layer": "Clip", "target": 80 }]),
            )
            .await;
            if lifted.text.contains("could not start") {
                eprintln!("skipping the footage fixes: no renderer here");
            } else {
                assert!(
                    lifted.ok && lifted.text.contains(" to 80 measured on the edit's render"),
                    "{}",
                    lifted.text
                );
                let clip_doc = doc_of(clips.clone()).await;
                let clip = &clip_doc.scenes[0].layers[0];
                let lift = serde_json::to_value(&clip.animations).expect("json");
                assert_eq!(lift[0]["id"], format!("{}.lift", clip.id), "{lift}");
                assert_eq!(lift[0]["effect"], "curves", "{lift}");
                let upscaled = edit(
                    &clips,
                    json!([{ "op": "deblock_upscaled", "layer": "Clip" }]),
                )
                .await;
                assert!(
                    upscaled.ok && upscaled.text.contains("Clip drawn 12x"),
                    "{}",
                    upscaled.text
                );
                // A board shot with lift: compose {from:"board"} runs lift_dark on its layer.
                let length = clip_doc.scenes[0].duration;
                let name = imported.data["media"]["name"].as_str().expect("name");
                let shot = json!({ "cue": 0, "dur": length, "pacing": "free", "media": name,
                    "in": 0, "crop": "whole", "subject": "none", "follow": "steady",
                    "sound": "none", "text": "none", "why": "the dark clip", "lift": 80 });
                let boarded = edit(
                    &clips,
                    json!([{ "op": "board", "music": "none", "shots": [shot] }]),
                )
                .await;
                assert!(boarded.ok, "{}", boarded.text);
                let built = edit(&clips, json!([{ "op": "compose", "from": "board" }])).await;
                assert!(
                    built.ok && built.text.contains(" to 80 measured on the edit's render"),
                    "{}",
                    built.text
                );
            }
            // match_color grades the grey clip toward a warm one with sound; isolate_voice then
            // splits the warm clip's sound (RNNoise, no audio played) and keeps both parts.
            let warm = ws.dir.join("warm.mp4");
            let made_warm = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-f", "lavfi", "-i"])
                .arg("color=c=0xa05020:s=160x90:d=1")
                .args(["-f", "lavfi", "-i"])
                .arg("sine=frequency=300:duration=1:sample_rate=48000")
                .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
                .arg(&warm)
                .status()
                .is_ok_and(|s| s.success());
            // Boxed so this block's state lives on the heap, not the test thread's small stack.
            Box::pin(async {
            if made_warm {
                let imported = call(
                    ToolVerb::Project,
                    json!({ "action": "import", "file": warm, "project": clips }),
                )
                .await;
                let warm_src = imported.data["media"]["src"].as_str().expect("src");
                let added = edit(
                    &clips,
                    json!([{ "op": "add_layer", "layerType": "video", "name": "Warm",
                    "properties": { "src": warm_src, "x": 0, "y": 0, "width": 1920, "height": 1080 } }]),
                )
                .await;
                assert!(added.ok, "{}", added.text);
                // The grey clip: "Clip", or the board's shot once compose {from:"board"} replaced it.
                let grey = if doc_of(clips.clone()).await.scenes[0]
                    .layers
                    .iter()
                    .any(|l| l.name == "Clip")
                {
                    "Clip"
                } else {
                    "board-S1"
                };
                let matched = edit(
                    &clips,
                    json!([{ "op": "match_color", "layer": grey, "to": "Warm" }]),
                )
                .await;
                assert!(
                    matched.ok
                        && matched
                            .text
                            .contains(&format!("{grey} matched to Warm: color distance")),
                    "{}",
                    matched.text
                );
                let clip_doc = doc_of(clips.clone()).await;
                let graded =
                    serde_json::to_value(&clip_doc.scenes[0].layers[0].animations).expect("json");
                let wheels = graded
                    .as_array()
                    .and_then(|list| list.iter().find(|a| a["name"] == "Color match"))
                    .expect("Color match effect");
                assert_eq!(wheels["effect"], "color-wheels", "{graded}");
                let split = edit(
                    &clips,
                    json!([{ "op": "isolate_voice", "layer": "Warm", "engine": "rnnoise", "keep": "both" }]),
                )
                .await;
                assert!(
                    split.ok
                        && split.text.contains("\"engine\":\"rnnoise\"")
                        && split.text.contains("\"measured\":\"file 0-"),
                    "{}",
                    split.text
                );
                let split_doc = doc_of(clips.clone()).await;
                let layers = &split_doc.scenes[0].layers;
                let warm_layer = layers.iter().find(|l| l.name == "Warm").expect("Warm");
                assert_ne!(warm_layer.src, warm_src);
                let background = layers
                    .iter()
                    .find(|l| l.name == "Warm-background")
                    .expect("background layer");
                assert_eq!(background.layer_type, kino_schema::LayerType::Audio);
                // The same file again: the kept stems and the library file made from them are
                // used, so the second layer plays the first one's voice file.
                let again = edit(
                    &clips,
                    json!([{ "op": "add_layer", "layerType": "video", "name": "Warm2",
                    "properties": { "src": warm_src, "x": 0, "y": 0, "width": 1920, "height": 1080 } },
                    { "op": "isolate_voice", "layer": "Warm2", "engine": "rnnoise" }]),
                )
                .await;
                assert!(again.ok && again.text.contains("\"cached\":true"), "{}", again.text);
                let again_doc = doc_of(clips.clone()).await;
                let warm2 = again_doc.scenes[0].layers.iter().find(|l| l.name == "Warm2");
                assert_eq!(warm2.map(|l| l.src.as_str()), Some(warm_layer.src.as_str()));
            }
            })
            .await;
        }

        // Templates, a project as a JSON document, and a scene as a Bulk Create CSV.
        let listed = manage(&target, json!({ "resource": "templates" })).await;
        assert!(listed.text.contains("lower-third"), "{}", listed.text);
        let made = manage(
            &target,
            json!({ "resource": "templates", "action": "create", "id": "lower-third" }),
        )
        .await;
        assert!(made.ok, "{}", made.text);
        let made_doc = doc_of(made.data["project"].as_str().expect("id").to_string()).await;
        assert!(!made_doc.scenes[0].layers.is_empty());
        let exported = manage(
            &source,
            json!({ "resource": "document", "action": "export" }),
        )
        .await;
        assert!(
            exported.ok
                && std::path::Path::new(exported.data["path"].as_str().unwrap_or("")).is_file(),
            "{}",
            exported.text
        );
        let copy = manage(&source, json!({ "resource": "document", "action": "import", "document": exported.data["document"] })).await;
        assert!(copy.ok, "{}", copy.text);
        let sheet = manage(&source, json!({ "resource": "csv", "action": "template" })).await;
        assert!(sheet.ok && sheet.text.starts_with("id,"), "{}", sheet.text);
        let review = manage(
            &source,
            json!({ "resource": "csv", "action": "review", "csv": "id,Title\nbig,Hello" }),
        )
        .await;
        assert!(
            review.ok && review.text.contains("Preview: Created"),
            "{}",
            review.text
        );
        let peaks = svc
            .call(
                ToolVerb::Project,
                json!({ "action": "manage", "id": source, "options": { "resource": "media", "action": "peaks", "id": "nope.wav" } }),
                caller.clone(),
            )
            .await;
        assert!(format!("{peaks:?}").contains("No media"), "{peaks:?}");
        assert_eq!(layers(&doc_of(clips).await).len(), 2);
    }

    /// retime snap:"song" moves a picture cut onto the song's strong onset, read from the song
    /// file's saved .beats through the piece that plays it; with no saved grid it says so.
    /// borrow_rhythm from a reference kino never saw is refused in plain words. (Its own future:
    /// the caller's is near the stack's size.)
    async fn retime_snaps_cuts_to_the_song(svc: &AgentService, caller: &CallerContext) {
        let edit = |project: &str, ops: Value| {
            let input = json!({ "project": project, "ops": ops });
            async move {
                svc.call(ToolVerb::Edit, input, caller.clone())
                    .await
                    .expect("call")
            }
        };
        let mut song_doc = create_document();
        for (name, start) in [("A", 0.0), ("B", 1.0)] {
            let mut shot = kino_schema::create_layer(kino_schema::LayerType::Video);
            shot.name = name.into();
            shot.src = "/api/media/bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb.mp4".into();
            (shot.media_start, shot.media_duration) = (start, if start > 0.0 { 2.0 } else { 1.0 });
            (shot.media_offset, shot.media_source_duration) = (2.0, 10.0);
            song_doc.scenes[0].layers.push(shot);
        }
        let song_id = "cccccccc-cccc-cccc-cccc-cccccccccccc.mp3";
        let mut song = kino_schema::create_layer(kino_schema::LayerType::Audio);
        song.name = "Song".into();
        song.src = format!("/api/media/{song_id}");
        (song.media_duration, song.media_offset) = (3.0, 2.0);
        song_doc.scenes[0].layers.push(song);
        let snapped = svc
            .store()
            .create_project(song_doc, None)
            .await
            .expect("song project")
            .document
            .id;
        let snap_op =
            json!([{ "op": "retime", "snap": "song", "from": 0, "to": 3, "reach": 0.25 }]);
        let none = edit(&snapped, snap_op.clone()).await;
        assert!(
            none.ok
                && none
                    .text
                    .contains("snap to song: no change (no song with saved beats in"),
            "{}",
            none.text
        );
        let song_file = svc.media().media_path(song_id);
        std::fs::create_dir_all(song_file.parent().expect("media root")).expect("media root");
        std::fs::write(
            format!("{}.beats", song_file.display()),
            r#"{"bpm":120,"confidence":0.9,"duration":30,"beats":[2.5,3,3.5],"onsets":[{"time":3.1,"weight":0.9}]}"#,
        )
        .expect("beats");
        let snap = edit(&snapped, snap_op).await;
        assert!(
            snap.ok && snap.text.contains("snap to song: 1 cut moved, reach 0.25 s (given), each layer keeps its file time: 1→1.1 (onset 0.9)"),
            "{}",
            snap.text
        );
        let moved = svc
            .store()
            .get_project(&snapped)
            .await
            .expect("read")
            .expect("project")
            .document;
        let b = &moved.scenes[0].layers[1];
        assert_eq!(
            (b.media_start, b.media_duration, b.media_offset),
            (1.1, 1.9, 2.1)
        );
        let refused = edit(
            &snapped,
            json!([{ "op": "borrow_rhythm", "ref": "yt:dQw4w9WgXcQ" }]),
        )
        .await;
        assert!(
            !refused.ok
                && refused
                    .text
                    .contains("yt:dQw4w9WgXcQ is not in kino's references: search for it first"),
            "{}",
            refused.text
        );
    }

    #[tokio::test]
    async fn create_files_a_video_in_a_folder_by_name_and_makes_a_new_one() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("create-folder");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let ads = svc.store().create_folder("Ads").await.expect("folder");
        let create = |id: &'static str, folder: &'static str| {
            let svc = &svc;
            let caller = caller.clone();
            async move {
                svc.call(
                    ToolVerb::Project,
                    json!({ "action": "create", "id": id, "folder": folder }),
                    caller,
                )
                .await
            }
        };
        // A known name (case ignored) files it there; the receipt names the folder.
        let into_ads = create("ads-two", "ads").await.expect("create in Ads");
        assert_eq!(into_ads.data["folderId"], json!(ads.id));
        assert!(
            into_ads.text.contains("in folder 'Ads'"),
            "{}",
            into_ads.text
        );
        // A new name makes the folder.
        let fresh = create("loop-one", "Setup loops").await.expect("new folder");
        let folders = svc.store().list_folders().await.expect("folders");
        let made = folders
            .iter()
            .find(|f| f.name == "Setup loops")
            .expect("made");
        assert_eq!(fresh.data["folderId"], json!(made.id));
        assert!(create("no-folder", "  ").await.is_err());
    }

    #[tokio::test]
    async fn manage_keeps_folders_comments_trash_and_credits() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("manage");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Managed").await;
        let manage = |options: Value| {
            let svc = &svc;
            let caller = caller.clone();
            let pid = pid.clone();
            async move {
                svc.call(
                    ToolVerb::Project,
                    json!({ "action": "manage", "id": pid, "options": options }),
                    caller,
                )
                .await
                .expect("manage")
            }
        };
        let folder =
            manage(json!({ "resource": "folders", "action": "create", "name": "Ads" })).await;
        let folder_id = folder.data["id"].as_str().expect("folder id").to_string();
        let moved =
            manage(json!({ "resource": "folders", "action": "move", "folderId": folder_id })).await;
        assert_eq!(moved.data["folderId"], json!(folder_id));
        let listed =
            manage(json!({ "resource": "projects", "action": "list", "folderId": folder_id }))
                .await;
        assert_eq!(listed.data["total"], json!(1), "{}", listed.text);

        // A comment pinned to a layer by name brings that layer's scene.
        let edit = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "text", "name": "Title",
                    "properties": { "text": "Hi" } }] }),
                caller.clone(),
            )
            .await
            .expect("edit");
        assert!(edit.ok, "{}", edit.text);
        let added = manage(json!({ "resource": "comments", "action": "add", "text": "Bigger", "layer": "Title", "time": 0.5 })).await;
        assert!(added.ok, "{}", added.text);
        assert!(
            added.data["layerId"].is_string() && added.data["sceneId"].is_string(),
            "{}",
            added.data
        );
        let comments = manage(json!({ "resource": "comments", "action": "list" })).await;
        assert!(comments.text.contains("Bigger"), "{}", comments.text);

        // A text layer's animation saves as an effect, without its id, start or place.
        let animated = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [{ "op": "add_animation", "layer": "Title",
                    "preset": "preset-fade", "start": 0.2, "duration": 0.6 }] }),
                caller.clone(),
            )
            .await
            .expect("animate");
        assert!(animated.ok, "{}", animated.text);
        let anim = animated.data["codes"]
            .as_object()
            .and_then(|codes| {
                codes
                    .values()
                    .find_map(|c| c.as_str().filter(|c| c.starts_with('A')))
            })
            .map(str::to_string)
            .unwrap_or_else(|| "Title.in".to_string());
        let saved = manage(json!({ "resource": "effects", "action": "save", "name": "Soft in", "sourceAnimation": anim })).await;
        assert!(saved.ok, "{}", saved.text);
        assert_eq!(
            saved.data["animation"]["kind"],
            json!("in"),
            "{}",
            saved.data
        );
        assert!(
            saved.data["animation"].get("start").is_none(),
            "{}",
            saved.data
        );
        assert!(saved.data["rest"]["x"].is_number(), "{}", saved.data);

        // An export queue saves each scene's file in its folder, zips them and closes.
        let out = ws.dir.join("exports");
        let started = manage(json!({ "resource": "exports", "quality": "draft",
            "options": { "format": "png" }, "out": out }))
        .await;
        assert!(started.ok, "{}", started.text);
        assert!(
            started.text.contains("started draft png for 1 scene"),
            "{}",
            started.text
        );
        let batch = started.data["batch"].as_str().expect("batch").to_string();
        let done = manage(json!({ "resource": "exports", "action": "wait", "batch": batch })).await;
        assert_eq!(done.data["status"], json!("completed"), "{}", done.text);
        let file = done.data["jobs"][0]["path"].as_str().expect("path");
        assert!(
            file.ends_with(".png") && std::path::Path::new(file).exists(),
            "{file}"
        );
        let zipped =
            manage(json!({ "resource": "exports", "action": "zip", "batch": batch })).await;
        assert!(
            std::path::Path::new(zipped.data["zip"].as_str().expect("zip")).exists(),
            "{}",
            zipped.text
        );
        manage(json!({ "resource": "exports", "action": "close", "batch": batch })).await;
        let gone = svc
            .call(
                ToolVerb::Project,
                json!({ "action": "manage", "id": pid, "options": { "resource": "exports", "action": "status", "batch": batch } }),
                caller.clone(),
            )
            .await;
        assert!(
            format!("{gone:?}").contains("No open export queue with that batch ID"),
            "{gone:?}"
        );

        // A file's credit set by hand is listed by the project that plays it.
        let record: kino_store::MediaRecord =
            serde_json::from_value(json!({ "id": "abc-1.png", "src": "/api/media/abc-1.png",
            "name": "pier.png", "mime": "image/png", "projectId": pid }))
            .expect("record");
        svc.media()
            .write_record("abc-1.png", &record)
            .await
            .expect("write record");
        let placed = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "image", "name": "Pier",
                    "properties": { "src": "/api/media/abc-1.png", "width": 100, "height": 100 } }] }),
                caller.clone(),
            )
            .await
            .expect("place");
        assert!(placed.ok, "{}", placed.text);
        let credited = manage(json!({ "resource": "media", "action": "credit", "id": "pier.png",
            "credit": { "title": "Pier", "author": "A. Person", "license": "CC BY 4.0", "url": "https://example.org/pier" } })).await;
        assert!(
            credited.text.contains(
                "credit kept: \"Pier\" by A. Person, CC BY 4.0 (https://example.org/pier)"
            ),
            "{}",
            credited.text
        );
        let credits = manage(json!({ "resource": "media", "action": "credits" })).await;
        assert!(
            credits.text.contains("clip \"Pier\" by A. Person"),
            "{}",
            credits.text
        );

        // Two files with one name: the printed call names their ids and marks them as own work.
        for id in ["abc-2.png", "abc-3.png"] {
            let src = format!("/api/media/{id}");
            let record: kino_store::MediaRecord = serde_json::from_value(
                json!({ "id": id, "src": src, "name": "eat.png", "mime": "image/png", "projectId": pid }),
            )
            .expect("record");
            svc.media().write_record(id, &record).await.expect("write");
            let placed = edit_call(
                &svc,
                json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "image", "name": id,
                    "properties": { "src": src, "width": 100, "height": 100 } }] }),
            )
            .await;
            assert!(placed.ok, "{}", placed.text);
        }
        let credits = manage(json!({ "resource": "media", "action": "credits" })).await;
        let (_, call) = credits
            .text
            .split_once("Made by you or the person: project ")
            .expect("the call");
        let (call, _) = call
            .split_once(". Somebody else's")
            .expect("the call's end");
        let call: Value = serde_json::from_str(call).expect("a call that parses");
        assert_eq!(call["options"]["id"], json!(["abc-3.png", "abc-2.png"]));
        let marked = manage(call["options"].clone()).await;
        assert_eq!(marked.text, "Own work, no credit needed: eat.png, eat.png.");
        let credits = manage(json!({ "resource": "media", "action": "credits" })).await;
        assert!(
            !credits.text.contains("License unknown"),
            "{}",
            credits.text
        );

        // An agent's archive and delete forever wait for the person; allowing runs the call.
        let agent = CallerContext::for_channel("mcp");
        let approve = |id: String| {
            let svc = &svc;
            let person = CallerContext::for_channel("desktop");
            let pid = pid.clone();
            async move {
                svc.call(
                    ToolVerb::Notes,
                    json!({ "action": "approve", "project": pid, "id": id }),
                    person,
                )
                .await
                .expect("approve")
            }
        };
        // A picture only this project uses goes when it is deleted forever.
        let png = ws.dir.join("only-here.svg");
        std::fs::write(
            &png,
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>"#,
        )
        .expect("svg");
        let only_here =
            crate::media_import::import_for_project(&svc, &png, None, Some(pid.clone()))
                .await
                .expect("import");
        let src = only_here.record.src.clone().expect("src");
        let added = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "image", "name": "Pic", "properties": { "src": src } }] }),
                caller.clone(),
            )
            .await
            .expect("add picture");
        assert!(added.ok, "{}", added.text);
        // Removing a scene waits for the person; allowed, the edit runs as sent.
        let added = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [{ "op": "add_scene", "name": "Outro" }] }),
                caller.clone(),
            )
            .await
            .expect("add scene");
        assert!(added.ok, "{}", added.text);
        let doomed = json!({ "project": pid, "ops": [{ "op": "delete_scene", "scene": "Outro" }] });
        let asked = svc
            .call(ToolVerb::Edit, doomed, agent.clone())
            .await
            .expect("delete scene");
        assert_eq!(
            asked.data["status"],
            json!("awaiting_approval"),
            "{}",
            asked.text
        );
        assert!(
            asked.data["summary"]
                .as_str()
                .expect("summary")
                .contains("'Outro'")
        );
        approve(asked.data["id"].as_str().expect("id").to_string()).await;
        let after = svc
            .store()
            .get_project(&pid)
            .await
            .expect("read")
            .expect("project");
        assert!(
            !after
                .document
                .scenes
                .iter()
                .any(|scene| scene.name == "Outro")
        );
        // A render over a file that is there, and an import over the size limit, wait too.
        let taken = ws.dir.join("taken.png");
        std::fs::write(&taken, b"old").expect("taken");
        let asked = svc
            .call(
                ToolVerb::Render,
                json!({ "project": pid, "format": "png", "out": taken }),
                agent.clone(),
            )
            .await
            .expect("overwrite");
        assert_eq!(
            asked.data["status"],
            json!("awaiting_approval"),
            "{}",
            asked.text
        );
        // It says first that nothing was rendered, offers a free name, and fails in a shell.
        assert!(
            asked
                .text
                .starts_with("Nothing was rendered; the file there is the old one."),
            "{}",
            asked.text
        );
        assert!(asked.text.contains("taken-2.png"), "{}", asked.text);
        assert_eq!(asked.exit_code, 1);
        assert_eq!(std::fs::read(&taken).expect("taken"), b"old");
        let mut settings = svc.dashboard_state().settings();
        settings.limits.import_megabytes = 1;
        svc.dashboard_state()
            .replace_settings(settings)
            .await
            .expect("limits");
        let big = ws.dir.join("big.svg");
        let padding = " ".repeat(2 * 1024 * 1024);
        std::fs::write(
            &big,
            format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\">{padding}</svg>"
            ),
        )
        .expect("big");
        let asked = svc
            .call(
                ToolVerb::Project,
                json!({ "action": "import", "id": pid, "path": big }),
                agent.clone(),
            )
            .await
            .expect("import");
        assert!(
            asked.data["summary"]
                .as_str()
                .expect("summary")
                .contains("2 MB, over 1 MB"),
            "{}",
            asked.text
        );
        // With nobody there, a file of this Mac goes on while the drive has room, and says so.
        let answer = json!({ "project": pid, "action": "answer", "id": asked.data["id"],
            "words": "nobody can answer during this run", "read_as": "no_person" });
        let gone = svc
            .call(ToolVerb::Notes, answer, agent.clone())
            .await
            .expect("answer");
        assert!(gone.ok, "{}", gone.text);
        let again = json!({ "action": "import", "id": pid, "path": big });
        let second = svc
            .call(ToolVerb::Project, again, agent.clone())
            .await
            .expect("second import");
        assert!(
            second
                .text
                .contains("large file: 2 MB, over the 1 MB limit"),
            "{}",
            second.text
        );
        // Back to a person, so the share link below is asked as before.
        crate::nobody::person_answered(&svc, &pid).await;

        // A share link waits too; once allowed, the app holds its URL and the agent never sees it.
        std::fs::write(
            svc.config().data_dir.join("runtime.json"),
            r#"{"origin":"http://127.0.0.1:4781"}"#,
        )
        .expect("runtime");
        let asked = svc
            .call(
                ToolVerb::Project,
                json!({ "action": "share", "id": pid, "role": "comment" }),
                agent.clone(),
            )
            .await
            .expect("share");
        assert_eq!(
            asked.data["status"],
            json!("awaiting_approval"),
            "{}",
            asked.text
        );
        let id = asked.data["id"].as_str().expect("id").to_string();
        let allowed = approve(id.clone()).await;
        assert!(!allowed.text.contains("/s/"), "{}", allowed.text);
        let link = svc
            .dashboard_state()
            .take_share_link(&id)
            .expect("link kept");
        assert!(
            link.url.starts_with("http://127.0.0.1:4781/s/"),
            "{}",
            link.url
        );
        let shares = manage(json!({ "resource": "shares", "action": "list" })).await;
        let grant = shares.data["shares"][0]["id"]
            .as_str()
            .expect("grant")
            .to_string();
        assert!(link.url.contains(&grant) && !shares.text.contains(&link.url));
        manage(json!({ "resource": "shares", "action": "revoke", "id": grant })).await;

        let asked = svc
            .call(
                ToolVerb::Project,
                json!({ "action": "archive", "id": pid }),
                agent.clone(),
            )
            .await
            .expect("archive");
        assert_eq!(
            asked.data["status"],
            json!("awaiting_approval"),
            "{}",
            asked.text
        );
        assert!(
            svc.store()
                .get_project(&pid)
                .await
                .expect("get")
                .is_some_and(|p| p.trashed_at.is_none())
        );
        assert_eq!(asked.data["signal"]["level"], "ask");
        assert_eq!(asked.data["signal"]["can_continue"], true);
        // The agent cannot allow it with words, nor end the person's pause; only their click does.
        let told = json!({ "project": pid, "action": "answer", "id": asked.data["id"],
            "words": "yes delete it", "read_as": "approve" });
        let refused = svc.call(ToolVerb::Notes, told, agent.clone()).await;
        let refused = refused.expect("told");
        assert_eq!(refused.error_code.as_deref(), Some("yours"));
        let still = svc.store().get_project(&pid).await.expect("get");
        assert!(still.is_some_and(|p| p.trashed_at.is_none()));
        svc.dashboard_state()
            .set_hold(true, "")
            .await
            .expect("hold");
        let unhold = json!({ "action": "unhold" });
        let refused = svc
            .call(ToolVerb::Notes, unhold.clone(), agent.clone())
            .await;
        assert_eq!(
            refused.expect("unhold").error_code.as_deref(),
            Some("yours")
        );
        assert!(svc.dashboard_state().hold().on);
        let click = CallerContext::for_channel("asked");
        let done = svc.call(ToolVerb::Notes, unhold, click.clone()).await;
        assert!(done.expect("click").ok && !svc.dashboard_state().hold().on);
        let allow = asked.data["question"]["allow"].clone();
        let done = svc.call(ToolVerb::Notes, allow, click).await;
        assert!(done.expect("click").ok);
        assert!(
            svc.store()
                .get_project(&pid)
                .await
                .expect("get")
                .is_some_and(|p| p.trashed_at.is_some())
        );
        let unconfirmed = svc
            .call(
                ToolVerb::Project,
                json!({ "action": "manage", "options": { "resource": "trash", "action": "delete", "id": pid } }),
                agent.clone(),
            )
            .await;
        assert!(unconfirmed.is_err_and(|e| e.to_string().contains("confirm:true")));
        let forever = json!({ "action": "manage", "options": { "resource": "trash", "action": "delete", "id": pid, "confirm": true } });
        let asked = svc
            .call(ToolVerb::Project, forever, agent)
            .await
            .expect("delete");
        assert_eq!(
            asked.data["status"],
            json!("awaiting_approval"),
            "{}",
            asked.text
        );
        approve(asked.data["id"].as_str().expect("id").to_string()).await;
        assert!(svc.store().get_project(&pid).await.expect("get").is_none());
        assert!(!svc.media().media_path(&only_here.record.id).exists());
    }

    #[tokio::test]
    async fn final_render_waits_for_open_findings_then_writes_captions_and_credits() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("render-sidecars");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Sidecars").await;
        let edit = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [
                    { "op": "update_scene", "properties": { "duration": 1.0, "width": 320, "height": 180 } },
                    { "op": "add_layer", "layerType": "text", "name": "Line", "properties": {
                        "text": "Hello there", "role": "caption", "fontFamily": "Inter", "fontSize": 24 } },
                    { "op": "add_layer", "layerType": "text", "name": "Fine", "properties": {
                        "text": "Fine print", "fontFamily": "Inter", "fontSize": 3, "x": 40, "y": 140 } },
                ] }),
                caller.clone(),
            )
            .await
            .expect("edit");
        assert!(edit.ok, "{}", edit.text);

        let out = ws.dir.join("final.mp4");
        let render = json!({ "project": pid, "quality": "final", "out": out, "wait": true });
        // A blocking error that carries its own ops: the check gate's call is those ops as an edit.
        let held = svc
            .call(ToolVerb::Render, render.clone(), caller.clone())
            .await
            .expect("held render");
        assert!(!held.ok && held.text.contains("type_min"), "{}", held.text);
        let fix =
            r#"edit {"ops":[{"op":"update_layer","layerId":"L2","properties":{"fontSize":6.0"#;
        assert!(
            held.text.contains(&format!("(type_min): {fix}")),
            "{}",
            held.text
        );
        assert!(!out.exists());
        let fixed = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "delete_layer", "layer": "Fine" }] }),
        )
        .await;
        assert!(fixed.ok, "{}", fixed.text);
        // A warning holds a final render only in a real edit (a
        // brief and 30+ layers): this short sample with no brief is held by objective errors
        // alone. The gate reads the full check (pixel rules on) that check kept for this revision.
        let checked = svc
            .call(ToolVerb::Check, json!({ "project": pid }), caller.clone())
            .await
            .expect("check");
        assert!(checked.text.contains("default_font"), "{}", checked.text);
        let saved = svc
            .store()
            .get_project(&pid)
            .await
            .expect("get")
            .expect("p");
        let scene = saved.document.scenes[0].clone();
        let gate = crate::check::final_render_blockers(
            &svc,
            &pid,
            saved.revision,
            &saved.document,
            &scene,
            &Default::default(),
        )
        .await
        .expect("gate");
        assert_eq!(gate, None);

        // An objective pixel blocking defect (low text contrast on the white background) holds
        // the final render until fixed.
        let low_contrast = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "update_layer", "layer": "Line", "properties": { "color": "#f5f5f5" } }] }),
        )
        .await;
        assert!(low_contrast.ok, "{}", low_contrast.text);
        let checked_contrast = svc
            .call(ToolVerb::Check, json!({ "project": pid }), caller.clone())
            .await
            .expect("check contrast");
        assert!(
            checked_contrast.text.contains("contrast"),
            "{}",
            checked_contrast.text
        );
        let saved_bad = svc
            .store()
            .get_project(&pid)
            .await
            .expect("get")
            .expect("p");
        let bad_scene = saved_bad.document.scenes[0].clone();
        let bad_gate = crate::check::final_render_blockers(
            &svc,
            &pid,
            saved_bad.revision,
            &saved_bad.document,
            &bad_scene,
            &Default::default(),
        )
        .await
        .expect("contrast gate");
        assert!(
            bad_gate.as_ref().is_some_and(|b| b.names("contrast")),
            "expected contrast to block final render, got {bad_gate:?}"
        );
        // Another process, as each call of the command line is, reads what this check found.
        let known = crate::check::final_render_blockers(
            &ws.service(),
            &pid,
            saved_bad.revision,
            &saved_bad.document,
            &bad_scene,
            &crate::check::FinalGate {
                only_known: true,
                ..Default::default()
            },
        )
        .await
        .expect("the kept check");
        assert!(
            known.as_ref().is_some_and(|b| b.names("contrast")),
            "{known:?}"
        );

        // A program that cannot run holds it too, and one that runs does not. Without a graphics
        // adapter neither can be told, so both are refused.
        for (code, holds) in [
            ("return vec4f(vec3f(depth(uv)), 1.0);", true),
            ("return vec4f(0.1, uv.x * 0.1, 0.1, layer(uv).a);", false),
        ] {
            let mut document = saved.document.clone();
            let line = document.scenes[0]
                .layers
                .iter_mut()
                .find(|layer| layer.name == "Line")
                .expect("the line");
            let code = format!("fn paint(uv: vec2f) -> vec4f {{ {code} }}");
            let made = kino_anim::create_program_animation(
                &code,
                Default::default(),
                line,
                scene.duration,
                "fx",
                &Default::default(),
            );
            line.animations
                .push(kino_schema::Animation::Effect(made.expect("a program")));
            let scene = document.scenes[0].clone();
            // A revision no check kept: the gate draws the scene itself.
            let rev = saved_bad.revision + 1000 + u64::from(holds);
            let gate = crate::check::final_render_blockers(
                &svc,
                &pid,
                rev,
                &document,
                &scene,
                &Default::default(),
            )
            .await
            .expect("program gate");
            let named = gate.as_ref().is_some_and(|b| b.names("program"));
            let drawn = kino_render_gpu::GpuCompositor::new().is_ok();
            assert_eq!(named, holds || !drawn, "{code}: {gate:?}");
        }
        let restored = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "update_layer", "layer": "Line", "properties": { "color": "#111111" } }] }),
        )
        .await;
        assert!(restored.ok, "{}", restored.text);
        // The files themselves need FFmpeg, which the agent CI job does not install.
        if std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("skipping the render half: no ffmpeg on PATH");
            return;
        }
        let waived = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [
                    { "op": "waive_check", "code": "pure_frame", "target": "*", "reason": "a white card is the look" },
                    { "op": "waive_check", "code": "default_font", "target": "*", "reason": "the brand font is Inter" },
                ] }),
                caller.clone(),
            )
            .await
            .expect("waive");
        assert!(waived.ok, "{}", waived.text);
        let done = svc
            .call(ToolVerb::Render, render, caller.clone())
            .await
            .expect("render");
        assert!(done.ok, "{}", done.text);
        // The receipt says what was called fine.
        assert!(
            done.text
                .contains(" 2 waived (default_font all, pure_frame all)."),
            "{}",
            done.text
        );
        // The finished file was probed and its picture compared with the frames it should hold.
        assert!(done.text.contains("file checks passed"), "{}", done.text);
        assert_eq!(done.data["job"]["validation"]["ok"], json!(true));
        assert!(
            done.data["job"]["artifact"]["audit"].is_object(),
            "{}",
            done.data
        );
        let read = |suffix: &str| std::fs::read_to_string(ws.dir.join(format!("final{suffix}")));
        assert!(read(".srt").expect("srt").contains("Hello there"));
        assert!(read(".vtt").expect("vtt").starts_with("WEBVTT"));
        // Only the person's own text plays: nothing to credit but the font.
        assert_eq!(
            read(".credits.txt").expect("credits"),
            "Fonts: Inter (SIL OFL)\n"
        );
        assert!(read(".credits.json").is_err());
        assert!(
            done.text.contains("final.srt") && done.text.contains("final.credits.txt"),
            "{}",
            done.text
        );

        // A render's .credits.json comes along when its file is imported, and a later render of
        // a video that plays the file lists those credits again.
        let size = std::fs::metadata(&out).expect("mp4").len();
        let listed = json!({ "kino": "render-credits", "version": 1, "project": "elsewhere", "rev": 4,
            "render": "R-1", "size": size, "credits": [{ "kind": "ccby", "title": "Pier",
            "creator": "A. Person", "license": "CC BY 4.0", "seconds": 1.0 }] });
        std::fs::write(ws.dir.join("final.credits.json"), listed.to_string()).expect("write");
        let imported = svc
            .call(
                ToolVerb::Project,
                json!({ "action": "import", "file": out, "project": pid }),
                caller.clone(),
            )
            .await
            .expect("import");
        assert!(
            imported
                .text
                .contains("credits kept with the file: 1 from elsewhere R-1"),
            "{}",
            imported.text
        );
        let src = imported.data["media"]["src"]
            .as_str()
            .expect("src")
            .to_string();
        let added = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "video", "name": "Again",
                    "properties": { "src": src, "width": 320, "height": 180 } }] }),
                caller.clone(),
            )
            .await
            .expect("add");
        assert!(added.ok, "{}", added.text);
        let again = ws.dir.join("again.mp4");
        let draft = svc
            .call(
                ToolVerb::Render,
                json!({ "project": pid, "out": again, "wait": true, "captions": false }),
                caller.clone(),
            )
            .await
            .expect("draft");
        assert!(draft.ok, "{}", draft.text);
        let carried = std::fs::read_to_string(ws.dir.join("again.credits.json")).expect("carried");
        assert!(carried.contains("\"Pier\""), "{carried}");
        assert!(!ws.dir.join("again.srt").exists() && !ws.dir.join("again.credits.txt").exists());
        // kino's own file, unchanged, is replaced without asking; a changed one still asks.
        let agent = CallerContext::for_channel("mcp");
        let same = json!({ "project": pid, "out": again, "wait": true, "captions": false });
        let replaced = svc
            .call(ToolVerb::Render, same.clone(), agent.clone())
            .await
            .expect("again");
        assert!(replaced.text.starts_with("Rendered "), "{}", replaced.text);
        std::fs::write(&again, b"their own cut").expect("changed");
        let asked = svc.call(ToolVerb::Render, same, agent).await.expect("asks");
        assert_eq!(asked.data["status"], json!("awaiting_approval"));
        // A final render that plays a CC BY item says the original's publish line once, with
        // the credits file to paste.
        let waived = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "waive_check", "code": "overlap", "target": "*", "reason": "the clip is the backdrop" },
                { "op": "waive_check", "code": "frozen_picture", "target": "*", "reason": "a held frame on purpose" },
            ] }),
        )
        .await;
        assert!(waived.ok, "{}", waived.text);
        let credited = svc
            .call(
                ToolVerb::Render,
                json!({ "project": pid, "quality": "final", "out": ws.dir.join("credited.mp4"),
                    "wait": true, "captions": false }),
                caller.clone(),
            )
            .await
            .expect("credited");
        assert!(credited.ok, "{}", credited.text);
        let line = "publish: 1 CC BY item (credit needed). Credits to paste: credited.credits.txt. Options for a platform: notes {action:\"publish\", where:\"<platform>\"}. Credits file: ";
        assert_eq!(
            credited.text.matches("publish: ").count(),
            1,
            "{}",
            credited.text
        );
        assert!(credited.text.contains(line), "{}", credited.text);

        // A quiet tone comes out at the loudness asked, measured in the finished file.
        let rate = 48_000u32;
        let tone: Vec<f32> = (0..rate)
            .map(|i| 0.03 * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin())
            .collect();
        let wav = ws.dir.join("tone.wav");
        let audio = kino_audio::StereoAudio::new(tone.clone(), tone, rate, rate, 2);
        kino_audio::write_wav_file(&wav, &audio, kino_audio::WavSampleFormat::Pcm16).expect("wav");
        let tone = svc
            .call(
                ToolVerb::Project,
                json!({ "action": "import", "file": wav, "project": pid }),
                caller.clone(),
            )
            .await
            .expect("import tone");
        let src = tone.data["media"]["src"].as_str().expect("src").to_string();
        let added = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "delete_layer", "layer": "Again" },
                { "op": "add_layer", "layerType": "audio", "name": "Tone", "properties": { "src": src } },
            ] }),
        )
        .await;
        assert!(added.ok, "{}", added.text);
        let leveled = svc
            .call(
                ToolVerb::Render,
                json!({ "project": pid, "out": ws.dir.join("tone.mp4"), "wait": true,
                    "captions": false, "options": { "loudness": "web" } }),
                caller.clone(),
            )
            .await
            .expect("leveled");
        assert!(leveled.ok, "{}", leveled.text);
        let validation = &leveled.data["job"]["validation"];
        assert_eq!(
            validation["checks"]["audioLoudness"]["status"],
            json!("pass"),
            "{validation}"
        );
        assert!(validation["facts"]["loudness"]["gainDb"].as_f64().unwrap() > 10.0);
        assert!(
            leveled.text.contains("(target -14 web)"),
            "{}",
            leveled.text
        );
        // A target the gain cannot reach (+20 dB at most) comes back as a warning.
        let short = svc
            .call(
                ToolVerb::Render,
                json!({ "project": pid, "out": ws.dir.join("loud.mp4"), "wait": true,
                    "captions": false, "loudness": -6 }),
                caller.clone(),
            )
            .await
            .expect("loud");
        let validation = &short.data["job"]["validation"];
        assert_eq!(
            validation["checks"]["audioLoudness"]["status"],
            json!("warn"),
            "{validation}"
        );
        let wrong = svc
            .call(
                ToolVerb::Render,
                json!({ "project": pid, "wait": true, "loudness": "loud" }),
                caller.clone(),
            )
            .await;
        assert!(wrong.is_err() || !wrong.unwrap().ok);
    }

    #[tokio::test]
    async fn move_builds_from_the_scene_and_makes_itself_again_by_id() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("move");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Move").await;
        let scene = async || {
            let saved = svc.store().get_project(&pid).await.unwrap().unwrap();
            saved.document.scenes[0].clone()
        };
        // A move on a layer of the agent's own, named by its name in the same edit.
        let made = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "add_layer", "layerType": "rectangle", "name": "Bar", "width": 400, "height": 12, "stroke": "#ffffff", "strokeWidth": 4 },
                { "op": "move", "name": "draw-on", "layer": "Bar", "at": 0.5 },
                { "op": "move", "name": "headline-write", "headline": "Ship it", "at": 1 },
            ] }),
        )
        .await;
        assert!(made.ok, "{}", made.text);
        assert!(made.text.contains("move draw-on"), "{}", made.text);
        let first = scene().await;
        let ids: Vec<&str> = first
            .moves
            .iter()
            .flatten()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(ids, ["draw-on", "headline-write"]);
        let own = |scene: &kino_schema::Scene, id: &str| {
            let prefix = format!("{id}-");
            scene
                .layers
                .iter()
                .filter(|l| l.id == id || l.id.starts_with(&prefix))
                .count()
        };
        let written = own(&first, "headline-write");
        assert!(written > 0);

        // The same id again makes it again with the change: no second copy.
        let again = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "move", "name": "headline-write", "id": "headline-write", "headline": "Ship it now" },
            ] }),
        )
        .await;
        assert!(again.ok, "{}", again.text);
        assert!(again.text.contains("(made again)"), "{}", again.text);
        let second = scene().await;
        assert_eq!(second.moves.iter().flatten().count(), 2);
        assert_eq!(own(&second, "headline-write"), written);

        // An unknown move and a field of another move are refused, and nothing is saved.
        let wrong = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "move", "name": "draw-onn", "layer": "Bar" }] }),
        )
        .await;
        assert!(wrong.text.contains("draw-on"), "{}", wrong.text);
        let field = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "move", "name": "draw-on", "layer": "Bar", "headline": "No", "at": 0 }] }),
        )
        .await;
        assert!(
            field.text.contains("no field \"headline\""),
            "{}",
            field.text
        );
        assert_eq!(scene().await, second);

        // remove:true takes away its layers and the animations it put on yours.
        let gone = edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "move", "name": "headline-write", "id": "headline-write", "remove": true },
                { "op": "move", "name": "draw-on", "id": "draw-on", "remove": true },
            ] }),
        )
        .await;
        assert!(gone.ok, "{}", gone.text);
        let third = scene().await;
        assert_eq!(third.moves.iter().flatten().count(), 0);
        assert_eq!(own(&third, "headline-write"), 0);
        let bar = third.layers.iter().find(|l| l.name == "Bar").unwrap();
        assert!(bar.animations.is_empty(), "{:?}", bar.animations);
    }

    #[tokio::test]
    async fn format_fills_a_whole_video_from_its_slots() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("format");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Format").await;
        let format = kino_blocks::scene::video_formats::video_format("testimonial").unwrap();
        let slots: serde_json::Map<String, Value> = format
            .slots()
            .filter(|slot| slot.required || slot.key == "name")
            .map(|slot| (slot.key.to_string(), json!("Two words")))
            .collect();
        let made = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "format", "name": "testimonial", "slots": slots }] }),
        )
        .await;
        assert!(made.ok, "{}", made.text);
        let saved = svc.store().get_project(&pid).await.unwrap().unwrap();
        assert!(!saved.document.cues.unwrap_or_default().is_empty());
        let words = |layer: &kino_schema::Layer| layer.text.contains("Two words");
        assert!(saved.document.scenes[0].layers.iter().any(words));
    }

    #[tokio::test]
    async fn a_briefed_video_finds_references_and_its_board_before_the_first_build() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("order-gates");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Order").await;
        svc.agent_state()
            .update(&pid, |draft| {
                draft.brief = Some(json!({ "rev": 1, "fields": {} }));
            })
            .await
            .expect("brief");
        let set_length = json!({ "project": pid, "ops": [
            { "op": "update_scene", "properties": { "duration": 10.0 } }] });
        let lengthened = Box::pin(svc.call(ToolVerb::Edit, set_length, caller.clone()))
            .await
            .expect("length");
        assert!(lengthened.ok, "{}", lengthened.text);

        // status asks the brief's questions first (the original's nextMove), then the build refuses
        // with every open part.
        let st = Box::pin(svc.call(ToolVerb::Status, json!({ "project": pid }), caller.clone()))
            .await
            .expect("status");
        assert_eq!(st.data["step"], "ask about message, or guess it");
        assert!(
            st.text
                .contains("direction: brief r1, unconfirmed \u{b7} replies 0/"),
            "{}",
            st.text
        );
        let next = st.next.as_deref().unwrap_or("");
        assert!(
            next.starts_with("notes ") && next.contains("\"message\":\"<your guess: message>\"")
        );
        let build = json!({ "project": pid, "ops": [
            { "op": "add_layer", "layerType": "text", "name": "Title", "properties": { "text": "Hi" } }] });
        let order = Box::pin(svc.call(ToolVerb::Edit, build.clone(), caller.clone()))
            .await
            .expect("order");
        assert_eq!(order.error_code.as_deref(), Some("order_needed"));
        assert!(
            order
                .text
                .contains("Next: find 2 references (inspire). Then: study a reference (look); write 5 treatments."),
            "{}",
            order.text
        );
        assert_eq!(order.data["nextCall"]["input"]["topic"], "inspire");
        assert!(order.text.contains("code:\"reference\""), "{}", order.text);
        let order_next = order.next.as_deref().expect("order next");
        let (order_verb, order_json) = order_next.split_once(' ').expect("verb json");
        assert_eq!(order_verb, "library");
        assert!(
            serde_json::from_str::<Value>(order_json).is_ok(),
            "{order_next}"
        );

        // The agent's search is kept in the call's one bookkeeping write; one search whose
        // results were not read asks for a second before anything else.
        let search = json!({ "project": pid, "topic": "inspire", "search": "night bus edit" });
        let searched = Box::pin(svc.call(ToolVerb::Library, search, caller.clone()))
            .await
            .expect("search");
        assert!(searched.ok, "{}", searched.text);
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(state.extra["refSearches"][0]["query"], "night bus edit");
        svc.agent_state()
            .update(&pid, |draft| {
                draft.extra.insert(
                    "refSearches".into(),
                    json!([{ "n": 1, "query": "night bus edit", "kind": "videos", "ids": ["yt:a", "yt:b"] }]),
                );
            })
            .await
            .expect("results");
        let compare = Box::pin(svc.call(ToolVerb::Edit, build.clone(), caller.clone()))
            .await
            .expect("compare");
        assert!(
            compare
                .text
                .contains("Next: compare: search again (0 of 2 read). Then: find 2 references"),
            "{}",
            compare.text
        );

        // Waived references: the storyboard comes before the cut, and before a draft.
        let waive = json!({ "project": pid, "ops": [
            { "op": "waive_check", "code": "reference", "target": "*", "reason": "a quick test" }] });
        let waived = Box::pin(svc.call(ToolVerb::Edit, waive, caller.clone()))
            .await
            .expect("waive");
        assert!(waived.ok, "{}", waived.text);

        // Then 5 treatments, saved through notes as the original stores them, and their pick.
        let write = Box::pin(svc.call(ToolVerb::Edit, build.clone(), caller.clone()))
            .await
            .expect("treatments");
        assert!(
            write.text.contains("Next: write 5 treatments."),
            "{}",
            write.text
        );
        let one = |idea: &str, who: &str, p: f64| json!({ "idea": idea, "who": who, "tension": "late?", "turn": "the bus", "move": "push in", "ending": "the stop", "type": format!("{who} sans"), "p": p, "source": "bus.mp4" });
        let five = json!([
            one("a", "Kai", 0.2),
            one("b", "bus", 0.4),
            one("c", "dog", 0.9),
            one("d", "city", 0.1),
            one("e", "rain", 0.3)
        ]);
        let save = |fields: Value| json!({ "project": pid, "action": "brief", "fields": fields });
        let ask = "Cut the Kai one for the night bus";
        let saved = Box::pin(svc.call(
            ToolVerb::Notes,
            save(json!({ "ask": ask, "treatments": five })),
            caller.clone(),
        ))
        .await
        .expect("save treatments");
        assert_eq!(saved.data["brief"]["treatments"]["shown"], json!([3, 0, 4]));
        // A line lands in brief.fields and raises the revision once, so the order sees it.
        let line = json!({ "message": { "text": "The \"Night Bus\" story", "by": "you", "quote": "night bus" } });
        let lined = Box::pin(svc.call(ToolVerb::Notes, save(line.clone()), caller.clone()))
            .await
            .expect("save a line");
        assert!(lined.ok, "{}", lined.text);
        assert!(
            lined.text.starts_with("brief r3 saved: message (you said)"),
            "{}",
            lined.text
        );
        assert_eq!(
            lined.data["brief"]["fields"]["message"]["quote"],
            "night bus"
        );
        assert!(lined.data["brief"].get("message").is_none());
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert!(crate::order::brief_saved(&state));
        assert_eq!(
            crate::order::named_things(&state),
            vec!["Night Bus".to_string()]
        );
        let again = Box::pin(svc.call(ToolVerb::Notes, save(line), caller.clone()))
            .await
            .expect("same line");
        assert!(
            again.text.starts_with("brief r3: no line changed"),
            "{}",
            again.text
        );
        let unsaid = json!({ "never": { "text": "no rain", "by": "you", "quote": "no rain" } });
        let refused = Box::pin(svc.call(ToolVerb::Notes, save(unsaid), caller.clone()))
            .await
            .expect("unsaid");
        assert_eq!(refused.error_code.as_deref(), Some("quote_not_said"));
        let bad = Box::pin(svc.call(
            ToolVerb::Notes,
            save(json!({ "treatments": [] })),
            caller.clone(),
        ))
        .await;
        assert!(bad.is_err() || !bad.as_ref().unwrap().ok);
        let pick = json!({ "treatments": { "pick": "B", "quote": "the Kai one" } });
        let picked = Box::pin(svc.call(ToolVerb::Notes, save(pick), caller.clone()))
            .await
            .expect("pick");
        assert_eq!(
            picked.data["brief"]["fields"]["idea"]["quote"],
            "the Kai one"
        );
        let spine = Box::pin(svc.call(ToolVerb::Edit, build.clone(), caller.clone()))
            .await
            .expect("spine");
        assert!(
            spine.text.contains("Next: save the signature and spine."),
            "{}",
            spine.text
        );
        assert_eq!(
            spine.data["nextCall"]["input"]["fields"]["style"]["spine"][1]["purpose"],
            "late?"
        );
        let skip = json!({ "project": pid, "ops": [
            { "op": "waive_check", "code": "treatments", "target": "*", "reason": "a quick test" }] });
        let skipped = Box::pin(svc.call(ToolVerb::Edit, skip, caller.clone()))
            .await
            .expect("waive treatments");
        assert!(skipped.ok, "{}", skipped.text);

        let board = Box::pin(svc.call(ToolVerb::Edit, build.clone(), caller.clone()))
            .await
            .expect("board");
        assert_eq!(board.error_code.as_deref(), Some("board_needed"));
        assert!(
            board.text.contains("Next: save the storyboard."),
            "{}",
            board.text
        );
        // The next call is a board that saves as it stands.
        let mut ready = board.data["nextCall"]["input"].clone();
        ready["project"] = json!(pid);
        ready["dryRun"] = json!(true);
        let sent = Box::pin(svc.call(ToolVerb::Edit, ready, caller.clone()))
            .await
            .expect("the ready board");
        assert!(sent.ok, "{} | {:?}", sent.text, board.next);
        // So is the one for a build that also changes the length, longer or shorter.
        for (length, said) in [(15.0, true), (9.0, false)] {
            let mut longer = build.clone();
            longer["ops"].as_array_mut().expect("ops").insert(
                0,
                json!({ "op": "update_scene", "properties": { "duration": length } }),
            );
            let refused = Box::pin(svc.call(ToolVerb::Edit, longer, caller.clone()))
                .await
                .expect("a build of another length");
            assert_eq!(refused.error_code.as_deref(), Some("board_needed"));
            let mut ready = refused.data["nextCall"]["input"].clone();
            ready["project"] = json!(pid);
            ready["dryRun"] = json!(true);
            let sent = Box::pin(svc.call(ToolVerb::Edit, ready, caller.clone()))
                .await
                .expect("the ready board of another length");
            assert!(sent.ok, "{} | {:?}", sent.text, refused.next);
            assert_eq!(
                sent.data["notes"]
                    .to_string()
                    .contains("the scene is now 15 s long, like the board (it was 10 s)"),
                said,
                "{}",
                sent.data["notes"]
            );
        }
        let draft = json!({ "project": pid, "quality": "draft", "format": "png" });
        let held = Box::pin(svc.call(ToolVerb::Render, draft, caller.clone()))
            .await
            .expect("draft");
        assert_eq!(held.error_code.as_deref(), Some("board_needed"));
        assert!(held.text.starts_with("A draft waits for the storyboard"));

        // The agent builds once a board round passed (the person's own calls pass the gates).
        svc.agent_state()
            .update(&pid, |draft| {
                draft
                    .stops
                    .push(json!({ "id": "C1", "kind": "board", "status": "approved",
                    "question": "", "askedAt": "", "rev": 1 }));
            })
            .await
            .expect("approved board");
        let built = Box::pin(svc.call(ToolVerb::Edit, build, caller.clone()))
            .await
            .expect("built");
        assert!(built.ok, "{}", built.text);
        let st = Box::pin(svc.call(ToolVerb::Status, json!({ "project": pid }), caller.clone()))
            .await
            .expect("status after the board");
        assert!(
            st.text
                .contains("direction: C1 board approved \u{b7} replies "),
            "{}",
            st.text
        );

        // The agent's full check is saved for its revision (what makes the video built), in the
        // call's one bookkeeping write and never in the answer.
        let checked =
            Box::pin(svc.call(ToolVerb::Check, json!({ "project": pid }), caller.clone()))
                .await
                .expect("check");
        assert!(checked.data.get(crate::check::CHECKED_KEY).is_none());
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(state.checked.as_ref().unwrap()["rev"], checked.data["rev"]);
        // Pixel checks run by default; the header notes it only when skipped.
        assert_eq!(checked.data["pixels"], true, "{}", checked.text);
        assert!(checked.text.starts_with("rev "), "{}", checked.text);
        assert!(!checked.text.contains("pixels off"), "{}", checked.text);
        // rules:true repeats the Rules line; listen is true or false.
        let rules = Box::pin(svc.call(
            ToolVerb::Check,
            json!({ "project": pid, "rules": true, "pixels": false }),
            caller.clone(),
        ))
        .await
        .expect("check rules");
        assert!(
            rules.text.contains("\nRules: render checks ("),
            "{}",
            rules.text
        );
        assert!(rules.text.lines().next().unwrap().ends_with(" ms"));
        assert!(rules.text.contains(" · pixels off · "), "{}", rules.text);
        let listen = Box::pin(svc.call(
            ToolVerb::Check,
            json!({ "project": pid, "listen": "yes" }),
            caller,
        ))
        .await;
        assert!(listen.is_err() || !listen.unwrap().ok);
    }

    #[tokio::test]
    async fn stops_and_hold_block_writes_but_allow_reads() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("gates");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Gate Test").await;

        // Place workspace on hold.
        svc.dashboard_state()
            .set_hold(true, "checking layout")
            .await
            .expect("set hold");

        // Status (read-only) still succeeds.
        let st = svc
            .call(ToolVerb::Status, json!({ "project": pid }), caller.clone())
            .await
            .expect("status during hold");
        assert!(st.ok);
        assert_eq!(st.data["held"], true);

        // Edit is blocked with Held error.
        let err = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Blocked" }] }),
                caller.clone(),
            )
            .await
            .expect_err("edit should be held");
        assert!(matches!(err, AgentError::Held(_)));

        // Release hold, then open a checkpoint stop.
        svc.dashboard_state()
            .set_hold(false, "")
            .await
            .expect("release hold");
        let built = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Card" }] }),
                caller.clone(),
            )
            .await
            .expect("edit before the stop");
        let built_rev = built.data["rev"].as_u64().expect("rev");
        // The sample video is under the 8 s the storyboard stop needs by default.
        let mut settings = svc.dashboard_state().settings();
        settings.limits.skip_board_under = 0;
        svc.dashboard_state()
            .replace_settings(settings)
            .await
            .expect("settings");
        let stop = svc
            .agent_state()
            .update(&pid, |draft| {
                stops::ask_stop(
                    draft,
                    stops::StopKind::Board,
                    "Approve storyboard?",
                    built_rev,
                    None,
                )
            })
            .await
            .expect("ask stop");
        assert_eq!(stop.id, "C1");

        // Edit is blocked with Stopped error.
        let stop_err = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Blocked" }] }),
                caller.clone(),
            )
            .await
            .expect_err("edit should be stopped");
        assert!(matches!(stop_err, AgentError::Stopped(_)));

        // The person's chat reply, recorded with notes answer: refused when asked a moment ago, for
        // another revision or twice; the recorded approval unblocks edits.
        let rev = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .expect("read")
            .expect("project")
            .revision;
        let answer = |rev: u64| json!({ "project": pid, "action": "answer", "id": "C1", "rev": rev, "words": "looks great", "read_as": "Approve" });
        svc.agent_state()
            .update(&pid, |draft| draft.stops[0]["rev"] = json!(rev))
            .await
            .expect("asked at this revision");
        // notes checkpoint {id:"board"} is the storyboard stop's own step: a brief comes first.
        let checkpoint = svc
            .call(
                ToolVerb::Notes,
                json!({ "project": pid, "action": "checkpoint", "id": "board" }),
                caller.clone(),
            )
            .await
            .expect("checkpoint");
        assert_eq!(
            checkpoint.data["error"], "brief_first",
            "{}",
            checkpoint.text
        );
        let fast = svc
            .call(ToolVerb::Notes, answer(rev), caller.clone())
            .await
            .expect("answer");
        assert_eq!(fast.data["error"], "too_fast", "{}", fast.text);
        svc.agent_state()
            .update(&pid, |draft| {
                draft.stops[0]["askedAt"] = json!("2026-01-01T00:00:00Z");
            })
            .await
            .expect("ask earlier");
        let stale = svc
            .call(ToolVerb::Notes, answer(rev + 4), caller.clone())
            .await
            .expect("answer");
        assert_eq!(stale.data["error"], "stale_rev");
        assert!(
            stale
                .text
                .contains(&format!("record their reply with rev:{rev}"))
        );
        let answered = svc
            .call(ToolVerb::Notes, answer(rev), caller.clone())
            .await
            .expect("answer");
        assert!(
            answered.text.starts_with("C1 board: approve, recorded"),
            "{}",
            answered.text
        );
        assert_eq!(answered.data["passed"], true);
        // The last stop passed on a built video: every gate left before the final render.
        assert_eq!(
            answered.text.lines().last(),
            Some(
                "to final: 1) library inspire (save 2; the final render runs look versus) 2) render final"
            ),
            "{}",
            answered.text
        );
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(state.stops[0]["status"], "approved");
        assert_eq!(state.stops[0]["answer"], "looks great");
        assert_eq!(state.stops[0]["readAs"], "approve");
        // Built and checked once: status says the same gates, and a final render's refusal lists
        // them with their calls after its own words (withOpenGates); the app's own render lists none.
        let state = svc
            .agent_state()
            .update(&pid, |draft| {
                draft.checked = Some(json!({ "rev": rev }));
                draft.clone()
            })
            .await
            .expect("checked");
        let st = svc
            .call(ToolVerb::Status, json!({ "project": pid }), caller.clone())
            .await
            .expect("status");
        assert!(
            st.text.lines().any(|line| line
                == "to final: 1) library inspire (save 2; the final render runs look versus) 2) render final"),
            "{}",
            st.text
        );
        let doc = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .expect("read")
            .expect("project")
            .document;
        let settings = svc.dashboard_state().settings();
        let refuse = |caller: &CallerContext| {
            final_gates::with_open_gates(
                &svc,
                &pid,
                rev,
                &doc,
                &state,
                &settings,
                caller,
                false,
                ToolResponse::error("needs_open", "Not finished."),
            )
            .text
        };
        let listed = refuse(&caller);
        assert!(
            listed.starts_with("Not finished. A final render still needs: 1) clear needs_open 2) library inspire (save 2; the final render runs look versus): library {"),
            "{listed}"
        );
        assert!(listed.ends_with("} 3) render final."), "{listed}");
        assert_eq!(
            refuse(&CallerContext::for_channel("desktop")),
            "Not finished."
        );
        let again = svc
            .call(ToolVerb::Notes, answer(rev), caller.clone())
            .await
            .expect("answer");
        assert_eq!(again.data["error"], "answered");

        // A board saved before the shape answer: one boxed crop of a 1920x1080 file.
        let wide: kino_store::MediaRecord = serde_json::from_value(json!({ "id": "abc-1.mp4",
            "src": "/api/media/abc-1.mp4", "name": "wide.mp4", "mime": "video/mp4",
            "width": 1920, "height": 1080 }))
        .expect("record");
        svc.media()
            .write_record("abc-1.mp4", &wide)
            .await
            .expect("write record");
        let shot = json!({ "id": "S1", "cue": 0, "dur": 2, "pacing": "beat_cut",
            "media": "/api/media/abc-1.mp4", "in": 0, "crop": [0, 0, 100, 100], "subject": "none",
            "follow": "steady", "text": "none", "sound": "none", "why": "the hook" });
        let mut boarded = (*doc).clone();
        boarded.board = Some(
            serde_json::from_value(json!({ "rev": 1, "music": "none", "shots": [shot] }))
                .expect("board"),
        );
        let rev = svc
            .store()
            .update_project(&pid, boarded, rev, Default::default())
            .await
            .expect("board saved")
            .entry
            .revision;
        // A board redo names the shots it changes, from the shots the round showed.
        svc.agent_state()
            .update(&pid, |draft| {
                stops::ask_stop(draft, stops::StopKind::Board, "Again?", rev, None);
                let round = draft.stops.last_mut().expect("C2");
                round["shown"] = json!(["S1", "S2", "S3"]);
                round["askedAt"] = json!("2026-01-01T00:00:00Z");
                round["shape"] =
                    json!({ "scene": "16:9", "footage": "landscape", "size": [1280, 720] });
            })
            .await
            .expect("ask C2");
        let redo = svc
            .call(
                ToolVerb::Notes,
                json!({ "project": pid, "action": "answer", "id": "C2", "rev": rev,
                    "words": "shots 2 and 3 drag, trim them 2 s. Make it for my phone.", "read_as": "redo" }),
                caller.clone(),
            )
            .await
            .expect("redo");
        assert!(
            redo.text
                .contains("fix only what they named (shots 2 and 3), then ask again"),
            "{}",
            redo.text
        );
        // The shape they named: kino gives the scene that shape itself, in one edit.
        let reshaped = redo
            .text
            .lines()
            .find(|line| line.starts_with("shape: they named portrait: kino made"))
            .unwrap_or_else(|| panic!("{}", redo.text));
        assert!(
            reshaped.starts_with("shape: they named portrait: kino made s1 9:16 (720x1280), rev ")
                && reshaped.ends_with(". Undo: history."),
            "{reshaped}"
        );
        let scene = &svc
            .store()
            .get_project_readonly(&pid)
            .await
            .expect("read")
            .expect("project")
            .document
            .scenes[0];
        assert_eq!((scene.width, scene.height), (720.0, 1280.0));
        // The board's crop takes the new shape: the widest 9:16 window around its old center,
        // inside its file, in one more board revision.
        assert!(
            redo.text.contains("\nboard: 1 shot (1) re-framed to 9:16, each the widest window around its old crop's center (board r2, rev "),
            "{}",
            redo.text
        );
        let board = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .expect("read")
            .expect("project")
            .document
            .board
            .clone()
            .expect("board");
        assert_eq!(
            (board.rev, &board.shots[0].crop),
            (2, &kino_schema::BoardCrop::Box([34.2, 0.0, 31.6, 100.0]))
        );
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(state.stops[1]["named"], json!(["S2", "S3"]));

        let ok_edit = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Unblocked" }] }),
                caller,
            )
            .await
            .expect("edit after approval");
        assert!(ok_edit.ok);
    }

    #[tokio::test]
    async fn notes_answer_records_a_chat_approval_and_your_call() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("answer-chat");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Answer Test").await;
        let pending = svc
            .dashboard_state()
            .request_approval(kino_store::ApprovalRequest {
                nobody: None,
                kinds: vec![kino_store::ApprovalKindSpec {
                    kind: "test-kind".to_string(),
                    summary: "a test call".to_string(),
                    targets: None,
                    spec: None,
                }],
                project_id: Some(pid.clone()),
                verb: "edit".to_string(),
                input: json!({}),
                client: None,
                agent: None,
                rev: None,
            })
            .await
            .expect("request");
        let kino_store::ApprovalDecision::Pending { id, .. } = pending else {
            panic!("pending approval");
        };
        let denied = svc
            .call(
                ToolVerb::Notes,
                json!({ "project": pid, "action": "answer", "id": id, "words": "no, leave it", "read_as": "no" }),
                caller.clone(),
            )
            .await
            .expect("answer approval");
        assert!(
            denied
                .text
                .starts_with(&format!("{id} denied in the chat: a test call"))
        );
        assert_eq!(denied.data["status"], "denied");
        let stored = svc.dashboard_state().get_approval(&id).expect("approval");
        assert_eq!(stored.via.as_deref(), Some("chat"));
        assert_eq!(stored.words.as_deref(), Some("no, leave it"));

        // "your call" on the treatment pick: refused before the treatments, then kept in the brief's log.
        let your_call = json!({ "project": pid, "action": "answer", "id": "treatments", "words": "your call", "read_as": "your_call" });
        let early = svc
            .call(ToolVerb::Notes, your_call.clone(), caller.clone())
            .await
            .expect("answer");
        assert!(
            early.text.starts_with("Save the 5 treatments first"),
            "{}",
            early.text
        );
        svc.agent_state()
            .update(&pid, |draft| {
                draft.brief = Some(json!({ "rev": 1, "fields": {}, "log": [], "treatments": { "list": [{ "idea": "a" }] } }));
            })
            .await
            .expect("treatments");
        let left = svc
            .call(ToolVerb::Notes, your_call, caller)
            .await
            .expect("answer");
        assert_eq!(left.data["status"], "your_call", "{}", left.text);
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert!(crate::treatments::pick_left_to_agent(
            state.brief.as_ref().expect("brief")
        ));
    }

    #[tokio::test]
    async fn a_stop_nobody_can_answer_goes_on_and_is_never_called_approved() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("no-person");
        let svc = ws.service();
        let caller = CallerContext::for_channel("mcp");
        let pid = create_sample_project(&svc, "Nobody").await;
        let longer = json!({ "op": "update_scene", "properties": { "duration": 20.0 } });
        edit_call(&svc, json!({ "project": pid, "ops": [longer] })).await;
        svc.agent_state()
            .update(&pid, |draft| {
                draft
                    .stops
                    .push(json!({ "id": "C1", "kind": "rough", "status": "waiting",
                    "question": "", "askedAt": "", "rev": 2 }));
            })
            .await
            .expect("stop");
        let answer = |words: &str| {
            let input = json!({ "project": pid, "action": "answer", "id": "rough", "words": words,
                "rev": 2, "read_as": "no_person" });
            svc.call(ToolVerb::Notes, input, caller.clone())
        };
        // It needs the task's own line.
        let short = answer("nobody").await.expect("short");
        assert!(
            !short.ok && short.text.contains("word for word"),
            "{}",
            short.text
        );
        let gone_on = answer("nobody can answer during this run")
            .await
            .expect("answer");
        assert!(gone_on.ok, "{}", gone_on.text);
        assert_eq!(gone_on.data["read_as"], "no person", "{}", gone_on.data);
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(crate::stops::unseen_stops(&state), ["rough (C1)"]);
        assert!(crate::brief_save::said_elsewhere(&state).is_empty());
        let status = svc
            .call(ToolVerb::Status, json!({ "project": pid }), caller.clone())
            .await
            .expect("status");
        assert!(
            status.text.contains("not seen by a person") && !status.text.contains("approved"),
            "{}",
            status.text
        );
        // No storyboard is saved, so status does not say to ask about one.
        assert!(!status.text.contains("\"id\":\"board\""), "{}", status.text);
        // The next stop is recorded by itself, until the person writes in the app.
        svc.agent_state()
            .update(&pid, |draft| {
                draft.brief = Some(json!({ "rev": 1, "fields": {} }));
                draft.next_stop = 2;
            })
            .await
            .expect("brief");
        let checkpoint = |kind: &str| {
            let input = json!({ "project": pid, "action": "checkpoint", "id": kind });
            svc.call(ToolVerb::Notes, input, caller.clone())
        };
        let color = checkpoint("color").await.expect("color");
        assert!(
            color.ok && color.text.contains("not seen by a person"),
            "{}",
            color.text
        );
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(crate::stops::unseen_stops(&state).len(), 2);
        let note = json!({ "project": pid, "action": "add", "text": "I am back" });
        let person = CallerContext::for_channel("desktop");
        let note = svc.call(ToolVerb::Notes, note, person).await.expect("note");
        assert!(note.ok, "{}", note.text);
        let sound = checkpoint("sound").await.expect("sound");
        assert_eq!(sound.data["status"], "waiting_for_you", "{}", sound.text);
        // A final passes the stops nobody can answer, but not the person's own from the app.
        svc.agent_state()
            .update(&pid, |draft| {
                draft.stops.retain(|stop| stop["kind"] != "sound");
                crate::nobody::remember(draft, "nobody can answer during this run", "C1");
            })
            .await
            .expect("away");
        let film = svc.store().get_project(&pid).await.expect("get");
        let film = film.expect("film");
        let mut settings = svc.dashboard_state().settings();
        settings.limits.skip_board_under = 60;
        for (channel, passed) in [("desktop", 0), ("mcp", 1)] {
            let caller = CallerContext::for_channel(channel);
            let on = (film.revision, &film.document);
            let lines = crate::nobody::pass_open_stops(&svc, &pid, &settings, on, &caller).await;
            assert_eq!(lines.expect("stops").len(), passed, "{channel}");
        }
        // In Auto mode the checkpoint goes on at once, and the agent reads that Auto mode let it.
        let auto = kino_schema::ApprovalMode::Auto;
        approval_mode::set_approval_mode(&svc, auto, None)
            .await
            .expect("auto");
        svc.agent_state()
            .update(&pid, |draft| draft.stops.clear())
            .await
            .expect("cleared");
        let sound = checkpoint("sound").await.expect("sound");
        assert_eq!(sound.data["status"], "allowed", "{}", sound.text);
        assert!(sound.text.contains("allowed (Auto mode)"), "{}", sound.text);
    }

    /// kino counts the changes that did not clear a problem: what is worth a look goes out after
    /// one, what is broken asks the person after two, and their yes lets this revision out. The
    /// app and the agent read the same warning, with its spot marked.
    #[tokio::test]
    async fn a_stuck_final_asks_the_person_and_every_warning_shows_its_spot() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("stuck-final");
        let svc = ws.service();
        let agent = CallerContext::for_channel("mcp");
        let pid = create_sample_project(&svc, "Stuck").await;
        let edit = async |ops: Value| {
            let input = json!({ "project": pid, "ops": ops });
            let done = svc.call(ToolVerb::Edit, input, agent.clone()).await;
            let done = done.expect("edit");
            assert!(done.ok, "{}", done.text);
        };
        edit(json!([
            { "op": "update_scene", "properties": { "duration": 1.0, "width": 640, "height": 360, "background": "#203040" } },
            { "op": "add_layer", "layerType": "text", "name": "Line", "properties": {
                "text": "Lorem ipsum", "fontFamily": "Inter", "fontSize": 40, "color": "#ffffff", "x": 200, "y": 120 } },
            { "op": "add_layer", "layerType": "text", "name": "Fine", "properties": {
                "text": "Small", "fontFamily": "Inter", "fontSize": 7, "color": "#ffffff", "x": 280, "y": 240 } },
            { "op": "waive_check", "code": "reference", "target": "*", "reason": "a quick test" },
        ]))
        .await;
        let render = json!({ "project": pid, "quality": "final", "format": "png", "out": ws.dir.join("stuck.png") });
        let start = || svc.call(ToolVerb::Render, render.clone(), agent.clone());
        let first = start().await.expect("first");
        assert_eq!(
            first.error_code.as_deref(),
            Some("check_failed"),
            "{}",
            first.text
        );
        assert!(
            first.text.contains("one try, then it goes out"),
            "{}",
            first.text
        );
        let now = attention::read(&svc, &pid, None).await.expect("attention");
        assert_eq!(now["lastStop"]["signal"]["level"], "fix");
        // The person sees what the agent excused, and why.
        assert_eq!(now["excused"][0]["reason"], "a quick test");
        let find = |now: &Value, rule: &str| {
            let all = now["warnings"].as_array().expect("warnings");
            let found = all.iter().find(|w| w["rule"] == rule);
            found
                .cloned()
                .unwrap_or_else(|| panic!("no {rule} in {now}"))
        };
        let small = find(&now, "type_min");
        assert_eq!(small["level"], "look");
        assert_eq!(small["layerName"], "Fine");
        assert!(small["box"].is_array() && small["why"].as_str().is_some_and(|w| !w.is_empty()));
        // The agent sees the spot with the id the list gives.
        let look = json!({ "project": pid, "mode": "frame", "ref": small["id"] });
        let shown = svc.call(ToolVerb::Look, look, agent.clone()).await;
        let shown = shown.expect("look");
        assert_eq!(shown.data["marked"], true, "{}", shown.text);
        assert!(shown.data["images"][0]["data"].is_string());
        // One change that did not help: small text goes out, the stand-in text does not.
        let nudge = async |x: i32| {
            edit(json!([{ "op": "update_layer", "layer": "Line", "properties": { "x": x } }]))
                .await;
        };
        nudge(190).await;
        let second = start().await.expect("second");
        assert!(second.text.contains("do not repeat it"), "{}", second.text);
        assert!(!second.text.contains("type_min"), "{}", second.text);
        nudge(180).await;
        let third = start().await.expect("third");
        assert_eq!(third.data["status"], "awaiting_approval", "{}", third.text);
        assert_eq!(
            third.next.as_deref(),
            Some("render {\"quality\":\"draft\"}")
        );
        let now = attention::read(&svc, &pid, None).await.expect("attention");
        assert_eq!(now["waiting"][0]["onlyYou"], true);
        assert_eq!(find(&now, "placeholder_text")["waitingFor"], "person");
        assert_eq!(find(&now, "type_min")["waitingFor"], "nobody");
        let question = now["waiting"][0]["question"].as_str().expect("question");
        assert!(question.contains("(Line"), "{question}");
        // Asked again after an edit, for another reason: one question, not two. "remove" on the
        // waiver op takes the waiver back.
        edit(json!([{ "op": "waive_check", "code": "reference", "target": "*", "remove": true }]))
            .await;
        let bare = attention::read(&svc, &pid, None).await.expect("attention");
        assert_eq!(bare["excused"], json!([]));
        edit(json!([{ "op": "waive_check", "code": "reference", "target": "*", "reason": "a quick test" }])).await;
        let mut again = render.clone();
        again["why"] = json!("one more time");
        let asked = svc.call(ToolVerb::Render, again, agent.clone()).await;
        let asked = asked.expect("asked");
        assert_eq!(asked.data["status"], "awaiting_approval", "{}", asked.text);
        let now = attention::read(&svc, &pid, None).await.expect("attention");
        assert_eq!(now["waiting"].as_array().map(Vec::len), Some(1));
        let allow = now["waiting"][0]["allow"].clone();
        let click = CallerContext::for_channel("desktop");
        let done = svc
            .call(ToolVerb::Notes, allow, click)
            .await
            .expect("allow");
        assert!(done.ok, "{}", done.text);
        let id = now["waiting"][0]["id"].clone();
        let wait = json!({ "project": pid, "action": "wait", "job": id });
        let made = svc.call(ToolVerb::Render, wait, agent.clone()).await;
        let made = made.expect("wait");
        assert!(made.ok, "{}", made.text);
        assert!(ws.dir.join("stuck.png").exists(), "{}", made.text);
    }

    /// A long final asks before any check, its answer starts the job and returns, a second start
    /// joins it, and with nobody there the next one goes on by itself.
    #[tokio::test]
    async fn a_long_final_asks_first_and_its_answer_starts_one_job() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("long-final");
        let svc = ws.service();
        let mut settings = svc.dashboard_state().settings();
        settings.limits.final_render_frames = 10;
        svc.dashboard_state()
            .replace_settings(settings)
            .await
            .expect("settings");
        let agent = CallerContext::for_channel("mcp");
        let pid = create_sample_project(&svc, "Long").await;
        let logo = place_logo(&ws, &svc, &pid).await;
        let set_up = json!({ "project": pid, "ops": [
            { "op": "update_scene", "properties": { "duration": 1.0, "width": 320, "height": 180, "background": "#203040" } },
            { "op": "add_layer", "layerType": "text", "name": "Line", "properties": {
                "text": "Hello there", "fontFamily": "Inter", "fontSize": 24, "color": "#ffffff" } },
            { "op": "add_layer", "layerType": "text", "name": "Fine", "properties": {
                "text": "Fine print", "fontFamily": "Inter", "fontSize": 3, "x": 40, "y": 140 } },
        ] });
        assert!(edit_call(&svc, set_up).await.ok);
        let out = ws.dir.join("long.mp4");
        let render = json!({ "project": pid, "quality": "final", "out": out });
        let start = || svc.call(ToolVerb::Render, render.clone(), agent.clone());
        // Auto mode does not ask for the render, unless the person's rule denies it; an agent
        // cannot turn it on itself.
        let grab = json!({ "action": "settings", "settings": { "approvalMode": "auto" } });
        let refused = svc.call(ToolVerb::Project, grab, agent.clone()).await;
        assert_eq!(
            refused.expect("refused").error_code.as_deref(),
            Some("person_only")
        );
        assert!(!svc.dashboard_state().settings().is_auto());
        let ask_mode = svc.dashboard_state().settings();
        let mut auto = ask_mode.clone();
        auto.approval_mode = kino_schema::ApprovalMode::Auto;
        let mut deny = auto.clone();
        deny.approvals
            .insert("final-render".into(), kino_schema::ApprovalPolicy::Deny);
        let render_in = async |settings| {
            let saved = svc.dashboard_state().replace_settings(settings).await;
            saved.expect("settings");
            start().await.expect("render")
        };
        let denied = render_in(deny).await;
        assert_eq!(
            denied.error_code.as_deref(),
            Some("denied"),
            "{}",
            denied.text
        );
        // A finding the check would refuse is open: the approval is still asked first.
        let asked = render_in(ask_mode.clone()).await;
        assert_eq!(asked.data["status"], "awaiting_approval", "{}", asked.text);
        // Over a file, auto mode asks about the file alone.
        std::fs::write(&out, "old").expect("old file");
        let over = render_in(auto.clone()).await;
        assert!(over.text.contains("Replace the file"), "{}", over.text);
        assert!(!over.text.contains("frames"), "{}", over.text);
        std::fs::remove_file(&out).expect("old file away");
        // Auto mode goes past the approval to the check itself.
        let went_on = render_in(auto).await;
        assert_eq!(
            went_on.error_code.as_deref(),
            Some("check_failed"),
            "{}",
            went_on.text
        );
        let saved = svc.dashboard_state().replace_settings(ask_mode).await;
        saved.expect("settings");
        let next = asked.next.as_deref().unwrap_or_default();
        assert!(next.contains("no_person"), "{next}");
        let fix = json!({ "project": pid, "ops": [
            { "op": "delete_layer", "layer": "Fine" },
            { "op": "waive_check", "code": "default_font", "target": "*", "reason": "the brand font is Inter" },
        ] });
        assert!(edit_call(&svc, fix).await.ok);
        if std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("skipping the render half: no ffmpeg on PATH");
            return;
        }
        let asked = start().await.expect("ask again");
        let on_approval = |action: &str, id: &Value| {
            let input = json!({ "project": pid, "action": action, "job": id });
            svc.call(ToolVerb::Render, input, agent.clone())
        };
        // `wait` and `cancel` take the approval's id: it still waits, then it is withdrawn.
        let waiting = on_approval("wait", &asked.data["id"]).await.expect("wait");
        assert_eq!(waiting.data["status"], "pending", "{}", waiting.text);
        let gone = on_approval("cancel", &asked.data["id"])
            .await
            .expect("cancel");
        assert_eq!(gone.data["status"], "canceled", "{}", gone.text);
        let answer = |id: &Value| {
            json!({ "project": pid, "action": "answer", "id": id,
                "words": "nobody can answer during this run", "read_as": "no_person" })
        };
        // An approval that no longer waits does not record that nobody is there.
        let late = svc
            .call(ToolVerb::Notes, answer(&asked.data["id"]), agent.clone())
            .await
            .expect("late answer");
        assert!(!late.ok, "{}", late.text);
        let asked = start().await.expect("ask a third time");
        assert_eq!(asked.data["status"], "awaiting_approval", "{}", asked.text);
        let answer = answer(&asked.data["id"]);
        let going = svc
            .call(ToolVerb::Notes, answer, agent.clone())
            .await
            .expect("answer");
        assert!(
            going.ok && going.text.contains("not seen by a person"),
            "{}",
            going.text
        );
        let (_, job) = (going.text)
            .split_once(r#"render {action:"wait", job:""#)
            .expect("the job's call");
        let (job, _) = job.split_once('"').expect("its id");
        let joined = start().await.expect("join");
        assert!(joined.text.contains(job), "{job}: {}", joined.text);
        let wait = json!({ "project": pid, "action": "wait", "job": job });
        let done = svc
            .call(ToolVerb::Render, wait, agent.clone())
            .await
            .expect("wait");
        assert!(done.ok && done.text.contains(", 1.0 s, "), "{}", done.text);
        assert!(
            done.text.contains("No person saw: ") && done.text.contains("the final approval (Q"),
            "{}",
            done.text
        );
        let known = svc.dashboard_state().approvals(Some(&pid));
        assert!(known.iter().all(|a| a.status != "approved"), "{known:?}");
        // The approval's id finds the job it started.
        let same = on_approval("wait", &asked.data["id"]).await.expect("wait");
        assert_eq!(same.data["job"]["id"], job, "{}", same.text);
        // The person is back and allows the same revision again: that film was seen.
        let state = svc.agent_state();
        state
            .update(&pid, crate::nobody::person_is_here)
            .await
            .expect("back");
        let again = start().await.expect("ask the person");
        let allow = json!({ "project": pid, "action": "approve", "id": again.data["id"] });
        let person = CallerContext::for_channel("desktop");
        let allowed = svc
            .call(ToolVerb::Notes, allow, person)
            .await
            .expect("allow");
        assert!(allowed.ok, "{}", allowed.text);
        let seen = on_approval("wait", &again.data["id"]).await.expect("wait");
        assert!(
            seen.ok && !seen.text.contains("the final approval (Q"),
            "{}",
            seen.text
        );
        // The answer names the picture from disk nobody credited, with the call that does it.
        assert!(
            done.text
                .contains(r#"No credit: "logo.svg" came from outside"#)
                && done.text.contains(&logo),
            "{}",
            done.text
        );
    }

    /// Turning Auto on lets go on what waits in the open project and Auto mode covers: the
    /// checkpoint and the long export. Deleting the project and another project's export keep waiting.
    #[tokio::test]
    async fn turning_auto_on_releases_what_waits_in_this_project_only() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("auto-release");
        let svc = ws.service();
        let auto = kino_schema::ApprovalMode::Auto;
        let mut settings = svc.dashboard_state().settings();
        settings.limits.final_render_frames = 10;
        settings.limits.skip_rough_under = 0;
        svc.dashboard_state()
            .replace_settings(settings)
            .await
            .expect("settings");
        let agent = CallerContext::for_channel("mcp");
        let other = create_sample_project(&svc, "Other").await;
        let pid = create_sample_project(&svc, "Open").await;
        for id in [&other, &pid] {
            let film = json!({ "project": id, "ops": [
                { "op": "update_scene", "properties": { "duration": 1.0, "width": 320, "height": 180 } },
                { "op": "add_layer", "layerType": "rectangle", "name": "Box", "properties": { "width": 80, "height": 80 } },
            ] });
            assert!(edit_call(&svc, film).await.ok);
        }
        let ask = |verb: ToolVerb, input: serde_json::Value| {
            let call = svc.call(verb, input, agent.clone());
            async move {
                let asked = call.await.expect("ask");
                assert_eq!(asked.data["status"], "awaiting_approval", "{}", asked.text);
                asked.data["id"].as_str().expect("id").to_string()
            }
        };
        let export = |pid: &str| json!({ "project": pid, "quality": "final" });
        let theirs = ask(ToolVerb::Render, export(&other)).await;
        let film = ask(ToolVerb::Render, export(&pid)).await;
        // It keeps the facts the question to the person names.
        let facts = svc.dashboard_state().get_approval(&film).expect("film");
        let facts = facts.spec.expect("facts");
        assert_eq!(
            (&facts["seconds"], &facts["part"]),
            (&json!(1.0), &json!(false))
        );
        let delete = json!({ "action": "delete", "project": pid });
        let delete = ask(ToolVerb::Project, delete).await;
        let stop = json!({ "id": "C1", "kind": "rough", "status": "waiting", "rev": 2,
            "question": "", "askedAt": "" });
        svc.agent_state()
            .update(&pid, |state| state.stops.push(stop))
            .await
            .expect("stop");

        // While the person holds the agents, only the stop goes on: no approved call can run.
        let dashboard = svc.dashboard_state();
        dashboard.set_hold(true, "").await.expect("hold");
        let first = approval_mode::set_approval_mode(&svc, auto, Some(&pid)).await;
        let first = first.expect("auto");
        assert_eq!(
            (first.stop.as_deref(), first.approvals.len()),
            (Some("C1"), 0)
        );
        dashboard.set_hold(false, "").await.expect("go on");
        let second = approval_mode::set_approval_mode(&svc, auto, Some(&pid)).await;
        let second = second.expect("auto again");
        let ids: Vec<&str> = second.approvals.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, [film.as_str()]);
        let film = dashboard.get_approval(&film).expect("film");
        assert_eq!(
            (film.status.as_str(), film.via.as_deref(), film.always),
            ("allowed", Some("auto"), Some(false))
        );
        assert!(film.result.is_some(), "its call ran");
        for waiting in [&delete, &theirs] {
            assert_eq!(dashboard.get_approval(waiting).unwrap().status, "pending");
        }
        assert_eq!(dashboard.settings().approval_mode, auto);

        // The agent that waited for the stop reads who let it go on: Auto mode, not the person.
        let wait = json!({ "project": pid, "action": "wait", "id": "C1", "seconds": 0 });
        let heard = svc.call(ToolVerb::Notes, wait, agent).await.expect("wait");
        assert_eq!(heard.data["status"], "allowed");
        assert!(heard.text.contains("Auto mode is on"), "{}", heard.text);
        assert!(!heard.text.contains("approved by the person"));
        // A call Auto mode let go on still meets the checks an agent's own call meets.
        let mut caller = CallerContext::for_channel("approved");
        caller.approved = Some(approvals::Approved {
            by_auto: true,
            ..Default::default()
        });
        assert!(!order::by_person(&caller));
        caller.approved = Some(approvals::Approved::default());
        assert!(order::by_person(&caller));
    }

    /// Imports a picture from disk with no credit and puts it in the video: its media id.
    async fn place_logo(ws: &TempWorkspace, svc: &AgentService, pid: &str) -> String {
        let file = ws.dir.join("logo.svg");
        let square = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect width="40" height="40" fill="#fff"/></svg>"##;
        std::fs::write(&file, square).expect("svg");
        let made = crate::media_import::import_for_project(svc, &file, None, Some(pid.to_string()))
            .await
            .expect("import");
        let place = json!({ "op": "add_layer", "layerType": "image", "name": "Logo", "properties":
            { "src": made.record.src, "x": 250, "y": 20, "width": 40, "height": 40 } });
        let placed = edit_call(svc, json!({ "project": pid, "ops": [place] })).await;
        assert!(placed.ok, "{}", placed.text);
        made.record.id
    }

    #[tokio::test]
    async fn a_file_from_disk_takes_its_credit_at_import_or_in_an_edit() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("disk-credit");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Credit").await;
        let logo = place_logo(&ws, &svc, &pid).await;
        let song = ws.dir.join("song.wav");
        let quiet = vec![0.1; 4_800];
        let audio = kino_audio::StereoAudio::new(quiet.clone(), quiet, 48_000, 4_800, 2);
        kino_audio::write_wav_file(&song, &audio, kino_audio::WavSampleFormat::Pcm16).expect("wav");
        let who = json!({ "title": "Night Drive", "maker": "A. Person", "license": "CC BY 4.0",
            "link": "https://example.com/v" });
        let import = json!({ "project": pid, "action": "import", "file": song, "credit": who });
        let agent = CallerContext::for_channel("mcp");
        let made = svc
            .call(ToolVerb::Project, import, agent)
            .await
            .expect("import");
        assert!(
            made.text.contains("credit kept with the file: "),
            "{}",
            made.text
        );
        let place = json!({ "op": "add_layer", "layerType": "audio", "name": "Song",
            "properties": { "src": made.data["media"]["src"] } });
        assert!(
            edit_call(&svc, json!({ "project": pid, "ops": [place] }))
                .await
                .ok
        );

        let credits = || async {
            let saved = svc
                .store()
                .get_project(&pid)
                .await
                .expect("get")
                .expect("p");
            let media = svc.media().read_all_records().expect("media");
            let scene = saved.document.scenes[0].id.as_str();
            let facts = crate::publish::sources_of(&saved.document, &media, &[], &[scene], None);
            let unknown: Vec<String> = facts.unknown.iter().map(|(id, _)| id.clone()).collect();
            (
                saved.revision,
                unknown,
                crate::publish::credits_text(&facts),
            )
        };
        // The same file imported again keeps its credit, and takes what the new call adds.
        for (more, line) in [
            (json!(null), "\"Night Drive\" by A. Person, CC BY 4.0"),
            (
                json!({ "maker": "A. N. Person" }),
                "\"Night Drive\" by A. N. Person, CC BY 4.0",
            ),
        ] {
            let again = json!({ "project": pid, "action": "import", "file": song, "credit": more });
            let made = svc
                .call(ToolVerb::Project, again, CallerContext::for_channel("mcp"))
                .await
                .expect("import again");
            assert_eq!(
                made.data["media"]["credit"]["line"],
                format!("{line} (https://example.com/v)"),
                "{}",
                made.text
            );
        }
        let (rev, unknown, text) = credits().await;
        assert_eq!(unknown, [logo]);
        assert!(
            text.contains("\"Night Drive\" by A. Person, CC BY 4.0")
                && text.contains("https://example.com/v"),
            "{text}"
        );
        // An edit credits what a layer plays. The video did not change, so its revision stays.
        let add = json!({ "op": "credit", "layer": "Logo",
            "credit": { "title": "Mark", "maker": "B. Person", "license": "CC BY 4.0" } });
        let dry = json!({ "project": pid, "dry_run": true, "ops": [add] });
        assert!(edit_call(&svc, dry).await.ok);
        assert_eq!(credits().await.1.len(), 1);
        let added = edit_call(&svc, json!({ "project": pid, "ops": [add] })).await;
        assert!(added.ok, "{}", added.text);
        let (same_rev, unknown, text) = credits().await;
        assert_eq!((same_rev, unknown.len()), (rev, 0), "{}", added.text);
        assert!(text.contains("\"Mark\" by B. Person"), "{text}");
        // The same edit may delete the layer it credits: the file keeps the credit.
        let own = json!({ "op": "credit", "layer": "Logo", "credit": "own" });
        let gone = json!({ "op": "delete_layer", "layer": "Logo" });
        let both = edit_call(&svc, json!({ "project": pid, "ops": [own, gone] })).await;
        assert!(both.ok, "{}", both.text);
        let media = svc.media().read_all_records().expect("media");
        let kept = media.iter().find(|m| m.name.as_deref() == Some("logo.svg"));
        assert_eq!(
            kept.expect("logo").extra["credit"]["license"],
            crate::publish::OWN_WORK
        );
    }

    #[tokio::test]
    async fn notes_wait_goes_on_when_the_person_answers_in_kino() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("wait-stop");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Wait Test").await;
        svc.agent_state()
            .update(&pid, |draft| {
                draft
                    .stops
                    .push(json!({ "id": "C1", "kind": "rough", "status": "waiting",
                    "question": "", "askedAt": "", "rev": 1 }));
            })
            .await
            .expect("stop");
        let wait = json!({ "project": pid, "action": "wait", "id": "C1", "seconds": 0 });
        let waiting = svc
            .call(ToolVerb::Notes, wait.clone(), caller.clone())
            .await
            .expect("wait");
        assert_eq!(
            (waiting.data["status"].as_str(), waiting.next.as_deref()),
            (
                Some("waiting"),
                Some("notes {\"action\":\"wait\",\"id\":\"C1\"}")
            ),
            "{}",
            waiting.text
        );
        // The person clicks Approve in kino (the app's own process writes the answer).
        svc.agent_state()
            .update(&pid, |draft| {
                let on = stops::AnsweredOn {
                    doc: None,
                    rev: 1,
                    work: None,
                };
                let settings = kino_schema::DashboardSettings::default();
                stops::dashboard_answer(
                    draft,
                    &settings,
                    &on,
                    "C1",
                    stops::StopDecision::Approve,
                    None,
                )
                .expect("answer");
            })
            .await
            .expect("answered");
        let answered = svc.call(ToolVerb::Notes, wait, caller).await.expect("wait");
        assert_eq!(answered.data["status"], "approved");
        assert_eq!(
            answered.text,
            "[inbox] C1 rough approved by the person in kino. Go on.\nC1 was answered in kino (above)."
        );
    }

    #[tokio::test]
    async fn notes_plan_done_and_withdraw() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("plan-withdraw");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Plan Test").await;
        let plan = svc
            .call(
                ToolVerb::Notes,
                json!({ "project": pid, "action": "set_plan", "steps": "Brief, Build, Render" }),
                caller.clone(),
            )
            .await
            .expect("plan");
        assert_eq!(plan.text, "plan saved: 0/3 done \u{b7} now: Brief");
        let ticked = svc
            .call(
                ToolVerb::Notes,
                json!({ "project": pid, "action": "plan_done", "step": "build" }),
                caller.clone(),
            )
            .await
            .expect("plan_done");
        assert_eq!(ticked.text, "plan saved: 1/3 done \u{b7} now: Brief");

        svc.agent_state()
            .update(&pid, |draft| {
                crate::tries::create_try_round(
                    draft,
                    &json!({ "question": "Which length?", "options": ["15 s", "30 s"] }),
                )
            })
            .await
            .expect("state")
            .expect("ask");
        let withdraw = json!({ "project": pid, "action": "withdraw", "id": "t1" });
        let taken = svc
            .call(ToolVerb::Notes, withdraw.clone(), caller.clone())
            .await
            .expect("withdraw");
        assert_eq!(
            taken.text,
            "T1 withdrawn: the app no longer shows it, and a wait on it returns. No question waits in the app now."
        );
        let again = svc
            .call(ToolVerb::Notes, withdraw, caller)
            .await
            .expect("withdraw");
        assert_eq!(again.text, "question T1 is already withdrawn, not waiting.");
    }

    #[tokio::test]
    async fn notes_deck_deals_rerolls_and_swaps_and_publish_answers() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("notes-deck");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Deck Test").await;
        let notes = |input: Value| svc.call(ToolVerb::Notes, input, caller.clone());
        let dealt = notes(json!({ "project": pid, "action": "deck" }))
            .await
            .expect("deck");
        assert!(dealt.text.starts_with("deck (seed "), "{}", dealt.text);
        let state = svc.agent_state().read(&pid).await.expect("state");
        let deck = state.deck.expect("a dealt deck");
        assert!(deck["dealtAt"].is_string() && deck["swaps"] == json!([]));
        // Asked again, the same hand; a reroll deals the next one.
        let again = notes(json!({ "project": pid, "action": "deck" }))
            .await
            .expect("deck");
        assert_eq!(again.text, dealt.text);
        let rerolled = notes(json!({ "project": pid, "action": "deck", "reroll": true }))
            .await
            .expect("reroll");
        assert!(
            rerolled.text.starts_with(&format!(
                "dealt again (deal {}).",
                deck["reroll"].as_u64().unwrap_or(0) + 2
            )),
            "{}",
            rerolled.text
        );
        let hand = rerolled.data["deck"].clone();
        let out = hand["cards"][0]["tag"]
            .as_str()
            .expect("a card")
            .to_string();
        // The hand is dealt at random: swap in the first technique the swap rules accept
        // (a move may only replace the hand's set piece).
        let incoming = ["dissolve", "fade-black", "zoom-through", "whip-pan"]
            .into_iter()
            .chain(kino_quality::techniques::TECHNIQUES.iter().map(|t| t.tag))
            .find(|tag| {
                crate::deck_notes::dealt_move(tag).is_none()
                    && crate::deck_notes::swap_problem(
                        &hand,
                        &json!({ "out": out, "in": tag, "why": "too busy here" }),
                        &[],
                    )
                    .is_none()
            })
            .expect("a technique not in the hand");
        let swapped = notes(json!({ "project": pid, "action": "deck",
            "swap": { "out": out, "in": incoming, "why": "too busy here" } }))
        .await
        .expect("swap");
        assert!(
            swapped
                .text
                .starts_with(&format!("swapped {out} for {incoming}.")),
            "{}",
            swapped.text
        );
        let state = svc.agent_state().read(&pid).await.expect("state");
        let deck = state.deck.expect("deck");
        assert_eq!(deck["swaps"][0]["in"], json!(incoming));
        // status shows the saved deck in the line notes deck starts with.
        let status =
            |pid: String| svc.call(ToolVerb::Status, json!({ "project": pid }), caller.clone());
        let shown = status(pid.clone()).await.expect("status");
        let line = crate::deck_notes::deck_line(&deck);
        assert!(shown.text.lines().any(|one| one == line), "{}", shown.text);
        // Nobody is dealt a hand they did not ask for; once asked for, every status shows it.
        let fresh = create_sample_project(&svc, "Deck Status").await;
        let brief =
            json!({ "rev": 1, "confirmedRev": 1, "treatments": { "picked": { "index": 0 } } });
        svc.agent_state()
            .update(&fresh, |state| state.brief = Some(brief))
            .await
            .expect("brief");
        let none = status(fresh.clone()).await.expect("status");
        assert!(!none.text.contains("deck ("), "{}", none.text);
        notes(json!({ "project": fresh, "action": "deck" }))
            .await
            .expect("asked for a deck");
        let first = status(fresh.clone()).await.expect("status");
        assert!(first.data.get(crate::deck_notes::DEALT_KEY).is_none());
        let dealt_now = svc.agent_state().read(&fresh).await.expect("state");
        let dealt_now = dealt_now.deck.expect("the deck asked for");
        let line = crate::deck_notes::deck_line(&dealt_now);
        assert!(first.text.lines().any(|one| one == line), "{}", first.text);
        let second = status(fresh.clone()).await.expect("status");
        assert!(
            second.text.lines().any(|one| one == line),
            "{}",
            second.text
        );
        // A brief reads back with the deck its project asked for.
        let briefed = create_sample_project(&svc, "Deck Brief").await;
        let settled =
            json!({ "rev": 1, "confirmedRev": 1, "treatments": { "picked": { "index": 0 } } });
        svc.agent_state()
            .update(&briefed, |state| state.brief = Some(settled))
            .await
            .expect("brief");
        notes(json!({ "project": briefed, "action": "deck" }))
            .await
            .expect("asked for a deck");
        let read = notes(json!({ "project": briefed, "action": "brief" }))
            .await
            .expect("brief read");
        let kept = svc.agent_state().read(&briefed).await.expect("state");
        let kept = kept.deck.expect("the deck asked for");
        let line = crate::deck_notes::deck_line(&kept);
        assert!(read.text.lines().any(|one| one == line), "{}", read.text);
        assert_eq!(read.data["deck"]["line"], json!(line));
        // Labels saved after the deal deal again by themselves: the basis counts what each shows,
        // and every labeled reference counts in "seen in 1 of your 2 references".
        let label = |words: &str| json!([{ "at": 1.0, "kinds": ["overlay"], "words": words }]);
        let refs = json!({ "saved": ["yt:a", "yt:b", "yt:c"],
            "seen": { "yt:a": label("light leaks"), "yt:b": label("whip pan") } });
        svc.agent_state()
            .update(&fresh, |state| {
                state.extra.insert("references".into(), refs);
            })
            .await
            .expect("labels");
        status(fresh.clone()).await.expect("status");
        let relabeled = svc.agent_state().read(&fresh).await.expect("state");
        let relabeled = relabeled.deck.expect("deck");
        assert_eq!(relabeled["facts"]["labeledRefs"], 2, "{relabeled}");
        let basis = relabeled["basis"].as_str().unwrap_or("");
        // light leaks is not a card the deck deals; whip pan is.
        assert!(basis.contains(r#""seen":["whip-pan:1"]"#), "{basis}");
        let refused = notes(json!({ "project": pid, "action": "deck", "seed": 3 }))
            .await
            .expect_err("seed is not a deck field");
        assert_eq!(refused.code(), "bad_input");

        // publish reads, never writes: no found media here, the 3 common platforms.
        let published = notes(json!({ "project": pid, "action": "publish" }))
            .await
            .expect("publish");
        assert!(
            published
                .text
                .starts_with("Nothing in this video is found media"),
            "{}",
            published.text
        );
        assert_eq!(
            published.data["platforms"],
            json!(["youtube", "tiktok", "instagram"])
        );
        let named = notes(json!({ "project": pid, "action": "publish", "where": "tiktok" }))
            .await
            .expect("publish");
        assert!(
            named.text.contains("\nTikTok (vertical 9:16):\n"),
            "{}",
            named.text
        );
        let wrong = notes(json!({ "project": pid, "action": "publish", "where": "myspace" }))
            .await
            .expect_err("not a platform");
        assert_eq!(wrong.code(), "bad_input");
        // A found song with saved beats gets the library's nearest track as a ready swap.
        let song_id = "61-0001.wav";
        let song_record: kino_store::MediaRecord = serde_json::from_value(json!({
            "id": song_id, "src": format!("/api/media/{song_id}"), "name": "Song.wav",
            "mime": "audio/wav", "projectId": pid, "duration": 30.0,
            "credit": { "source": "youtube", "title": "Night Drive", "channel": "Some Band - Topic",
                "topic": true, "page": "https://example.com/v" },
        }))
        .expect("record");
        svc.media()
            .write_record(song_id, &song_record)
            .await
            .expect("record");
        let song_file = svc.media().media_path(song_id);
        std::fs::write(&song_file, b"RIFF").expect("song");
        let beats = json!({ "version": kino_audio_plan::beats::BEAT_ANALYSIS_VERSION,
            "beats": [0.5, 1.0], "bpm": 120.2 });
        std::fs::write(format!("{}.beats", song_file.display()), beats.to_string()).expect("beats");
        svc.call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "audio",
                "name": "Song", "properties": { "src": format!("/api/media/{song_id}") } }] }),
            caller.clone(),
        )
        .await
        .expect("song layer");
        let swapped = notes(json!({ "project": pid, "action": "publish", "where": "youtube" }))
            .await
            .expect("publish");
        assert!(
            swapped.text.contains("- song \"Night Drive\" -> ")
                && swapped.text.contains("(the song is about 120 bpm), CC BY")
                && swapped
                    .text
                    .contains("\n  project {\"action\":\"import\",\"file\":\"music:"),
            "{}",
            swapped.text
        );
    }

    #[tokio::test]
    async fn brief_and_board_diff_roundtrip() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("brief-board");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Board Test").await;

        // Brief patch & checklist omitting empty sections.
        let mut state = svc.agent_state().read(&pid).await.expect("read state");
        brief::apply_brief_patch(
            &mut state,
            &json!({ "fields": {
                "ask": "Make a 15 second product launch clip",
                "message": { "text": "Fast local motion engine", "by": "you", "quote": "product launch clip" },
                "length": "15s"
            } }),
            None,
            None,
        )
        .expect("apply brief");
        let rendered = brief::read_brief(&state);
        assert!(rendered.get("treatments").is_none());
        assert_eq!(rendered["length"]["seconds"], 15.0);
        let check = brief::brief_checklist(&state);
        assert_eq!(check["hasBrief"], true);

        // Storyboard freeze & diff (small 2-frame nudge = revision, >6 frames = lapse).
        let make_shot = |cue: f64| BoardShot {
            id: "sh1".to_string(),
            cue,
            dur: 2.0,
            pacing: BoardPacing::BeatCut,
            media: "clip.mp4".to_string(),
            in_point: BoardInPoint::Seconds(0.0),
            crop: BoardCrop::Keyword("whole".to_string()),
            subject: BoardSubject::None("none".to_string()),
            follow: BoardFollow::Steady,
            text: BoardText::None("none".to_string()),
            sound: BoardSound::None("none".to_string()),
            move_spec: None,
            why: "opening hook".to_string(),
            alts: Vec::new(),
            speed: None,
            lift: None,
            drop: None,
            extra: Default::default(),
        };
        let b1 = Board {
            rev: 1,
            music: "none".to_string(),
            calls: Vec::new(),
            open: Vec::new(),
            shots: vec![make_shot(0.0)],
            extra: Default::default(),
        };
        let b_nudge = Board {
            shots: vec![make_shot(2.0 / 30.0)],
            ..b1.clone()
        };
        let d_nudge = board::diff_boards(&b1, &b_nudge, 1920.0, 1080.0, &[]);
        assert!(d_nudge.lapse.is_empty());
        assert!(!d_nudge.revisions.is_empty());

        let b_lapse = Board {
            shots: vec![make_shot(1.0)],
            ..b1.clone()
        };
        let d_lapse = board::diff_boards(&b1, &b_lapse, 1920.0, 1080.0, &[]);
        assert!(!d_lapse.lapse.is_empty());

        // A board approval freezes the board shown; a later change within the tolerances is a
        // revision, past them it lapses the approval, and an undo back does not restore it.
        let entry = svc.store().get_project_readonly(&pid).await.expect("read");
        let mut doc = (*entry.expect("project").document).clone();
        doc.scenes[0].duration = 20.0;
        let with_board = |board: &Board| {
            let mut doc = doc.clone();
            doc.board = Some(board.clone());
            doc
        };
        let (doc1, doc_nudge, doc_lapse) =
            (with_board(&b1), with_board(&b_nudge), with_board(&b_lapse));
        let mut state = kino_store::AgentState::default();
        state.stops.push(json!({ "id": "C1", "kind": "board", "status": "approved", "rev": 5, "readAs": "approve", "via": "chat", "answer": "looks good" }));
        board::record_board_answer(&mut state, &doc1, "C1", "approve", "chat");
        assert_eq!(state.boards.len(), 1);
        assert_eq!(state.boards[0]["stop"], "C1");
        assert_eq!(state.boards[0]["by"], "chat");
        assert_eq!(state.boards[0]["read_as"], "approve");
        assert_eq!(state.boards[0]["rev"], 5);
        assert_eq!(board::settle_board(&mut state, &doc1, &doc1, 6), None);
        let nudged = board::settle_board(&mut state, &doc1, &doc_nudge, 6).expect("revised");
        assert_eq!(nudged["approval"], "C1");
        assert!(
            nudged.get("next").is_none() && !nudged["revisions"].as_array().unwrap().is_empty()
        );
        let lapsed = board::settle_board(&mut state, &doc_nudge, &doc_lapse, 7).expect("lapsed");
        assert_eq!(
            lapsed["next"],
            "C1 approved the board as it was; this change lapses that approval: ask again (notes checkpoint {id:\"board\"}); kino lists only the changed shots."
        );
        let back = board::settle_board(&mut state, &doc_lapse, &doc1, 8).expect("back");
        assert_eq!(
            back["lapsed"],
            json!(["changed, then changed back to what you approved"])
        );
        assert!(
            back["next"]
                .as_str()
                .unwrap()
                .contains("that approval has lapsed")
        );
        assert_eq!(state.boards[0]["lapsed"]["rev"], 7);
        assert_eq!(
            board::board_open_words(&state).as_deref(),
            Some("board (C1 changed since approved)")
        );
        // The shots a reply names: places after "shot(s)", ranges, lists, ids and the ends; a
        // length or a count is not a shot.
        let ids: Vec<String> = ["S1", "S2", "S3", "S4", "S5"].map(String::from).to_vec();
        let named = |words: &str| board::named_shots(words, &ids);
        assert_eq!(
            named("shots 2-4 feel slow, trim shot 5 to 2 s"),
            ["S2", "S3", "S4", "S5"]
        );
        assert_eq!(named("the last shot and s1 at 30fps"), ["S1", "S5"]);
        assert!(named("make the shots 2 seconds longer").is_empty());
        assert_eq!(
            board::named_words(&named("shots 1 to 4"), &ids),
            "shots 1, 2, 3, and 1 more"
        );
        assert_eq!(board::named_words(&named("shot 3"), &ids), "shot 3");
        board::record_board_answer(&mut state, &doc_lapse, "C1", "redo", "chat");
        assert_eq!(state.extra["boardAnswered"]["stop"], "C1");

        // A waiting round settles: moved work lapses it, a video under the skip length has no
        // such stop, and the settings or the brief's controls allow it (a board then freezes).
        let mut settings = kino_schema::DashboardSettings::default();
        let waiting = |id: &str, kind: &str| json!({ "id": id, "kind": kind, "status": "waiting", "rev": 3, "workPrint": "w1" });
        state.stops.push(waiting("C2", "rough"));
        assert_eq!(
            stops::settle_waiting(&mut state, &settings, Some(&doc1), 4, Some("w1")),
            None
        );
        settings.approvals.insert(
            "checkpoint-rough".to_string(),
            kino_schema::ApprovalPolicy::Allow,
        );
        let allowed = stops::settle_waiting(&mut state, &settings, Some(&doc1), 4, Some("w1"))
            .expect("allowed");
        assert_eq!(
            (&allowed["status"], &allowed["allowedBy"]),
            (&json!("allowed"), &json!("settings"))
        );
        state.stops.push(waiting("C3", "board"));
        let moved = stops::settle_waiting(&mut state, &settings, Some(&doc1), 4, Some("w2"))
            .expect("moved");
        assert_eq!(
            (&moved["status"], &moved["lapsedRev"]),
            (&json!("lapsed"), &json!(4))
        );
        state.stops.push(waiting("C4", "board"));
        let mut short = doc1.clone();
        short.scenes[0].duration = 5.0;
        let skipped = stops::settle_waiting(&mut state, &settings, Some(&short), 3, Some("w1"))
            .expect("skipped");
        assert_eq!(skipped["lapsedFor"], "under 8 s");
        state.brief =
            Some(json!({ "controls": { "stops": { "board": "go" }, "quote": "no need to ask" } }));
        state.stops.push(waiting("C5", "board"));
        let go = stops::settle_waiting(&mut state, &settings, Some(&doc1), 3, Some("w1"))
            .expect("controls");
        assert_eq!(go["allowedBy"], "controls");
        assert_eq!(
            state.inbox.last().unwrap()["text"],
            "C5 board goes on: the brief's controls say go (\"no need to ask\")."
        );
        assert_eq!(state.boards.last().unwrap()["stop"], "C5");
        assert_eq!(state.boards.last().unwrap()["by"], "settings");

        // Auto mode lets a stop go on and says so. A stop the brief sets to ask still waits, and
        // so does one with a choice only the person can make.
        let auto = kino_schema::DashboardSettings {
            approval_mode: kino_schema::ApprovalMode::Auto,
            ..Default::default()
        };
        state.brief = Some(json!({ "controls": { "stops": { "rough": "ask" } } }));
        state.stops.push(waiting("C6", "rough"));
        let settle = |state: &mut kino_store::AgentState| {
            stops::settle_waiting(state, &auto, Some(&doc1), 3, Some("w1"))
        };
        assert_eq!(settle(&mut state), None);
        assert!(!stops::goes_on_alone(&state, &auto, "rough"));
        state.brief = Some(json!({ "treatments": { "list": [{ "idea": "a" }] } }));
        assert_eq!(settle(&mut state), None);
        assert!(!stops::goes_on_alone(&state, &auto, "rough"));
        state.brief = Some(json!({}));
        let by_auto = settle(&mut state).expect("auto");
        assert_eq!(by_auto["allowedBy"], "auto");
        assert!(stop_answer::how_passed(&by_auto).starts_with("allowed by Auto mode"));
        assert!(order::round_passed(&state, &by_auto));
        assert!(stops::goes_on_alone(&state, &auto, "rough"));
        state.stops.push(waiting("C7", "board"));
        settle(&mut state).expect("auto board");
        assert_eq!(state.boards.last().unwrap()["by"], "auto");
        // Changed after that, it asks again with every shot: the person approved none of them.
        let lapsed = board::settle_board(&mut state, &doc1, &doc_lapse, 9).expect("lapsed");
        assert_eq!(
            lapsed["next"],
            "C7 (allowed by Auto mode) no longer covers the board: ask again (notes checkpoint {id:\"board\"})."
        );
        assert!(state.boards.last().unwrap()["lapsed"].is_object());
        assert_eq!(board_ask::lapsed_changes(&state, &doc_lapse), None);
        // The person's own answer wins over Auto mode: their redo is recorded.
        let mut asked = waiting("C8", "rough");
        asked["question"] = json!("Approve the rough cut?");
        asked["askedAt"] = json!("2026-12-22T00:00:00Z");
        state.stops.push(asked);
        let on = stops::AnsweredOn {
            doc: Some(&doc1),
            rev: 3,
            work: Some("w1"),
        };
        let no = stops::StopDecision::Reject;
        stops::dashboard_answer(&mut state, &auto, &on, "C8", no, Some("warmer")).expect("redo");
        assert_eq!(state.stops.last().unwrap()["status"], "rejected");

        // The storyboard checkpoint (boardCheckpoint) asks the person with the board's shots; a
        // re-ask after a redo says which named shots changed, changed unasked or were missed.
        let settings = kino_schema::DashboardSettings::default();
        let shot = |id: &str, cue: f64, dur: f64| BoardShot {
            id: id.to_string(),
            cue,
            dur,
            ..make_shot(0.0)
        };
        let board_a = Board {
            shots: vec![
                shot("S1", 0.0, 5.0),
                shot("S2", 5.0, 7.0),
                shot("S3", 12.0, 8.0),
            ],
            ..b1.clone()
        };
        let doc_a = with_board(&board_a);
        let mut state = kino_store::AgentState {
            brief: Some(
                json!({ "fields": { "message": { "text": "Fast local motion engine" }, "never": { "text": "no glow", "by": "agent" } } }),
            ),
            ..Default::default()
        };
        let nothing = Value::Null;
        let given = board_ask::Given {
            all: false,
            fresh: None,
            words: &nothing,
            sound_files: false,
            client: None,
            waived: "3 waived (crop_no_subject 2, held_static all)",
            heard: "Lines: your clips say 1 line; none is heard (L2.3 \"hi\").",
            names: &Default::default(),
            // 2 of 3 footage files are portrait: the 16:9 frame is asked about.
            footage: &[(1080.0, 1920.0), (720.0, 1280.0), (1920.0, 1080.0)],
            style_frame: None,
        };
        let step = |state: &mut kino_store::AgentState, doc: &Document, rev: u64| {
            board_ask::checkpoint_step(state, &settings, doc, rev, "w", &given)
        };
        let refused = step(&mut state, &doc, 8).err().expect("no board");
        assert_eq!(refused.code, "board_first");
        // No designed move on the hook or the payoff: refused with the moves that fit them.
        let refused = step(&mut state, &doc_a, 9).err().expect("no key move");
        assert_eq!(
            (refused.code.as_str(), refused.message.as_str()),
            (
                "move_needed",
                "board refused: no designed move on the hook or payoff (shots 1, 3). Give one of shots 1, 3 a move of its own {kind:\"drawn\", own:\"<what happens, made of what>\"} (built as a GPU program), or a designed one {kind, name, ref} (library {topic:\"moves\"}), then ask again; every other shot can stay a plain cut (move {none:\"cut\"}). A film meant to be plain says why on one of them instead (move {none:\"<3 words or more>\"}). Fits: shot 1 (hook, footage): camera window-punch-in (phone-film@3.13) or camera frame reframe (agent-launch@11.25); shot 3 (payoff, last shot): type logo-settle as a quiet end (agent-launch@50.4) or transition whip (calendar-launch@19.95)."
            )
        );
        // A written reason to stay plain is a choice made, as a documentary makes it.
        let mut quiet = board_a.shots.clone();
        quiet[0].move_spec = Some(kino_schema::BoardMove::Plain {
            none: "quiet documentary, plain cuts".into(),
        });
        assert!(crate::move_picks::moves_needed(&quiet, &Default::default(), None).is_none());
        let mut board_a = board_a;
        board_a.shots[0].move_spec = Some(kino_schema::BoardMove::Designed {
            kind: kino_schema::BoardMoveKind::Camera,
            name: "frame".to_string(),
            reference: "agent-launch@11.25".to_string(),
            planned: None,
        });
        let doc_a = with_board(&board_a);
        let asked = step(&mut state, &doc_a, 9)
            .map_err(|refused| refused.message)
            .expect("asked");
        let ask = asked.data["ask"].as_str().unwrap().to_string();
        let width = doc_a.scenes[0].width;
        assert!(
            asked
                .text
                .starts_with("waiting_for_you C1 board \u{b7} rev 9\nask:\n")
        );
        assert!(ask.starts_with(&format!(
            "The storyboard is ready (C1): 3 shots, 20 s, {width}\u{d7}"
        )));
        assert!(ask.contains(
            "\nShape: 16:9 (1280x720) is my guess; your footage is 9:16 (2 of 3). Name a shape or a place to keep 16:9; any other reply makes it 9:16 like the footage.\n3 waived (crop_no_subject 2, held_static all)\nLines: your clips say 1 line; none is heard (L2.3 \"hi\").\nBrief: Fast local motion engine\n"
        ));
        assert_eq!(
            state.stops[0]["shape"],
            json!({ "scene": "16:9", "footage": "9:16", "size": [720, 1280] })
        );
        assert!(ask.contains("\nBans I guessed (which are yours?): never: no glow\n"));
        assert!(ask.contains("\nShot 2, 5\u{2013}12 s: no subject marked; no text.\n"));
        assert!(ask.ends_with(
            "No sound effects. Send me sound files, or say so and I add a few from kino's library."
        ));
        assert_eq!(state.stops[0]["question"], ask.as_str());
        assert_eq!(state.stops[0]["shown"], json!(["S1", "S2", "S3"]));
        // Asked again while it waits: the same ask, nothing new.
        let again = step(&mut state, &doc_a, 9)
            .map_err(|refused| refused.message)
            .expect("waits");
        assert_eq!(
            (again.data["ask"].as_str(), state.stops.len()),
            (Some(ask.as_str()), 1)
        );
        // Asked again with a style frame drawn: the round keeps it, and the answer says it goes
        // with the ask.
        let frame = json!({ "shot": "S1", "type": "all caps, heavy sans", "text": "FAST",
            "family": "Inter", "weight": 800, "size": null, "fill": "#ffffff", "y": 50 });
        let framed = board_ask::Given {
            style_frame: Some(&frame),
            ..given
        };
        let shown = board_ask::checkpoint_step(&mut state, &settings, &doc_a, 9, "w", &framed)
            .map_err(|refused| refused.message)
            .expect("waits");
        assert_eq!(state.stops[0]["styleFrame"], frame);
        assert_eq!(
            shown.data["styleFrame"],
            json!({ "shot": "S1", "type": "all caps, heavy sans" })
        );
        assert!(shown.text.contains(&format!(
            "{ask}\nstyle frame (all caps, heavy sans): attached; send it with the ask, no question about it.\nstep: "
        )));
        // A redo naming shots 2 and 3; then shot 2 changes as asked, shot 1 without being asked.
        state.stops[0]["status"] = json!("rejected");
        state.stops[0]["readAs"] = json!("redo");
        state.stops[0]["named"] = json!(["S2", "S3"]);
        board::record_board_answer(&mut state, &doc_a, "C1", "redo", "chat");
        let mut board_b = board_a.clone();
        board_b.shots[0].pacing = BoardPacing::Free;
        board_b.shots[1].in_point = BoardInPoint::Seconds(3.0);
        let doc_b = with_board(&board_b);
        let reasked = step(&mut state, &doc_b, 10)
            .map_err(|refused| refused.message)
            .expect("asked again");
        let ask = reasked.data["ask"].as_str().unwrap();
        assert!(ask.contains(
            "\nChanged as you asked in C1: shot 2.\nChanged without being asked: shot 1 (pacing).\nNamed but not changed: shot 3.\n"
        ));
        assert!(reasked.text.starts_with("waiting_for_you C2 board"));
        assert_eq!(state.stops[1]["redone"]["missed"], json!(["S3"]));
        // Approved: asking again says the board passed.
        state.stops[1]["status"] = json!("approved");
        state.stops[1]["readAs"] = json!("approve");
        board::record_board_answer(&mut state, &doc_b, "C2", "approve", "chat");
        let passed = step(&mut state, &doc_b, 10)
            .map_err(|refused| refused.message)
            .expect("passed");
        assert!(
            passed.text.starts_with("C2 board passed at rev 10 ("),
            "{}",
            passed.text
        );
        assert!(passed.text.ends_with("; nothing changed since. Go on."));

        // Saving the about line searches titles for it (findOrigin) and keeps what the subject is
        // known for as state.origin, in the call's bookkeeping write; the same quote is not
        // searched again.
        use std::os::unix::fs::PermissionsExt;
        let ws = TempWorkspace::new("brief-origin");
        let rows = (0..7)
            .map(|k| {
                let title = if k < 5 { "Keeper lantern" } else { "keeper storm" };
                format!(
                    "{{\"id\":\"vidAAAAAAA{k}\",\"title\":\"{title} {k}\",\"duration\":60,\"view_count\":{}}}\n",
                    900 - k * 100
                )
            })
            .collect::<String>();
        let results = ws.dir.join("results.jsonl");
        std::fs::write(&results, rows).expect("results");
        let log = ws.dir.join("yt-dlp.log");
        let stub = ws.dir.join("yt-dlp");
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\ncat '{}'\n",
            log.display(),
            results.display()
        );
        std::fs::write(&stub, script).expect("stub");
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let mut cfg = ServiceConfig::new(&ws.dir);
        cfg.ytdlp = Some(stub);
        let svc = AgentService::open(cfg).expect("open AgentService");
        let pid = create_sample_project(&svc, "Origin").await;
        let about = json!({ "project": pid, "action": "brief", "fields": {
            "ask": "Make an edit of the keeper for my phone",
            "about": { "text": "the keeper", "by": "you", "quote": "keeper" } } });
        let caller = CallerContext::for_channel("test");
        let saved = Box::pin(svc.call(ToolVerb::Notes, about.clone(), caller.clone()))
            .await
            .expect("brief");
        assert!(saved.ok, "{}", saved.text);
        assert!(saved.data.get(crate::origin::ORIGIN_KEY).is_none());
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(state.extra["origin"]["query"], "keeper");
        assert_eq!(
            state.extra["origin"]["words"],
            json!([{ "word": "lantern", "count": 5, "of": 7 }])
        );
        assert_eq!(state.extra["origin"]["top"][0]["views"], 900);
        let again = Box::pin(svc.call(ToolVerb::Notes, about, caller))
            .await
            .expect("brief again");
        assert!(again.ok, "{}", again.text);
        let asked = std::fs::read_to_string(&log).expect("log");
        assert_eq!(asked.matches("ytsearch20:keeper").count(), 1, "{asked}");
    }

    #[tokio::test]
    async fn all_ten_verbs_dispatch_cleanly() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("all-ten");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");

        // 1. project (new)
        let proj = svc
            .call(
                ToolVerb::Project,
                json!({ "action": "new", "name": "Ten Verb Demo" }),
                caller.clone(),
            )
            .await
            .expect("project new");
        assert!(proj.ok);
        let pid = proj.data["project"]
            .as_str()
            .or_else(|| proj.data["project"]["id"].as_str())
            .or_else(|| proj.data["id"].as_str())
            .expect("project id")
            .to_string();

        // 2. status
        let st = svc
            .call(ToolVerb::Status, json!({ "project": pid }), caller.clone())
            .await
            .expect("status");
        assert!(st.ok);

        // 3. edit
        let ed = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Box", "width": 120, "height": 80 }] }),
                caller.clone(),
            )
            .await
            .expect("edit");
        assert!(ed.ok);

        // 4. inspect
        let ins = svc
            .call(ToolVerb::Inspect, json!({ "project": pid }), caller.clone())
            .await
            .expect("inspect");
        assert!(ins.ok);

        // 5. check
        let chk = svc
            .call(ToolVerb::Check, json!({ "project": pid }), caller.clone())
            .await
            .expect("check");
        assert!(chk.ok);

        // 6. notes (add + list)
        let nt = svc
            .call(
                ToolVerb::Notes,
                json!({ "project": pid, "action": "add", "text": "Tighten intro timing" }),
                caller.clone(),
            )
            .await
            .expect("notes add");
        assert!(nt.ok);

        // 7. library (summary + looks)
        let lib = svc
            .call(
                ToolVerb::Library,
                json!({ "topic": "summary" }),
                caller.clone(),
            )
            .await
            .expect("library");
        assert!(lib.ok);

        // 8. history (list)
        let hist = svc
            .call(
                ToolVerb::History,
                json!({ "project": pid, "action": "list" }),
                caller.clone(),
            )
            .await
            .expect("history");
        assert!(hist.ok);

        // 9. render (list)
        let rnd = svc
            .call(
                ToolVerb::Render,
                json!({ "project": pid, "action": "list" }),
                caller.clone(),
            )
            .await
            .expect("render list");
        assert!(rnd.ok);

        // 10. look (bounds / palette or frame; if headless without GPU, clean error or ok)
        let lk = svc
            .call(
                ToolVerb::Look,
                json!({ "project": pid, "mode": "palette" }),
                caller,
            )
            .await;
        match lk {
            Ok(answer) => {
                let image = &answer.data["images"][0];
                assert_eq!(image["mime"], "image/jpeg");
                assert!(
                    image["data"]
                        .as_str()
                        .is_some_and(|d| d.starts_with("/9j/"))
                );
            }
            Err(error) => assert!(matches!(error, AgentError::Render(_)), "{error}"),
        }

        // The videos page asks for one small picture per video: kept on disk per revision, so
        // the second ask returns the same file without rendering again.
        match look::list_poster(&svc, &pid).await {
            Ok(Some(path)) => {
                assert!(path.starts_with(ws.dir.join("cache").join("posters")));
                assert!(std::fs::metadata(&path).is_ok_and(|m| m.len() > 0));
                let again = look::list_poster(&svc, &pid).await.expect("kept poster");
                assert_eq!(again, Some(path));
            }
            Ok(None) | Err(AgentError::Render(_)) => {}
            Err(err) => panic!("list poster: {err}"),
        }
    }

    /// A YouTube reference is downloaded once with yt-dlp (here a stub that copies a local clip)
    /// and studied like a file on this Mac: strips, then measure and borrow_rhythm work on it.
    /// Without yt-dlp the save and measure say how to install it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_youtube_reference_is_downloaded_once_and_studied() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("yt-ref");
        let stub = ws.dir.join("bin").join("yt-dlp");
        let mut cfg = ServiceConfig::new(&ws.dir);
        cfg.ytdlp = Some(stub.clone());
        let svc = AgentService::open(cfg).expect("open AgentService");
        let pid = create_sample_project(&svc, "Refs").await;
        let call = async |verb, mut input: serde_json::Value| {
            input["project"] = json!(pid);
            svc.call(verb, input, CallerContext::for_channel("test"))
                .await
        };
        let id = "yt:dQw4w9WgXcQ";
        let take = "pacing: one hard cut at the middle";
        let save = json!({ "topic": "inspire", "name": format!("save {id}"), "take": take });
        let measure = json!({ "topic": "inspire", "name": format!("measure {id}") });
        let borrow = json!({ "ops": [{ "op": "borrow_rhythm", "ref": id }] });
        let missing = call(ToolVerb::Library, save.clone()).await.expect("save");
        assert!(
            !missing.ok
                && missing
                    .text
                    .contains("was not saved, kino has no frame of it (yt-dlp is not installed"),
            "{}",
            missing.text
        );
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert!(crate::references::saved_refs(&state).saved.is_empty());
        let refused = call(ToolVerb::Library, measure.clone()).await.unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("Install it (brew install yt-dlp)"),
            "{refused}"
        );
        let unmeasured = call(ToolVerb::Edit, borrow.clone()).await.expect("edit");
        assert!(
            !unmeasured.ok && unmeasured.text.contains("name:\"measure yt:dQw4w9WgXcQ\"}"),
            "{}",
            unmeasured.text
        );

        let clip = ws.dir.join("two-shots.mp4");
        // The red shot says FILE in black blocks (this FFmpeg has no font to draw text with).
        let letters = [
            (50, 60, 10, 60),
            (50, 60, 35, 10),
            (50, 85, 27, 10),
            (100, 60, 10, 60),
            (125, 60, 10, 60),
            (125, 110, 35, 10),
            (175, 60, 10, 60),
            (175, 60, 35, 10),
            (175, 85, 27, 10),
            (175, 110, 35, 10),
        ]
        .map(|(x, y, w, h)| format!("drawbox={x}:{y}:{w}:{h}:black:fill"))
        .join(",");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg("color=c=red:s=320x180:d=0.9:r=24")
            .args(["-f", "lavfi", "-i", "color=c=blue:s=320x180:d=0.9:r=24"])
            .arg("-filter_complex")
            .arg(format!("[0]{letters}[a];[a][1]concat=n=2:v=1"))
            .args(["-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status();
        if !made.is_ok_and(|status| status.success()) {
            return; // No ffmpeg on this machine.
        }
        let log = ws.dir.join("yt-dlp.log");
        std::fs::create_dir_all(ws.dir.join("bin")).expect("bin");
        // A page read (--dump-json) prints the video's metadata with its most replayed graph: a
        // 200 s video, flat at 0.2, high at the start and topping at 0.9 at 102-108 s.
        let heatmap: Vec<Value> = (0..100)
            .map(|i| {
                let value = match i {
                    0 => 1.0,
                    1 => 0.6,
                    50..=54 => [0.5, 0.7, 0.9, 0.7, 0.5][i - 50],
                    _ => 0.2,
                };
                json!({ "start_time": i as f64 * 2.0, "end_time": (i + 1) as f64 * 2.0, "value": value })
            })
            .collect();
        let page = ws.dir.join("page.json");
        let described = json!({ "id": "dQw4w9WgXcQ", "title": "Never", "channel": "Rick", "duration": 200.0, "heatmap": heatmap });
        std::fs::write(&page, described.to_string()).expect("page");
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in *--no-simulate*) ;; *) echo page >> '{log}'; cat '{}'; exit 0;; esac\necho run >> '{log}'\nprev=''\nfor a in \"$@\"; do\n  if [ \"$prev\" = -o ]; then out=\"$a\"; fi\n  prev=\"$a\"\ndone\ncp '{}' \"$(dirname \"$out\")/clip.mp4\"\ncat '{}'\n",
            page.display(),
            clip.display(),
            page.display(),
            log = log.display(),
        );
        std::fs::write(&stub, script).expect("stub");
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let saved = call(ToolVerb::Library, save).await.expect("save");
        assert!(saved.data["strips"].as_u64() >= Some(1), "{}", saved.text);
        assert!(ws.dir.join("inspire/clips/dQw4w9WgXcQ.mp4").is_file());
        // No search found it first, so its name and maker come from its page.
        let named = crate::references::read_record(&ws.dir, id).expect("record");
        assert_eq!((&*named.title, &*named.channel), ("Never", "Rick"));
        // The scan keeps its dark share (darkShare): the blue half is dark, the red half is not.
        let look = crate::references::read_record(&ws.dir, id).and_then(|r| r.look);
        let dark = look.and_then(|look| look.dark_share).expect("dark share");
        assert!((0.4..=0.6).contains(&dark), "{dark}");
        // Vision read the text on 4 frames a second (fingerprint.text): FILE on the 4 red
        // samples of 8, one line in place ("whole"), 1 entrance over 1.8 s. Without the helper
        // the text is null and vision.text says why.
        let print = crate::references::read_record(&ws.dir, id).and_then(|r| r.fingerprint);
        let print = print.expect("fingerprint");
        let helper = crate::ref_text::text_helper(None);
        match (&print.text, helper) {
            (Some(text), Ok(_)) => {
                let read = (
                    text.share,
                    text.counts.whole,
                    text.per_second,
                    print.seconds,
                );
                assert_eq!(read, (0.5, 1, 4.4, 1.8), "{print:?}");
                let rate = print.entrances_per_10s().expect("rate");
                assert!((rate - 10.0 / 1.8).abs() < 1e-9, "{rate}");
            }
            (None, Err(why)) => {
                eprintln!("skipping the text read: {why}");
                assert_eq!(print.vision["text"], json!(why));
            }
            (text, helper) => panic!("text {text:?} with helper {helper:?}"),
        }
        let again = call(ToolVerb::Library, measure).await.expect("measure");
        assert!(
            again.text.starts_with("Measured yt:dQw4w9WgXcQ again: "),
            "{}",
            again.text
        );
        let runs = std::fs::read_to_string(&log).expect("log");
        let downloads = runs.lines().filter(|l| *l == "run").count();
        assert_eq!(downloads, 1, "downloaded once");
        let lent = call(ToolVerb::Edit, borrow).await.expect("edit");
        assert!(
            lent.ok && lent.text.contains("borrow_rhythm from yt:dQw4w9WgXcQ"),
            "{}",
            lent.text
        );

        // A record studied before text was kept, whose kept copy was deleted: a full check's later
        // measure downloads it again and reads its text, once.
        let mut old = crate::references::read_record(&ws.dir, id).expect("record");
        old.fingerprint = None;
        crate::references::write_record(&ws.dir, &old).expect("old record");
        std::fs::remove_file(ws.dir.join("inspire/clips/dQw4w9WgXcQ.mp4")).expect("delete copy");
        let state = svc.agent_state().read(&pid).await.expect("state");
        let later = crate::ref_heard::Later {
            listen: true,
            ytdlp: Some(stub.clone()),
            repo_root: None,
        };
        crate::ref_heard::measure_later(&ws.dir, &state, &later);
        assert!(crate::ref_heard::is_pending(id));
        crate::ref_heard::measure_later(&ws.dir, &state, &later);
        for _ in 0..600 {
            if !crate::ref_heard::is_pending(id) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let kept = crate::references::read_record(&ws.dir, id).expect("record");
        assert!(kept.fingerprint.is_some() && !crate::ref_heard::is_pending(id));
        assert!(ws.dir.join("inspire/clips/dQw4w9WgXcQ.mp4").is_file());
        let runs = std::fs::read_to_string(&log).expect("log");
        assert_eq!(runs.lines().filter(|l| *l == "run").count(), 2);

        // A read of the reference asks once for its most replayed graph and prints its humps
        // beside what kino measured (the first 1.8 s).
        let cached = json!([{ "id": id, "title": "Never", "maker": "Rick", "duration": 212.0, "source": "youtube" }]);
        std::fs::write(ws.dir.join("inspire/refs.json"), cached.to_string()).expect("cache");
        let read = json!({ "topic": "inspire", "name": id });
        for _ in 0..2 {
            let view = call(ToolVerb::Library, read.clone()).await.expect("read");
            let lines: Vec<&str> = view.text.lines().collect();
            assert!(lines.len() >= 3, "{}", view.text);
            assert!(
                view.text.contains("dna yt:dQw4w9WgXcQ"),
                "expected compact RefDna readout in {}",
                view.text
            );
            assert_eq!(
                lines[1],
                "most replayed (viewers' public graph, 100 parts of 2 s, graph median 0.2, a hump rises 0.1 over it (a starting guess), it spans 200 s, the video 212 s): 102-108 s top 0.9 (past the 1.8 s kino measured) · at the start, apart: 0-2 s top 1 (kino measured 0-1.8 s of it: 2 shots, median 0.92 s)"
            );
            assert!(lines[2].starts_with("each video's graph is scaled to itself"));
            assert!(view.data["ref"].get("replay").is_none());
        }
        let runs = std::fs::read_to_string(&log).expect("log");
        assert_eq!(
            runs.lines().filter(|l| *l == "page").count(),
            1,
            "the downloads say the name; the graph is asked once"
        );
        let entry = &crate::inspire::list_cached_refs(&ws.dir)[0];
        assert!(entry["replayAt"].is_string() && entry["replay"]["values"].as_array().is_some());

        // One call saves two references, each with its own plain-word take.
        let two = json!({ "topic": "inspire", "name": format!("save {id} yt:aqz-KE-bpKQ"),
            "take": "hard cut in the middle | big block letters" });
        let both = call(ToolVerb::Library, two).await.expect("two");
        assert!(both.ok, "{}", both.text);
        let state = svc.agent_state().read(&pid).await.expect("state");
        let kept = crate::references::saved_refs(&state);
        assert_eq!(kept.saved, [id, "yt:aqz-KE-bpKQ"]);
        assert!(kept.takes["yt:aqz-KE-bpKQ"].ends_with("big block letters"));
        // The plain list names what this video saved, each with its maker.
        let list = call(ToolVerb::Library, json!({ "topic": "inspire" }))
            .await
            .expect("list");
        let saved = list.text.split("saved for this video:").nth(1);
        let saved = saved.unwrap_or_default().lines().skip(1).take(2);
        assert!(
            saved.clone().count() == 2 && saved.clone().all(|line| line.contains("\" by ")),
            "{}",
            list.text
        );
    }

    /// inspire {kind:"sounds"} asks yt-dlp (a stub here) for 20 "<words> sound effect" results,
    /// keeps those of 60 s or less that are not junk, measures each (its sounding stretch, 64-bar
    /// shape and a kept preview), and project import source:"yt:<id>" brings the preview in with
    /// its credit. A bad kind and an offline search are refused.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_inspire_sounds_search_measures_and_imports_a_youtube_sound() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("yt-sounds");
        std::fs::create_dir_all(ws.dir.join("bin")).expect("bin");
        let wav = ws.dir.join("knock.wav");
        // 0.3 s of silence, a 0.5 s tone, 0.4 s of silence.
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=f=440:d=0.5:sample_rate=22050",
            ])
            .args(["-af", "adelay=300,apad=pad_dur=0.4", "-ac", "1"])
            .arg(&wav)
            .status();
        if !made.is_ok_and(|status| status.success()) {
            return; // No ffmpeg on this machine.
        }
        let line = |id: &str, title: &str, seconds: u32| {
            json!({ "id": id, "title": title, "channel": "Foley Pro", "duration": seconds,
                "url": format!("https://www.youtube.com/watch?v={id}"), "view_count": 12345 })
            .to_string()
        };
        let found = [
            line("knock000001", "Door knock", 2),
            line("knock000002", "Knock loop", 30),
            line("knock000003", "Door knock long take", 120),
            line("knock000004", "Top 10 knock sounds", 3),
        ];
        let results = ws.dir.join("results.jsonl");
        std::fs::write(&results, found.join("\n")).expect("results");
        let log = ws.dir.join("yt-dlp.log");
        let stub = ws.dir.join("bin").join("yt-dlp");
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> '{log}'\nfor a in \"$@\"; do\n  if [ \"$a\" = --flat-playlist ]; then cat '{}'; exit 0; fi\ndone\nprev=''\nfor a in \"$@\"; do\n  if [ \"$prev\" = -o ]; then out=\"$a\"; fi\n  prev=\"$a\"\ndone\ncp '{}' \"$(dirname \"$out\")/sound.wav\"\n",
            results.display(),
            wav.display(),
            log = log.display(),
        );
        std::fs::write(&stub, script).expect("stub");
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let mut cfg = ServiceConfig::new(&ws.dir);
        cfg.ytdlp = Some(stub);
        let svc = AgentService::open(cfg).expect("open AgentService");
        let pid = create_sample_project(&svc, "Sounds").await;
        let call = async |verb, mut input: serde_json::Value| {
            input["project"] = json!(pid);
            svc.call(verb, input, CallerContext::for_channel("test"))
                .await
        };
        let bad = json!({ "topic": "inspire", "search": "door knock", "kind": "music" });
        let refused = call(ToolVerb::Library, bad).await.unwrap_err();
        assert!(
            refused
                .to_string()
                .ends_with("\"sounds\" (sound effects, 60 s or less), not \"music\"."),
            "{refused}"
        );
        let search = json!({ "topic": "inspire", "search": "door knock", "kind": "sounds" });
        let listed = call(ToolVerb::Library, search).await.expect("search");
        let head = "inspire sounds \"door knock\": 1 sound effect on YouTube (60 s or less).";
        assert!(listed.text.starts_with(head), "{}", listed.text);
        assert!(
            listed.text.contains("\n1) yt:knock000001 \"Door knock\" ")
                && listed.text.contains(" · Foley Pro\n")
                && !listed.text.contains("knock000002")
                && !listed.text.contains("knock000004"),
            "{}",
            listed.text
        );
        assert_eq!(
            (&listed.data["search"], &listed.data["kind"]),
            (&json!(1), &json!("sounds"))
        );
        let asked = std::fs::read_to_string(&log).expect("log");
        assert!(
            asked.contains("ytsearch20:door knock sound effect"),
            "{asked}"
        );

        let name = json!({ "topic": "inspire", "name": "yt:knock000001" });
        let read = call(ToolVerb::Library, name).await.expect("read");
        let sound = &read.data["ref"]["sound"];
        let (start, length) = (sound["start"].as_f64(), sound["length"].as_f64());
        assert!(
            start.is_some_and(|s| (0.28..=0.32).contains(&s))
                && length.is_some_and(|l| (0.48..=0.52).contains(&l))
                && sound["peaks"].as_array().map(Vec::len) == Some(64),
            "{}",
            read.text
        );
        assert!(
            read.text.contains("\nshape (64 bars, loudest 9): ")
                && read
                    .text
                    .contains("import: project {action:\"import\", source:\"yt:knock000001\"}"),
            "{}",
            read.text
        );
        assert!(ws.dir.join("inspire/sounds/knock000001.m4a").is_file());
        let ranked = json!({ "topic": "inspire", "name": "sounds 1" });
        let ranked = call(ToolVerb::Library, ranked).await.expect("sounds 1");
        assert!(
            ranked
                .text
                .starts_with("sounds 1 \"door knock\": nothing ranked yet (0 still measuring;"),
            "{}",
            ranked.text
        );
        // CLAP's vectors (stubbed where the installed model keeps them: on the sound's record and
        // in the words cache) rank the search by match to the words.
        use kino_ml::embeddings::{CLAP_MODEL, encode_vector};
        let vector = encode_vector(&[1.0, 0.0, 0.0]);
        let file = ws.dir.join("inspire/sounds/knock000001.json");
        let mut record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).expect("record")).expect("json");
        record["sound"]["embedding"] = json!({ "model": CLAP_MODEL, "vector": vector });
        std::fs::write(&file, record.to_string()).expect("embedded");
        let words =
            json!({ "model": CLAP_MODEL, "prompts": [["the sound of a door knock", vector]] });
        std::fs::create_dir_all(ws.dir.join("models")).expect("models");
        std::fs::write(ws.dir.join("models/clap-words.json"), words.to_string()).expect("words");
        let sounds_1 = json!({ "topic": "inspire", "name": "sounds 1" });
        let ranked = call(ToolVerb::Library, sounds_1.clone())
            .await
            .expect("ranked");
        let lines: Vec<&str> = ranked.text.lines().collect();
        assert_eq!(
            lines[0], "sounds 1 \"door knock\" ranked by match to the words:",
            "{}",
            ranked.text
        );
        assert!(
            lines[1].starts_with("1) yt:knock000001 \"Door knock\" ")
                && lines[1].ends_with(" · match 75"),
            "{}",
            ranked.text
        );
        assert_eq!(ranked.data["ranks"]["yt:knock000001"]["order"], 1);
        let read = call(
            ToolVerb::Library,
            json!({ "topic": "inspire", "name": "yt:knock000001" }),
        );
        let sound = read.await.expect("read").data["ref"]["sound"].clone();
        assert!(sound["embedded"] == true && sound.get("embedding").is_none());
        // use and no are the person's: the agent is refused; the person's use is kept as taste,
        // ranks the search again and reaches the agent's inbox.
        let mark = json!({ "topic": "inspire", "name": "use yt:knock000001", "project": pid });
        let refused = call(ToolVerb::Library, mark.clone())
            .await
            .expect("refused");
        assert_eq!(
            (refused.ok, refused.text.as_str()),
            (
                false,
                "Only the person marks a sound to use, on the inspire screen."
            )
        );
        let person = CallerContext::for_channel("desktop");
        let marked = svc
            .call(ToolVerb::Library, mark, person)
            .await
            .expect("use");
        assert_eq!(
            marked.text,
            "Use: Door knock. Kept as your sound taste; the agent hears it on its next call."
        );
        let state = svc.agent_state().read(&pid).await.expect("state");
        let heard = state.inbox.last().map(|n| n["text"].clone());
        assert_eq!(
            heard,
            Some(json!("use sound yt:knock000001 \"Door knock\""))
        );
        let ranked = call(ToolVerb::Library, sounds_1).await.expect("tasted");
        assert!(
            ranked.text.starts_with(
                "[inbox] use sound yt:knock000001 \"Door knock\"\nsounds 1 \"door knock\" ranked by match to the words and your taste:"
            ) && ranked
                    .text
                    .contains(" · match 75 · taste 100 (you used it)\n"),
            "{}",
            ranked.text
        );

        let import = json!({ "action": "import", "source": "yt:knock000001" });
        let imported = call(ToolVerb::Project, import).await.expect("import");
        let credit = "credit kept with the file: \"Door knock\" by Foley Pro (YouTube) https://www.youtube.com/watch?v=knock000001.";
        assert!(
            imported.ok && imported.text.ends_with(credit),
            "{}",
            imported.text
        );
        assert_eq!(imported.data["media"]["credit"]["license"], "unknown");

        let away = TempWorkspace::new("yt-sounds-offline");
        let mut cfg = ServiceConfig::new(&away.dir);
        cfg.no_outside = true;
        let offline = AgentService::open(cfg).expect("open AgentService");
        let search = json!({ "topic": "inspire", "search": "door knock", "kind": "sounds" });
        let refused = offline
            .call(
                ToolVerb::Library,
                search,
                CallerContext::for_channel("test"),
            )
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("(kino is offline)"),
            "{refused}"
        );
    }

    #[tokio::test]
    async fn an_imported_model_and_rive_file_draw_in_a_look_frame_and_a_render() {
        use base64::Engine as _;
        let _guard = perf_gate().read().await;
        if kino_platform::WkWebViewScriptHost::discover_binary(None).is_none() {
            eprintln!("skipped: this build has no kino-script-host");
            return;
        }
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        if kino_platform::WkWebViewScriptHost::discover_libs(Some(&repo)).is_none() {
            eprintln!(
                "skipped: no script-libraries (scripts/fetch-script-libraries.sh makes them)"
            );
            return;
        }
        let ws = TempWorkspace::new("script-files");
        let svc = ws.service();
        let mut doc = create_document();
        let scene = &mut doc.scenes[0];
        (scene.width, scene.height, scene.duration) = (320.0, 180.0, 1.0);
        scene.background = kino_schema::Paint::solid("#000000");
        let pid = svc
            .store()
            .create_project(doc, None)
            .await
            .expect("create")
            .document
            .id;
        let call = async |verb, mut input: serde_json::Value| {
            input["project"] = json!(pid);
            Box::pin(svc.call(verb, input, CallerContext::for_channel("test")))
                .await
                .expect("call")
        };
        // The middle of a look frame and of a PNG render at 0.5 s.
        let pixels = async |name: &str, x: u32, y: u32| {
            let look = call(
                ToolVerb::Look,
                json!({ "mode": "frame", "t": 0.5, "width": 320 }),
            )
            .await;
            let png = base64::engine::general_purpose::STANDARD
                .decode(look.data["images"][0]["data"].as_str().expect("image"))
                .expect("base64");
            let looked = image::load_from_memory(&png).expect("png").to_rgba8();
            let out = ws.dir.join(format!("{name}.png"));
            let rendered = call(
                ToolVerb::Render,
                json!({ "format": "png", "at": 0.5, "out": out, "wait": true }),
            )
            .await;
            assert!(rendered.ok, "{}", rendered.text);
            let still = image::open(&out).expect("still").to_rgba8();
            (looked.get_pixel(x, y).0, still.get_pixel(x, y).0)
        };
        let red = |p: [u8; 4]| p[0] > 120 && p[1] < 60 && p[2] < 60;

        // The skill's 3D example as written, with the imported cube.
        let cube = ws.dir.join("cube.glb");
        std::fs::write(&cube, crate::model_files::cube_glb(None, None)).expect("glb");
        let imported = call(
            ToolVerb::Project,
            json!({ "action": "import", "file": cube }),
        )
        .await;
        let src = imported.data["media"]["src"]
            .as_str()
            .expect("src")
            .to_string();
        let skill = include_str!("../../../skills/kino/references/script-3d.md");
        let section = &skill[skill
            .find("## Example: a model that turns once")
            .expect("example")..];
        let block = &section[section.find("```json\n").expect("json") + 8..];
        let mut example: serde_json::Value =
            serde_json::from_str(&block[..block.find("\n```").expect("end")]).expect("op");
        example["properties"]["values"]["model"] = json!(src);
        for (key, value) in [("x", 70), ("y", 0), ("width", 180), ("height", 180)] {
            example["properties"][key] = json!(value);
        }
        let added = call(ToolVerb::Edit, json!({ "ops": [example] })).await;
        assert!(added.ok, "{}", added.text);
        let (looked, still) = pixels("cube", 160, 90).await;
        assert!(
            red(looked) && red(still),
            "the red cube: {looked:?} {still:?}"
        );

        // A .riv's answer is the edit that plays it, as big as the video.
        let truck = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/test-fixtures/rive/truck.riv");
        let imported = call(
            ToolVerb::Project,
            json!({ "action": "import", "file": truck }),
        )
        .await;
        let next = imported.next.expect("next");
        let mut edit: serde_json::Value =
            serde_json::from_str(next.strip_prefix("edit ").expect("an edit")).expect("ops");
        assert_eq!(edit["ops"][0]["properties"]["width"], json!(320));
        edit["ops"]
            .as_array_mut()
            .expect("ops")
            .insert(0, json!({ "op": "delete_layer", "layer": "cube" }));
        let added = call(ToolVerb::Edit, edit).await;
        assert!(added.ok, "{}", added.text);
        // The truck's red ground fills the frame's left edge.
        let (looked, still) = pixels("truck", 20, 90).await;
        let lit = |p: [u8; 4]| u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2]) > 120;
        assert!(lit(looked) && lit(still), "the truck: {looked:?} {still:?}");
    }

    #[test]
    fn look_honors_its_fields_and_shows_what_changed_since() {
        let _guard = perf_gate().blocking_read();
        // Look renders and checks in one call: like the app's workers (WORKER_STACK), the body
        // gets a larger stack than the 2 MiB test default.
        std::thread::Builder::new()
            .name("look-fields".into())
            .stack_size(WORKER_STACK)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("test runtime")
                    .block_on(Box::pin(look_fields_body()));
            })
            .expect("start the test thread")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    }

    async fn look_fields_body() {
        let ws = TempWorkspace::new("look-frames");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Look").await;
        let call = async |verb, mut input: serde_json::Value| {
            input["project"] = json!(pid);
            svc.call(verb, input, CallerContext::for_channel("test"))
                .await
        };
        let look = async |input| call(ToolVerb::Look, input).await;
        let edit = async |op| call(ToolVerb::Edit, json!({ "ops": [op] })).await;
        edit(json!({
            "op": "add_layer", "layerType": "rectangle", "name": "box",
            "properties": { "x": 100, "y": 100, "width": 200, "height": 100, "fill": "#ff0000" },
            "animations": [{ "preset": "preset-fade", "start": 1, "duration": 0.5 }],
        }))
        .await
        .expect("add a box");

        let early = look(json!({ "mode": "changed" })).await.unwrap_err();
        assert!(early.to_string().contains("No earlier look"), "{early}");
        let zoom = match look(json!({ "mode": "zoom", "layer": "box" })).await {
            Err(AgentError::Render(_)) => return, // This machine has no graphics device.
            zoom => zoom.expect("zoom"),
        };
        // The box with 24 px around it, once it has faded in.
        assert_eq!(zoom.data["at"], 1.55);
        assert_eq!(
            zoom.data["crop"],
            json!({ "x": 76.0, "y": 76.0, "width": 248.0, "height": 148.0 })
        );
        let frames = look(json!({ "mode": "frames", "from": 0, "to": 5 })).await;
        let frames = frames.expect("frames");
        assert_eq!(frames.data["times"].as_array().map(Vec::len), Some(36));
        // The saved look says when it looked, so the app can put it under its turn.
        let looks = svc.agent_state().read(&pid).await.expect("state").looks;
        assert!(
            looks
                .values()
                .all(|seen| seen["at"].as_i64().is_some_and(|at| at > 0))
        );
        assert_eq!(
            frames.next.as_deref(),
            Some("look {mode:\"frames\", from:1.2, to:5}")
        );
        let chosen = look(json!({ "mode": "frame", "times": "1, 2" })).await;
        assert_eq!(chosen.expect("times").data["times"], json!([1.0, 2.0]));
        // Full detail: a frame at the video's own width, and a part of it at 100 percent.
        let size = |shown: &ToolResponse| {
            image::image_dimensions(shown.data["path"].as_str().expect("path")).expect("size")
        };
        let whole = look(json!({ "mode": "frame", "t": 2, "width": 1920 })).await;
        assert_eq!(size(&whole.expect("whole")), (1920, 1080));
        let part = json!({ "mode": "frame", "t": 2, "crop": [90, 90, 220, 121] });
        let part = look(part).await.expect("part");
        assert_eq!(size(&part), (220, 121), "{}", part.text);
        let pixels = image::open(part.data["path"].as_str().expect("path")).expect("png");
        let pixels = pixels.to_rgba8();
        let red = |x| {
            let [r, g, b, _] = pixels.get_pixel(x, 50).0;
            r > 200 && g < 60 && b < 60
        };
        assert!(!red(6) && red(13), "the box starts at 10");
        // Tiles as wide as asked, every 1.5 seconds.
        let wide = json!({ "mode": "frames", "from": 0, "to": 3, "every": 1.5, "width": 900 });
        let wide = look(wide).await.expect("wide");
        assert_eq!(wide.data["times"], json!([0.0, 1.5, 3.0]));
        assert!(wide.text.contains("tiles 900x506"), "{}", wide.text);
        let strip = look(json!({ "mode": "strip", "anim": "box.in" })).await;
        let strip = strip.expect("strip");
        assert_eq!(strip.data["times"], json!([1.0, 1.1, 1.2, 1.3, 1.4, 1.5]));
        // Motion reads the model (no render): the trace and its graph.
        let motion = look(json!({ "mode": "motion", "from": 1 }))
            .await
            .expect("motion");
        assert!(
            motion
                .text
                .starts_with("motion s1 1\u{2013}5s from the model (no render). Each 0.5 s:"),
            "{}",
            motion.text
        );
        assert!(motion.data["images"][0]["data"].is_string());
        // The sound map (look sound, or motion ref:"sound") of a scene with no sound, and lines
        // heard (motion ref:"lines") with no kept line.
        for input in [
            json!({ "mode": "sound" }),
            json!({ "mode": "motion", "ref": "sound" }),
        ] {
            let sound = look(input).await.expect("sound");
            let head = sound.text.lines().next().unwrap_or_default();
            assert_eq!(
                head,
                "sound s1 5 s: short-term loudness every 0.5 s, loudest -70 LUFS at 0 s (nothing is heard)"
            );
            assert!(sound.text.contains("\nmix check: passed"), "{}", sound.text);
            assert!(sound.data["images"][0]["data"].is_string());
        }
        let silent = look(json!({ "mode": "audio" })).await.expect("no sound");
        assert!(
            silent.text.starts_with("nothing sounds here"),
            "{}",
            silent.text
        );
        let lines = look(json!({ "mode": "motion", "ref": "lines" }))
            .await
            .expect("lines heard");
        assert_eq!(
            lines.text,
            "lines heard s1: no kept lines here (keep_line keeps one; this listens to each in the mix)"
        );

        // A second box comes in at 3 s: only the time after that changed.
        let seen = strip.data["rev"].clone();
        edit(json!({
            "op": "add_layer", "layerType": "rectangle", "name": "late",
            "properties": {
                "x": 600, "y": 300, "width": 200, "height": 200, "fill": "#00ff00",
            },
            "animations": [{ "preset": "preset-fade", "start": 3, "duration": 0.5 }],
        }))
        .await
        .expect("add a late box");
        let changed = look(json!({ "mode": "changed" })).await.expect("changed");
        assert_eq!(changed.data["against"], seen);
        assert_eq!(changed.data["spans"].as_array().map(Vec::len), Some(1));
        let from = changed.data["spans"][0]["from"].as_f64().expect("from");
        assert!((2.9..3.2).contains(&from), "{}", changed.data["spans"]);
        let again = look(json!({ "mode": "changed" })).await.expect("again");
        assert!(again.data.get("path").is_none(), "{}", again.text);
        let compare = look(json!({ "mode": "compare", "rev": seen })).await;
        let compare = compare.expect("compare");
        assert!(compare.data["differing"][0].as_f64() >= Some(3.0));

        // Review: its key moments until every one is seen; the final render notes the rest.
        let open_notes = async || {
            let entry = svc.store().get_project_readonly(&pid).await;
            let entry = entry.expect("read").expect("project");
            let (doc, caller) = (&entry.document, CallerContext::for_channel("test"));
            let notes = render::final_open_notes(
                &svc,
                &caller,
                &pid,
                entry.revision,
                doc,
                &doc.scenes[0],
                false,
                None,
            );
            Box::pin(notes).await.expect("open notes")
        };
        let unseen = open_notes().await;
        assert!(unseen.contains("review: 4 of 4 moments in "), "{unseen}");
        // The person looked at 3.4 to 3.7 s again: the moment there says so.
        let entry = svc.store().get_project_readonly(&pid).await;
        let entry = entry.expect("read").expect("project");
        let looked = json!({ "entries": [{ "kind": "again", "a": 3.4, "b": 3.7 }] });
        let state = svc.agent_state().update(&pid, |state| {
            crate::reactions::record_reactions(state, &looked, &entry.document, entry.revision)
        });
        state.await.expect("record a reaction");
        let review = look(json!({ "mode": "review" })).await.expect("review");
        assert_eq!(review.data["events"], 4, "{}", review.text);
        assert_eq!(review.data["left"], 0, "{}", review.text);
        assert!(review.text.contains("Every moment is reviewed."));
        assert!(
            review
                .text
                .contains("@3.54s person: looked again 3.4 to 3.7 s once"),
            "{}",
            review.text
        );
        let scene = &entry.document.scenes[0];
        let returns = crate::returns::scene_returns_line(scene, &entry.document.scenes);
        assert!(review.text.contains(&returns), "{}", review.text);
        // The last frame shows what 3.54 s showed: counted as reviewed, not drawn again.
        assert!(review.text.contains("4.97s (as 3)"), "{}", review.text);
        assert!(review.data["images"][0]["data"].is_string());
        let again = look(json!({ "mode": "review" }))
            .await
            .expect("review again");
        assert!(
            again.text.contains("nothing changed since"),
            "{}",
            again.text
        );
        assert!(!open_notes().await.contains("review:"));
        // A change to the late box: only the moments it is on screen are shown again.
        let fill = json!({ "fill": "#0000ff" });
        let late = json!({ "op": "update_layer", "layer": "late", "properties": fill });
        edit(late).await.expect("recolor the late box");
        let changed = look(json!({ "mode": "review" }))
            .await
            .expect("review the change");
        let times = changed.data["times"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(!times.is_empty(), "{}", changed.text);
        assert!(times.iter().all(|t| t.as_f64() >= Some(3.0)), "{times:?}");

        // References: versus needs one saved, and the final render's gate refuses without one.
        let missing = look(json!({ "mode": "versus" })).await.unwrap_err();
        assert!(
            missing
                .to_string()
                .contains("versus needs a saved reference"),
            "{missing}"
        );
        let entry = svc.store().get_project_readonly(&pid).await;
        let entry = entry.expect("read").expect("project");
        let scene = entry.document.scenes[0].clone();
        let gate = async |channel: &str| {
            let caller = CallerContext::for_channel(channel);
            let gate = references::reference_gate(
                &svc,
                &caller,
                &pid,
                entry.revision,
                &entry.document,
                &scene,
                false,
                None,
            );
            Box::pin(gate).await.expect("gate")
        };
        let refused = gate("test").await.expect_err("no saved reference");
        assert_eq!(refused.error_code.as_deref(), Some("reference_needed"));
        assert_eq!(gate("desktop").await.expect("the person's own render"), "");
        // A video file on this Mac, saved with a take, gets frame strips.
        let clip = ws.dir.join("two-shots.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=320x180:d=1:r=24",
            ])
            .args(["-f", "lavfi", "-i", "color=c=blue:s=320x180:d=1:r=24"])
            .args([
                "-filter_complex",
                "[0][1]concat=n=2:v=1",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&clip)
            .status();
        if !made.is_ok_and(|status| status.success()) {
            return; // No ffmpeg on this machine.
        }
        let name = format!("save {} as two-shots", clip.display());
        let save = async |take: Option<&str>| {
            let input = json!({ "topic": "inspire", "name": name, "take": take });
            call(ToolVerb::Library, input).await
        };
        let untaken = save(None).await.unwrap_err().to_string();
        assert!(
            untaken.contains("a save says what this edit takes"),
            "{untaken}"
        );
        let saved = save(Some("pacing: one hard cut at the middle")).await;
        let saved = saved.expect("save");
        assert!(saved.text.contains(" as two-shots in "), "{}", saved.text);
        assert!(saved.data["strips"].as_u64() >= Some(1), "{}", saved.text);
        let strips = look(json!({ "mode": "reference", "ref": "two-shots" })).await;
        let strips = strips.expect("reference strips");
        assert!(
            strips.text.starts_with("reference file:"),
            "{}",
            strips.text
        );
        assert!(strips.data["images"][0]["data"].is_string());
        // seen labels the moment this look shows in the same call; a wrong label is named, not saved.
        let wrong = json!({ "mode": "reference", "ref": "two-shots", "seen": "typo: red" });
        let wrong = look(wrong).await.expect("reference strips");
        assert!(
            wrong
                .text
                .contains("\nseen not saved: seen needs a saved reference"),
            "{}",
            wrong.text
        );
        let seen = json!({ "mode": "reference", "ref": "two-shots", "seen": "overlay: red frame" });
        let seen = look(seen).await.expect("reference strips");
        let id = saved.data["id"].as_str().expect("id");
        assert!(
            seen.text.contains(&format!("\nseen {id}: 1 of ")),
            "{}",
            seen.text
        );
        let state = svc.agent_state().read(&pid).await.expect("state");
        let labels = &state.extra["references"]["seen"][id];
        assert_eq!(labels[0]["words"], "red frame", "{labels}");
        let versus = look(json!({ "mode": "versus" })).await.expect("versus");
        assert!(
            versus.text.contains("you take from file:"),
            "{}",
            versus.text
        );
        assert_eq!(versus.data["rows"][0]["ref"], saved.data["id"]);
        // Above the rows (versusLook): the drift line (no check kept for this revision), and the
        // skeleton gap to the saved reference's measured cut.
        assert_eq!(
            versus.text.lines().nth(1),
            Some("reference_drift not measured on this revision: check measures it."),
            "{}",
            versus.text
        );
        // Once a full check of this revision is kept (the state's `checked` names it), versus
        // reads its drift rows as kept, whatever facts it was checked with, and builds no fonts
        // or facts for them; a check of another revision is not read.
        let rev = versus.data["rev"].as_u64().expect("rev");
        let drift =
            kino_quality::Finding::new("reference_drift", kino_quality::Severity::Warn, "far")
                .with_measured("big type on screen 40% (reference 5%)", "near");
        let report: kino_quality::CheckReport = serde_json::from_value(json!({
            "sceneId": scene.id, "sceneName": scene.name, "findings": [drift],
            "topFindings": [], "waived": [], "counts": { "error": 0, "warn": 1, "info": 0, "waived": 0 },
            "autoFixes": [], "notes": [], "tasteNotes": "", "finalRenderBlocked": false,
            "staleWaivers": [], "ms": 0
        }))
        .expect("report");
        let other_facts = crate::check_facts::CheckFacts::default();
        svc.keep_full_check(&pid, rev, &entry.document, None, &other_facts, &report);
        let drift_of = async |checked: u64| {
            let set = |state: &mut kino_store::AgentState| {
                state.checked = Some(json!({ "rev": checked }));
                state.clone()
            };
            let state = svc.agent_state().update(&pid, set).await.expect("state");
            let doc = &entry.document;
            let scenes: Vec<&Scene> = doc.scenes.iter().collect();
            let found = crate::check::versus_findings(&svc, &pid, rev, doc, &state, &scenes, 1);
            found.expect("versus findings")[0].drift.clone()
        };
        assert_eq!(drift_of(rev + 1).await, None);
        let kept = drift_of(rev).await.expect("the kept check's drift");
        assert_eq!(
            kept[0].measured.as_deref(),
            Some("big type on screen 40% (reference 5%)")
        );
        let unset = |state: &mut kino_store::AgentState| state.checked = None;
        svc.agent_state().update(&pid, unset).await.expect("state");
        let skeleton_gap = format!(
            "\nskeleton gap {}: shot lengths distance ",
            saved.data["id"].as_str().unwrap_or("?")
        );
        assert!(
            versus.text.contains(&skeleton_gap)
                && versus.text.contains(" vs 2 shots); lettering on "),
            "{}",
            versus.text
        );
        // The two shots of the reference are one change of picture in 2 s, and a stretch of the
        // edit runs beside it.
        assert!(
            versus.text.contains("two-shots 0.5 (0.5)"),
            "{}",
            versus.text
        );
        let running = json!({ "mode": "versus", "from": 0, "to": 2, "ref": "two-shots@0" });
        let running = look(running).await.expect("running versus");
        assert_eq!(
            running.data["newPictures"]["theirs"],
            json!(0.5),
            "{}",
            running.text
        );
        assert!(
            running
                .text
                .contains("two-shots 0.0 to 2.0 s: 0.5 new pictures a second, at 1.00."),
            "{}",
            running.text
        );
        assert!(running.data["images"][0]["data"].is_string());
        // Versus reads the whole video: a moment past the first scene is drawn in the next one.
        let (mut one, mut two) = (scene.clone(), scene.clone());
        (one.duration, two.duration) = (2.0, 3.0);
        assert_eq!(references::scene_at(&[&one, &two], 3.5), (1, 1.5));
        assert_eq!(references::scene_at(&[&one, &two], 1.0), (0, 1.0));
        // Rows paired by place and kind of shot: the header counts them, each row
        // says why its moment; a reference saved for its pacing is not compared on its light.
        assert!(
            versus
                .text
                .contains(" at the same place (opening, ending, the rest by position): ")
                && versus.text.contains(" of the same kind of shot"),
            "{}",
            versus.text
        );
        assert!(
            !versus.text.contains("\nsoftness: ") && !versus.text.contains("\naccent: "),
            "{}",
            versus.text
        );
        let first_row = &versus.data["rows"][0];
        assert!(
            first_row["kind"].is_string() && first_row["match"].is_string(),
            "{first_row}"
        );
        // A row within a second of a labeled moment says what is on their screen there.
        let labeled_at = labels[0]["at"].as_f64().expect("label at");
        let rows = versus.data["rows"].as_array().expect("rows");
        let near = rows
            .iter()
            .find(|row| (row["refAt"].as_f64().unwrap_or(f64::NAN) - labeled_at).abs() <= 1.0)
            .expect("a row near the label");
        assert_eq!(near["seen"], "overlay \"red frame\"", "{}", versus.text);
        assert!(
            versus.text.contains(&format!(
                "\n  theirs on screen @{}s: overlay \"red frame\"",
                near["refAt"].as_f64().unwrap_or_default()
            )),
            "{}",
            versus.text
        );
        // Seen beside the references at this revision: the gate lets the render through.
        assert_eq!(gate("test").await.expect("seen beside them"), "");
        // A briefed video built before any reference was saved: the ones saved afterwards do not
        // count, and the gate asks for the waiver; one studied before the build counts.
        let first_build = async |studied: Value| {
            let first = json!({ "rev": 2, "saved": [], "studied": studied });
            let set = |state: &mut kino_store::AgentState| {
                state.extra.insert("firstBuild".to_string(), first);
            };
            svc.agent_state().update(&pid, set).await.expect("state");
        };
        first_build(json!([])).await;
        let late = gate("test").await.expect_err("saved after the build");
        assert_eq!(
            late.text,
            "This edit was built without references: none was saved or studied before the first build (rev 2), and one saved now does not count."
        );
        assert_eq!(
            late.data["nextCall"]["input"]["ops"][0]["op"],
            "waive_check"
        );
        first_build(json!([id])).await;
        assert_eq!(gate("test").await.expect("studied before the build"), "");
        // Its measured cut lends the scene a rhythm mark, scaled from its 2 s to the scene.
        let lent = edit(json!({ "op": "borrow_rhythm", "ref": "two-shots" })).await;
        let lent = lent.expect("borrow_rhythm");
        assert!(
            lent.ok && lent.text.contains("borrow_rhythm from file:"),
            "{}",
            lent.text
        );
        assert!(
            lent.text.contains("marks rhythm-1 to rhythm-1"),
            "{}",
            lent.text
        );
        let entry = svc.store().get_project_readonly(&pid).await;
        let cues = entry.expect("read").expect("project").document.cues.clone();
        let mark = cues
            .unwrap_or_default()
            .into_iter()
            .find(|c| c.name == "rhythm-1");
        assert!(mark.is_some_and(|mark| mark.time > 0.0));

        // A try round: a refused option refuses it all; else each option renders as a clip.
        let notes = async |input| call(ToolVerb::Notes, input).await;
        let blue =
            json!({ "op": "update_layer", "layer": "box", "properties": { "fill": "#0000ff" } });
        let round = |second: serde_json::Value| {
            json!({ "action": "try", "question": "Which color?", "at": 1.5,
                "options": [{ "name": "red", "ops": [] }, { "name": "blue", "ops": [second] }] })
        };
        let nowhere = json!({ "op": "update_layer", "layer": "nowhere", "properties": {} });
        let refused = notes(round(nowhere)).await.unwrap_err().to_string();
        assert!(refused.contains("option B (blue) was refused"), "{refused}");
        let made = notes(round(blue)).await.expect("try round");
        assert_eq!(made.data["round"]["status"], "rendering");
        let early = look(json!({ "mode": "try", "option": "B" })).await;
        let early = early
            .map(|_| String::new())
            .unwrap_or_else(|e| e.to_string());
        assert!(
            early.is_empty() || early.contains("still rendering"),
            "{early}"
        );
        let mut status = json!("rendering");
        for _ in 0..600 {
            let state = svc.agent_state().read(&pid).await.expect("state");
            status = tries::list_tries(&state)[0]["status"].clone();
            if status != "rendering" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(status, "waiting");
        let clips = ws.dir.join("agent").join("try").join(&pid);
        assert!(clips.join("T1-B.mp4").is_file());
        let rows = look(json!({ "mode": "try" })).await.expect("try rows");
        assert!(
            rows.text
                .starts_with("try T1 (options, 2 s, scene 0.5-2.5 s): one row"),
            "{}",
            rows.text
        );
        let one = look(json!({ "mode": "try", "option": "T1-B", "t": 0.5 })).await;
        let one = one.expect("try frame");
        assert!(one.text.starts_with("try T1 B (blue; 2 s"), "{}", one.text);
        assert!(one.text.contains(" @0.5s "), "{}", one.text);
        assert!(one.data["images"][0]["data"].is_string());
        // The app shows the saved reference with its take, a strip picture and that it was studied.
        let state = svc.agent_state().read(&pid).await.expect("agent state");
        let shown = references::studied_refs(&svc.config().data_dir, &state, 4);
        assert_eq!(shown.len(), 1);
        assert_eq!(
            shown[0].take.as_deref(),
            Some("pacing: one hard cut at the middle")
        );
        assert!(shown[0].strip.as_ref().is_some_and(|p| p.is_file()));
        assert!(shown[0].studied);

        // Heroes: none without a video clip; then each clip is measured once (kept beside it),
        // its moments ranked with strips, and a pick saved for the board.
        let none = look(json!({ "mode": "heroes" })).await.unwrap_err();
        assert!(
            none.to_string()
                .contains("No video clips in this project yet"),
            "{none}"
        );
        let moving = ws.dir.join("moving.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:d=4:r=24",
            ])
            .args(["-pix_fmt", "yuv420p"])
            .arg(&moving)
            .status();
        assert!(made.is_ok_and(|status| status.success()));
        let import = json!({ "action": "import", "file": moving });
        call(ToolVerb::Project, import).await.expect("import");
        let heroes = look(json!({ "mode": "heroes" })).await.expect("heroes");
        assert!(heroes.text.starts_with("heroes: "), "{}", heroes.text);
        assert!(heroes.text.contains("\n1 moving.mp4 "), "{}", heroes.text);
        assert!(heroes.data["images"][0]["data"].is_string());
        let first = heroes.data["heroes"][0].clone();
        let record = svc.media().read_all_records().expect("records");
        let record = record
            .iter()
            .find(|r| r.name.as_deref() == Some("moving.mp4"));
        let file = svc.media().media_path(&record.expect("clip record").id);
        let kept = std::fs::read(format!("{}.footage-v2", file.display())).expect("kept");
        let kept: serde_json::Value = serde_json::from_slice(&kept).expect("measure");
        assert_eq!(kept["samples"].as_array().map(Vec::len), Some(16));
        let helper = kino_platform::helpers::HelperDiscovery::for_current_process(None)
            .resolve(kino_platform::helpers::HelperKind::Measure);
        if helper.is_some() {
            assert_eq!(kept["vision"]["flow"], true, "{}", kept["vision"]);
            assert!(kept["samples"][1]["motion"].as_f64() > Some(0.0));
        } else {
            eprintln!("skipping the measured motion: no kino-measure helper here");
        }
        let wrong = look(json!({ "mode": "heroes", "pick": [1, 1] }))
            .await
            .unwrap_err();
        assert!(
            wrong.to_string().contains("pick is 1 to 3 different"),
            "{wrong}"
        );
        let picked = look(json!({ "mode": "heroes", "pick": [1] }))
            .await
            .expect("pick");
        assert!(
            picked
                .text
                .starts_with("heroes picked (saved; the board says where they are): 1 moving.mp4 "),
            "{}",
            picked.text
        );
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(state.extra["heroPicks"][0]["src"], first["src"]);
        // Look source lists the candidates with the pick; the board says it is not in the edit.
        let source = look(json!({ "mode": "source" })).await.expect("source");
        assert!(
            source
                .text
                .contains("hero candidates (measured rank, file s; ")
                && source.text.contains("; picked: moving.mp4 "),
            "{}",
            source.text
        );
        // Look source of one clip answers what it says (clipSoundLine): its kept transcript's
        // lines as a sound: line before the frames call, and as `heard`.
        let model = crate::transcripts::current_model_name();
        let words = json!({ "version": 2, "model": model, "language": "en", "duration": 4.0,
            "tail": 4.0, "words": [
            { "text": "Hello", "start": 0.4, "end": 0.8, "p": 0.95 },
            { "text": "there,", "start": 0.9, "end": 1.2, "p": 0.95 },
            { "text": "friend.", "start": 1.3, "end": 1.8, "p": 0.95 },
        ] });
        crate::audio_measure::keep(&file, &format!(".words-{model}"), &words);
        // More chosen times than one picture holds: the rest is named, with the call that draws it.
        let times: Vec<f64> = (0..30).map(|i| f64::from(i) / 10.0).collect();
        let many = look(json!({ "mode": "source", "layer": "moving.mp4", "times": times })).await;
        let many = many.expect("source at times");
        let rest =
            "look {mode:\"source\", layer:\"moving.mp4\", times:[2.4, 2.5, 2.6, 2.7, 2.8, 2.9]}";
        assert_eq!(many.next.as_deref(), Some(rest));
        assert!(
            many.text
                .contains("not drawn: 6 more times (24 a picture); look {"),
            "{}",
            many.text
        );
        // Words over an imported film: without the image model it says what is missing, and the
        // next call shows the film's pictures.
        let words = json!({ "topic": "footage", "scan": "moving.mp4", "want": "a red square" });
        let words = call(ToolVerb::Library, words).await.expect("words");
        assert_eq!(words.error_code.as_deref(), Some("unavailable"));
        assert!(
            words
                .text
                .contains("\"a red square\" was not looked for in moving.mp4. The image model "),
            "{}",
            words.text
        );
        assert_eq!(
            words.next.as_deref(),
            Some("look {\"mode\":\"source\",\"layer\":\"moving.mp4\"}")
        );
        let said = look(json!({ "mode": "source", "layer": "moving.mp4" }))
            .await
            .expect("source of one clip");
        assert!(
            said.text.contains("\nsound: heard \"")
                && said.text.contains(" s (file s)\nExact frames: ")
                && said.data["heard"][0]["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("friend")),
            "{}\n{}",
            said.text,
            said.data["heard"]
        );
        // Every clip: the shortest saved lines, before the last line and the hero candidates.
        let every = look(json!({ "mode": "source" })).await.expect("source");
        let heard_at = every.text.find("\nheard (shortest first): moving.mp4 \"");
        assert!(
            heard_at.is_some()
                && heard_at < every.text.find("\nhero candidates ")
                && every.data["heard"][0]["clip"] == "moving.mp4",
            "{}",
            every.text
        );
        // A found clip is named by its shot code (foundClipTag label: the video's code, its shot).
        let clip_id = record.expect("clip record").id.clone();
        let tag = |footage: Option<Value>| {
            let svc = svc.clone();
            let clip_id = clip_id.clone();
            async move {
                svc.media()
                    .update_record(&clip_id, move |current| {
                        let mut next = current.clone();
                        match footage {
                            Some(footage) => next.extra.insert("footage".into(), footage),
                            None => next.extra.remove("footage"),
                        };
                        Some(next)
                    })
                    .await
                    .expect("record");
            }
        };
        tag(Some(json!({ "candidate": "clip:yt-found", "shot": 2 }))).await;
        svc.agent_state()
            .update(&pid, |state| {
                let found = json!({ "candidates": [{ "id": "clip:yt-found", "code": "F1" }] });
                state.extra.insert("footage".into(), found);
            })
            .await
            .expect("footage");
        let coded = look(json!({ "mode": "source" })).await.expect("source");
        assert!(
            coded.text.contains("\nheard (shortest first): F1.2 \"")
                && coded.data["heard"][0]["clip"] == "F1.2",
            "{}",
            coded.text
        );
        tag(None).await;
        svc.agent_state()
            .update(&pid, |state| {
                state.extra.remove("footage");
            })
            .await
            .expect("no footage");
        // The board look draws document.board: none yet is refused; then one shot of the clip.
        let empty = look(json!({ "mode": "board" })).await.unwrap_err();
        assert!(
            empty
                .to_string()
                .contains("No storyboard yet: edit {ops:[{op:\"board\", music, shots}]}"),
            "{empty}"
        );
        let clip_shot = json!({ "id": "S1", "cue": 0, "dur": 2, "pacing": "free",
            "media": first["src"], "in": 1, "crop": "whole", "subject": "none",
            "follow": "steady", "text": { "text": "Hello" }, "sound": "none", "why": "open on it" });
        let card = json!({ "id": "S2", "cue": 2, "dur": scene.duration - 2.0, "pacing": "free",
            "media": "none", "in": "none", "crop": "none", "subject": "none", "follow": "none",
            "text": "none", "sound": "none", "move": { "none": "a plain card" }, "why": "end" });
        let shots = json!([clip_shot, card]);
        let boarded = edit(json!({ "op": "board", "music": "none", "shots": shots })).await;
        let boarded = boarded.expect("board");
        assert!(boarded.ok, "{}", boarded.text);
        let page = look(json!({ "mode": "board", "page": 2 }))
            .await
            .unwrap_err();
        assert!(
            page.to_string()
                .contains("page is 1 to 1 (2 shots, 4 a page)."),
            "{page}"
        );
        // A saved scan of found footage: page 1 says what it holds for a face and the place.
        let shots = json!([{ "n": 1, "start": 0.0, "end": 2.0, "face": 1, "flags": [] }]);
        let scan = json!({ "version": 5, "id": "yt-vidBOARD01", "shots": shots,
            "vision": { "faces": true, "people": false } });
        crate::footage_scans::keep_scan(&ws.dir, "yt-vidBOARD01", &scan, &[]).expect("scan");
        svc.agent_state()
            .update(&pid, |state| {
                state.extra.insert(
                    "footage".into(),
                    json!({ "want": "two people", "candidates": [{ "code": "F1",
                        "id": "yt-vidBOARD01", "scan": { "id": "yt-vidBOARD01", "shots": 1 } }] }),
                );
            })
            .await
            .expect("footage state");
        let board = look(json!({ "mode": "board" })).await.expect("board");
        assert!(
            board.text.contains("\nfootage: want \"two people\": a face and a figure in one frame at medium or wider (a face under 25% of the frame's height, a starting guess; the place itself is not measured): not measured in the 1 scanned video. Not read: F1 figures not read in this scan.\n"),
            "{}",
            board.text
        );
        let head = format!(
            "board r1, page 1 of 1: shots 1\u{2013}2 of 2, {} s, ",
            scene.duration
        );
        assert!(board.text.starts_with(&head), "{}", board.text);
        let lines = [
            ", music none, sound search off\n1 (S1) 0\u{2013}2 s: text \"Hello\"; sound none",
            " \u{b7} look: no subject, plain\n2 (S2) 2\u{2013}",
            " s: no footage; text none; sound none\nstep: ask the person (notes checkpoint board)",
        ];
        assert!(
            lines.iter().all(|line| board.text.contains(line)),
            "{}",
            board.text
        );
        assert_eq!(
            board.next.as_deref(),
            Some("notes {action:\"checkpoint\", id:\"board\"}")
        );
        // The board ask's style frame: the picked type direction over the clip's shot, drawn at
        // the video's width and kept in the look cache.
        let entry = svc.store().get_project_readonly(&pid).await.expect("read");
        let entry = entry.expect("project");
        let mut typed = svc.agent_state().read(&pid).await.expect("state");
        typed.brief = Some(json!({ "style": { "type": "all caps, heavy" } }));
        let (facts, path) =
            board_ask::style_frame_for(&svc, &pid, entry.revision, &entry.document, &typed)
                .await
                .expect("style frame");
        assert_eq!(
            (facts["shot"].as_str(), facts["text"].as_str()),
            (Some("S1"), Some("HELLO"))
        );
        let drawn = std::fs::read(&path).expect("style frame file");
        assert!(drawn.starts_with(&[0xff, 0xd8]), "{}", path.display());
        // A words-only signature starts from the project's picture: no image, so its longest clip.
        assert_eq!(
            crate::order::product_picture(&svc, &pid).as_deref(),
            Some("moving.mp4")
        );
        // The header says whether sound search is on in Settings.
        let mut settings = svc.dashboard_state().settings();
        settings.sounds.search = true;
        svc.dashboard_state()
            .replace_settings(settings.clone())
            .await
            .expect("settings");
        let searching = look(json!({ "mode": "board" })).await.expect("board");
        assert!(
            searching.text.contains(", music none, sound search on\n"),
            "{}",
            searching.text
        );
        settings.sounds.search = false;
        svc.dashboard_state()
            .replace_settings(settings)
            .await
            .expect("settings");
        assert_eq!(
            (board.data["page"].clone(), board.data["pages"].clone()),
            (json!(1), json!(1))
        );
        assert_eq!(
            board.data["shots"][0]["flags"],
            json!(["no subject marked"])
        );
        assert_eq!(board.data["shots"][1]["plain"], json!(false));
        assert!(board.data["images"][0]["data"].is_string());
        // Page 1 says what plays on the story's cues: the last shot is the payoff, a card.
        assert!(
            board
                .text
                .contains("\non the last shot at 2.00 s: shot 2 new (no footage)\n"),
            "{}",
            board.text
        );
        assert!(
            board.text.contains("\nheroes picked: 1 moving.mp4 ")
                && board
                    .text
                    .contains(" s not in the edit. Put them on the hook"),
            "{}",
            board.text
        );

        // match_references: the saved reference's brightness is read on its strips; with 2 it
        // grades the clip toward their range (brighter ones only with lower:true).
        let one = edit(json!({ "op": "match_references" }))
            .await
            .expect("one");
        assert!(
            one.text
                .contains("needs 2 saved references with a measured brightness (1 now)"),
            "{}",
            one.text
        );
        let blue = ws.dir.join("blue.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .args(["color=c=blue:s=320x180:d=2:r=24", "-pix_fmt", "yuv420p"])
            .arg(&blue)
            .status();
        assert!(made.is_ok_and(|status| status.success()));
        let input = json!({ "topic": "inspire", "name": format!("save {} as blue", blue.display()),
            "take": "pacing: one long hold" });
        call(ToolVerb::Library, input).await.expect("save blue");
        let src = first["src"].clone();
        let (w, h) = (scene.width, scene.height);
        let clip = json!({ "op": "add_layer", "layerType": "video", "name": "Clip",
            "properties": { "src": src, "x": 0, "y": 0, "width": w, "height": h } });
        edit(clip).await.expect("add the clip");
        let kept = edit(json!({ "op": "match_references" })).await;
        let kept = kept.expect("brighter kept");
        assert!(
            kept.text
                .contains("no shot is darker than your 2 references ")
                && kept
                    .text
                    .contains("1 brighter than every reference kept (Clip: "),
            "{}",
            kept.text
        );
        let graded = edit(json!({ "op": "match_references", "lower": true })).await;
        let graded = graded.expect("graded");
        assert!(
            graded
                .text
                .contains("mean brightness of 255, your 2 references ")
                && graded.text.contains(" stops)")
                && graded.text.contains("each grade is <layer>.match-ref"),
            "{}",
            graded.text
        );
        let entry = svc.store().get_project_readonly(&pid).await;
        let doc = entry.expect("read").expect("project").document;
        let layer = doc.scenes[0].layers.iter().find(|l| l.name == "Clip");
        let grades = layer.expect("clip").animations.iter();
        assert_eq!(grades.filter(|a| a.id().ends_with(".match-ref")).count(), 1);
        let off = edit(json!({ "op": "match_references", "remove": true })).await;
        assert!(
            off.expect("remove")
                .text
                .ends_with("took off 1 match grade"),
            "removed"
        );
        let board = look(json!({ "mode": "board" }))
            .await
            .expect("board in the edit");
        assert!(board.text.contains(" s at "), "{}", board.text);
        // A film of a minute or more: all of it on one sheet of its key frames, or a part of it.
        let film = ws.dir.join("film.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .args(["testsrc2=s=160x90:d=80:r=5", "-g", "5"])
            .args(["-pix_fmt", "yuv420p"])
            .arg(&film)
            .status();
        assert!(made.is_ok_and(|status| status.success()));
        let import = json!({ "action": "import", "file": film });
        call(ToolVerb::Project, import).await.expect("import");
        for (from, to) in [(0.0, 80.0), (20.0, 60.0)] {
            let mut ask = json!({ "mode": "source", "layer": "film.mp4" });
            if to < 80.0 {
                ask["from"] = json!(from);
                ask["to"] = json!(to);
            }
            let sheet = look(ask).await.expect("film");
            let times: Vec<f64> = serde_json::from_value(sheet.data["times"].clone()).unwrap();
            assert!(sheet.text.contains(" on one sheet, "), "{}", sheet.text);
            assert!(times.len() > 30 && times.is_sorted(), "{times:?}");
            assert!((times[0] - from).abs() < 2.0, "{times:?}");
            assert!((times[times.len() - 1] - to).abs() < 2.0, "{times:?}");
        }
    }

    #[tokio::test]
    async fn viewer_and_critic_packets_record_their_answers() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("look-viewer");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Viewer").await;
        let call = async |verb, mut input: serde_json::Value| {
            input["project"] = json!(pid);
            svc.call(verb, input, CallerContext::for_channel("test"))
                .await
        };
        let notes = async |input| call(ToolVerb::Notes, input).await;
        let beats = json!([{ "from": 0, "to": 5, "intent": "the viewer knows what the app does" }]);
        let saved = notes(json!({ "action": "intents", "beats": beats })).await;
        assert!(
            saved
                .expect("intents")
                .text
                .starts_with("intents saved for")
        );
        let packet = match call(ToolVerb::Look, json!({ "mode": "viewer" })).await {
            Err(AgentError::Render(_)) => return, // This machine has no graphics device.
            packet => packet.expect("viewer packet"),
        };
        // A frame every 0.5 s of the 5 s scene: 10 frames on 2 sheets, and heard.txt.
        assert_eq!(packet.data["sheets"].as_array().map(Vec::len), Some(2));
        let heard = packet.data["heard"].as_str().expect("heard.txt");
        assert!(
            std::fs::read_to_string(heard)
                .expect("read")
                .contains("No words are heard.")
        );
        assert!(
            packet
                .text
                .contains("You are seeing a video for the first time.")
        );
        let rev = packet.data["rev"].clone();
        let report = "Sheet 1: a red screen and nothing else.\nKEEP start=3 middle=3 end=2\nDRAG none\nCARED t=1";
        let matches = json!([{ "beat": 1, "got": "no", "note": "never saw the app" }]);
        let viewer =
            notes(json!({ "action": "viewer", "rev": rev, "report": report, "matches": matches }))
                .await;
        let viewer = viewer.expect("viewer report");
        assert_eq!(
            viewer.data["bugs"][0]["what"],
            "beat 1 missed: never saw the app"
        );

        let critique = call(ToolVerb::Look, json!({ "mode": "critique" })).await;
        let critique = critique.expect("critique packet");
        let text = std::fs::read_to_string(critique.data["packet"].as_str().expect("packet.txt"));
        let text = text.expect("read");
        assert!(text.starts_with("Video s1, 5 s"));
        // The motion trace from the quality model ends the critique packet.
        let trace = text
            .split_once("Motion trace (from the model, 0.5 s a line):\nmotion s1 0\u{2013}5s")
            .map(|(_, rest)| rest);
        assert!(trace.is_some_and(|t| t.contains(" quiet | ")), "{text}");
        assert!(critique.data["images"][0]["data"].is_string());
        let line = "P0 t=1 · title · nothing to read → add the app name at 1 s · the color";
        let round = notes(json!({ "action": "critique", "rev": rev, "lines": [line] })).await;
        let round = round.expect("critic round");
        assert!(round.text.contains("fix list"), "{}", round.text);
        assert_eq!(
            round.next.as_deref(),
            Some("edit {ops:[\"<the edit for: add the app name at 1 s>\"]}")
        );

        let verdict =
            json!({ "action": "verdict", "rev": rev, "words": "clear and quick", "best": true });
        let bar = notes(verdict).await.expect("verdict");
        assert!(
            bar.text.starts_with("bar saved: Viewer rev"),
            "{}",
            bar.text
        );
    }

    #[tokio::test]
    async fn perf_budget_readonly_verbs_never_write_store() {
        let _exclusive = perf_gate().write().await;
        let ws = TempWorkspace::new("perf-budget");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Perf Budget").await;

        // Warm caches once.
        let _ = svc
            .call(ToolVerb::Status, json!({ "project": pid }), caller.clone())
            .await
            .expect("warm status");

        // Verify read-only verbs perform 0 store writes and <= 1 state write.
        for (verb, payload) in [
            (ToolVerb::Status, json!({ "project": pid })),
            (ToolVerb::Inspect, json!({ "project": pid })),
            (ToolVerb::Check, json!({ "project": pid })),
            (
                ToolVerb::History,
                json!({ "project": pid, "action": "list" }),
            ),
        ] {
            let before = global_perf_counters().snapshot();
            let resp = svc
                .call(verb, payload, caller.clone())
                .await
                .expect("readonly call");
            assert!(resp.ok);
            let after = global_perf_counters().snapshot();
            let delta = after.delta(&before);
            assert_eq!(
                delta.store_writes,
                0,
                "{} must not write store.json",
                verb.as_str()
            );
            assert!(
                delta.state_writes <= 1,
                "{} wrote agent state {} times (budget <= 1)",
                verb.as_str(),
                delta.state_writes
            );
        }

        // Verify edit writes store.json exactly once and agent state <= 2 times.
        let before_edit = global_perf_counters().snapshot();
        let edit_resp = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Perf Box", "width": 100, "height": 60 }] }),
                caller,
            )
            .await
            .expect("edit");
        assert!(edit_resp.ok);
        let edit_delta = global_perf_counters().snapshot().delta(&before_edit);
        assert_eq!(
            edit_delta.store_writes, 1,
            "edit must write store.json once"
        );
        assert!(
            edit_delta.state_writes <= 2,
            "edit wrote agent state {} times (budget <= 2)",
            edit_delta.state_writes
        );
    }

    async fn check_rules(svc: &AgentService, pid: &str) -> Vec<String> {
        let resp = svc
            .call(
                ToolVerb::Check,
                json!({ "project": pid }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("check");
        assert!(resp.ok);
        resp.data["findings"]
            .as_array()
            .expect("findings")
            .iter()
            .filter_map(|f| f["rule"].as_str().map(str::to_string))
            .collect()
    }

    /// `look source` names the pairs once there are two videos, the pairs come as a picture with
    /// codes, and `match_cut` puts one in the scene. Two clips with the same lines in other
    /// colors match without the kino-measure helper too.
    #[tokio::test]
    async fn two_clips_that_line_up_are_found_and_cut_together() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("match-cut");
        let svc = &ws.service();
        let created = svc.store().create_project(create_document(), None).await;
        let pid = created.expect("project").document.id;
        let call = |verb: ToolVerb, mut input: Value| {
            input["project"] = json!(pid);
            async move {
                let caller = CallerContext::for_channel("test");
                svc.call(verb, input, caller).await.expect("an answer")
            }
        };
        let pairs_call = r#"look {"mode":"source","pairs":true}"#;
        for (name, hue) in [("red", 0), ("blue", 140)] {
            let file = ws.dir.join(format!("{name}.mp4"));
            let picture = format!("testsrc=s=320x180:d=4:r=12,hue=h={hue}");
            let made = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-f", "lavfi", "-i", &picture])
                .args(["-pix_fmt", "yuv420p"])
                .arg(&file)
                .status();
            assert!(made.is_ok_and(|status| status.success()));
            call(
                ToolVerb::Project,
                json!({ "action": "import", "file": file }),
            )
            .await;
            let source = call(ToolVerb::Look, json!({ "mode": "source" })).await;
            let named = source.next.as_deref() == Some(pairs_call);
            assert_eq!(named, name == "blue", "{:?}", source.next);
        }
        let found = call(ToolVerb::Look, json!({ "mode": "source", "pairs": true })).await;
        assert!(found.text.contains("\nC1 "), "{}", found.text);
        let picture = found.data["path"].as_str().expect("a picture");
        assert!(std::path::Path::new(picture).is_file());
        assert!(found.next.is_some_and(|next| next.contains("match_cut")));

        let ops = json!([
            { "op": "add_layer", "layerType": "text", "name": "title", "text": "Hi" },
            { "op": "match_cut", "pair": "C1", "at": 1 },
            { "op": "match_cut", "from": { "layer": "c1-in" }, "to": { "clip": "red.mp4", "t": 1 }, "at": 2 },
        ]);
        let made = call(ToolVerb::Edit, json!({ "ops": ops })).await;
        assert!(made.ok, "{}", made.text);
        let saved = svc.store().get_project(&pid).await.expect("read");
        let scene = saved.expect("project").document.scenes.remove(0);
        let layers: Vec<(&str, f64, f64)> = scene
            .layers
            .iter()
            .map(|l| (l.name.as_str(), l.media_start, l.media_duration))
            .collect();
        assert_eq!(layers.len(), 4, "{layers:?}");
        assert_eq!((layers[0].0, layers[0].1 + layers[0].2), ("c1-out", 1.0));
        assert_eq!(layers[1], ("c1-in", 1.0, 1.0));
        // The second cut leaves the first one as it was, though that one needed no correction.
        assert_eq!(
            found.data["pairs"][0]["to"]["t"],
            scene.layers[1].media_offset
        );
        assert_eq!((layers[2].0, layers[2].1), ("red-in", 2.0));
        assert_eq!(layers[3].0, "title");
        let seen = json!({ "mode": "frame", "times": [0.9667, 1, 1.9667, 2] });
        assert!(call(ToolVerb::Look, seen).await.ok);
    }

    #[tokio::test]
    async fn check_knows_the_media_size_from_its_record() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("check-media");
        let svc = ws.service();
        let mut doc = create_document();
        doc.scenes[0].width = 1280.0;
        doc.scenes[0].height = 720.0;
        let mut image = kino_schema::create_layer(kino_schema::LayerType::Image);
        image.src = "/api/media/ab12cd34.png".to_string();
        image.width = 1280.0;
        image.height = 720.0;
        doc.scenes[0].layers.push(image);
        let pid = svc
            .store()
            .create_project(doc, None)
            .await
            .expect("create project")
            .document
            .id;

        // No record yet: the size is unknown, so the rule has nothing to measure.
        assert!(
            !check_rules(&svc, &pid)
                .await
                .contains(&"soft_upscale".into())
        );

        // The record (as the importer writes it) says the file is 400 x 300: same revision, new answer.
        let record =
            json!({ "id": "ab12cd34.png", "name": "small.png", "width": 400, "height": 300 });
        let file = ws.dir.join("media/ab12cd34.png.json");
        std::fs::write(file, record.to_string()).expect("record");
        let after = check_rules(&svc, &pid).await;
        assert!(after.contains(&"soft_upscale".into()), "{after:?}");
    }

    #[tokio::test]
    async fn check_names_kino_own_fonts_once_a_measured_reference_is_saved() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("check-own-fonts");
        let svc = ws.service();
        let mut doc = create_document();
        let mut title = kino_schema::create_layer(kino_schema::LayerType::Text);
        title.name = "Title".to_string();
        title.text = "Night drive".to_string();
        title.font_family = "Syne".to_string();
        (title.width, title.height, title.font_size) = (900.0, 140.0, 96.0);
        doc.scenes[0].layers.push(title);
        let pid = svc
            .store()
            .create_project(doc, None)
            .await
            .expect("create project")
            .document
            .id;
        let own_font = |findings: &Value| {
            findings["findings"]
                .as_array()
                .expect("findings")
                .iter()
                .filter(|f| f["rule"] == "default_font")
                .filter_map(|f| f["message"].as_str().map(str::to_string))
                .collect::<Vec<_>>()
        };
        let check = || async {
            let resp = svc
                .call(
                    ToolVerb::Check,
                    json!({ "project": pid }),
                    CallerContext::for_channel("test"),
                )
                .await
                .expect("check");
            resp.data
        };
        // A saved link this app did not measure counts as no reference: Syne is not flagged.
        svc.agent_state()
            .update(&pid, |state| {
                state
                    .extra
                    .insert("references".into(), json!({ "saved": ["r1"] }));
            })
            .await
            .expect("saved references");
        let records = ws.dir.join("inspire/records");
        std::fs::create_dir_all(&records).expect("records dir");
        let record = |duration: f64| json!({ "id": "r1", "title": "Opener", "channel": "local file", "duration": duration });
        std::fs::write(records.join("r1.json"), record(0.0).to_string()).expect("record");
        assert!(own_font(&check().await).is_empty());
        // Once measured, kino's own family that no reference moment chose is named.
        std::fs::write(records.join("r1.json"), record(12.0).to_string()).expect("record");
        assert_eq!(
            own_font(&check().await),
            [
                "1 text layer (\"Title\") uses Syne from kino's own fonts; no reference or your words chose it."
            ]
        );

        // `seen` labels a moment a look showed; a type label's words fill the fix's font search.
        let id = "file:0123456789abcdef";
        let strips: Vec<Value> = [1.0, 3.0, 5.0, 7.0, 9.0, 11.0]
            .iter()
            .map(|at| json!({ "at": at, "kinds": [], "file": "" }))
            .collect();
        let measured = json!({ "id": id, "title": "Opener", "channel": "local file", "duration": 12.0, "strips": strips });
        let file = records.join("file-0123456789abcdef.json");
        std::fs::write(file, measured.to_string()).expect("record");
        svc.agent_state()
            .update(&pid, |state| {
                let refs = json!({ "saved": ["r1", id], "shown": { id: [3.0] } });
                state.extra.insert("references".into(), refs);
            })
            .await
            .expect("shown strips");
        let seen = |name: &str| {
            let input = json!({ "project": pid, "topic": "inspire", "name": name });
            svc.call(ToolVerb::Library, input, CallerContext::for_channel("test"))
        };
        let unseen = seen("seen file:0123456789abcdef @1 type: big").await;
        let unseen = unseen.expect("refusal");
        assert!(!unseen.ok);
        assert!(
            unseen.text.contains("you have not looked at 1 s yet"),
            "{}",
            unseen.text
        );
        assert_eq!(unseen.data["nextCall"]["input"]["t"], 1.0);
        let wrong = seen("seen file:0123456789abcdef @3 typo: big").await;
        let wrong = wrong.unwrap_err().to_string();
        assert!(wrong.contains("kinds are type, overlay"), "{wrong}");
        let words = "Heavy condensed sans in white caps over the road";
        let labeled = seen(&format!("seen {id} @3s, type + made: {words}")).await;
        let labeled = labeled.expect("seen");
        assert_eq!(
            labeled.text,
            format!("seen {id}: 1 of 6 moments labeled (type 1, made 1).")
        );
        assert_eq!(labeled.data["nextCall"]["input"]["t"], 1.0);
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(
            state.extra["references"]["seen"][id],
            json!([{ "at": 3.0, "kinds": ["type", "made"], "words": words }])
        );
        assert_eq!(state.extra["references"]["labelsRev"], 1);
        // The check finding line carries the auto-fix with ready calls.
        let text = svc
            .call(
                ToolVerb::Check,
                json!({ "project": pid }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("check")
            .text;
        let line = text
            .lines()
            .find(|line| line.starts_with("W default_font "));
        let fix = "library {topic:\"fonts\", search:\"Heavy condensed sans in white\"}, then set_font {layerIds, family, weight}; to keep Syne: notes {action:\"brief\", fields:{style:{lines:[{text:\"Syne titles\", ref:\"<saved reference id>\", at:<seconds>}]}}} (a line at a moment of a saved reference that shows it). library {topic:\"fonts\", like:\"file:0123456789abcdef\", t:3, region:[x,y,w,h]} ranks faces by the lettering there.";
        let own = "1 text layer (\"Title\") uses Syne from kino's own fonts; no reference or your words chose it.";
        let expected = format!("W default_font L1: {own} fix: {fix}");
        assert_eq!(line, Some(expected.as_str()), "{text}");
        // An auto fix prints as the ops it sends, ids by their codes.
        let auto = "E font_fallback L1 (one try, then it goes out): \"Title\" asks for Syne 400, which is not loaded, so it draws in Inter 400. fix(auto): {\"op\":\"update_layer\",\"layerId\":\"L1\",\"properties\":{\"fontFamily\":\"Inter\",\"fontWeight\":400,\"fontStyle\":\"normal\"}}";
        assert!(text.lines().any(|line| line == auto), "{text}");
        // Check reads the label as the type rules' seenRefs (the fonts search words, the like moment).
        let entry = svc.store().get_project_readonly(&pid).await;
        let entry = entry.expect("read").expect("project");
        let facts = crate::check_facts::gather(&svc, &pid, &entry.document, &state, None);
        let moment = kino_quality::SeenRefMoment {
            at: 3.0,
            kinds: vec!["type".into(), "made".into()],
            label: None,
            words: Some(words.into()),
        };
        let expected = kino_quality::ReferenceSpec {
            id: id.into(),
            seen: vec![moment],
            ..Default::default()
        };
        assert_eq!(facts.seen_refs, [expected]);

        // `copy <project>` saves another project's references here, in the original's words.
        let other = svc.store().create_project(create_document(), None).await;
        let other = other.expect("second project").document.id;
        let copy = |name: String| {
            let input = json!({ "project": other, "topic": "inspire", "name": name });
            svc.call(ToolVerb::Library, input, CallerContext::for_channel("test"))
        };
        let copied = copy(format!("copy {pid}")).await.expect("copy");
        let take = "library {topic:\"inspire\", name:\"save r1\", take:\"<structure, pacing, type, color, transitions or sound: what this edit takes>\"}";
        assert_eq!(
            copied.text,
            format!(
                "Copied 2 saved references from {pid} to {other} (2 saved): r1, {id}. Say what this edit takes from r1 (and 1 more): {take}."
            )
        );
        assert_eq!(copied.data["noTake"], json!(["r1", id]));
        let unknown = copy("copy nowhere".into()).await.expect("refusal");
        assert_eq!(unknown.error_code.as_deref(), Some("unknown_project"));
        assert!(unknown.text.contains("; there is no project \"nowhere\"."));

        // `forget <n>` takes a search off the project's numbered list, listed with no search.
        svc.agent_state()
            .update(&other, |draft| {
                draft.extra.insert(
                    "refSearches".into(),
                    json!([
                    { "n": 1, "query": "night drive edit", "kind": "videos", "ids": ["yt:a"] },
                    { "n": 2, "query": "city loop", "kind": "shorts", "ids": [] }]),
                );
            })
            .await
            .expect("searches");
        let listed = copy(String::new()).await.expect("list");
        assert!(
            listed.text.starts_with("inspire searches (name:\"forget <n>\" removes one): 1) \"night drive edit\" 1 found · 2) shorts \"city loop\" 0 found\n"),
            "{}",
            listed.text
        );
        let forgot = copy("forget 2".into()).await.expect("forget");
        assert_eq!(forgot.text, "Forgot search 2 (\"city loop\").");
        let missing = copy("forget 9".into()).await;
        assert!(
            format!("{missing:?}").contains("There is no search 9 in this project: they are 1."),
            "{missing:?}"
        );
        let state = svc.agent_state().read(&other).await.expect("state");
        assert_eq!(crate::inspire_sounds::next_search(&state), 3);
    }

    #[tokio::test]
    async fn frame_shot_frames_a_video_from_its_media_record_and_burned_marks() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("frame-shot");
        let svc = ws.service();
        let mut doc = create_document();
        doc.scenes[0].width = 1280.0;
        doc.scenes[0].height = 720.0;
        let mut clip = kino_schema::create_layer(kino_schema::LayerType::Video);
        clip.name = "Clip".to_string();
        clip.src = "/api/media/ab12cd34.mp4".to_string();
        (clip.x, clip.y, clip.width, clip.height) = (100.0, 100.0, 640.0, 360.0);
        let drift = json!({ "kind": "custom", "id": "drift", "name": "Drift", "start": 0, "duration": 1,
            "easing": "linear", "from": { "x": 100 }, "to": { "x": 200 } });
        clip.animations
            .push(serde_json::from_value(drift).expect("animation"));
        doc.scenes[0].layers.push(clip);
        let pid = svc
            .store()
            .create_project(doc, None)
            .await
            .expect("create project")
            .document
            .id;
        let frame = json!({ "project": pid, "ops": [{ "op": "frame_shot", "layer": "Clip" }] });

        // Not in the media library: refused with the original's words.
        let missing = Box::pin(edit_call(&svc, frame.clone())).await;
        assert!(
            !missing.ok
                && missing
                    .text
                    .contains("frame_shot needs Clip's file in kino's media library"),
            "{}",
            missing.text
        );

        // The record gives the size; no people scan yet, and the drift still moves the old box.
        let record_file = ws.dir.join("media/ab12cd34.mp4.json");
        let record =
            json!({ "id": "ab12cd34.mp4", "name": "clip.mp4", "width": 1920, "height": 1080 });
        std::fs::write(&record_file, record.to_string()).expect("record");
        let filled = Box::pin(edit_call(&svc, frame.clone())).await;
        assert!(filled.ok, "{}", filled.text);
        for note in [
            "frame_shot Clip: filled the frame (1280×720 at 0, 0)",
            "frame_shot Clip: no faces measured for this file yet",
            "frame_shot Clip: 1 animation on it still move or scale the layer",
        ] {
            assert!(filled.text.contains(note), "{note}: {}", filled.text);
        }

        // A logo burned into the top-right corner: the crop zooms past it.
        let marked = json!({ "id": "ab12cd34.mp4", "name": "clip.mp4", "width": 1920, "height": 1080,
            "footage": { "marks": [{ "box": [0.88, 0.04, 0.08, 0.06], "where": "top-right" }] } });
        std::fs::write(&record_file, marked.to_string()).expect("marked record");
        let past = Box::pin(edit_call(&svc, frame.clone())).await;
        assert!(
            past.ok
                && past.text.contains(
                    "frame_shot Clip: the mark burned into its top-right stays outside the crop ("
                ),
            "{}",
            past.text
        );
        let again = Box::pin(edit_call(&svc, frame)).await;
        assert!(
            again
                .text
                .contains("frame_shot Clip: already framed (kino's crop is where it is)"),
            "{}",
            again.text
        );
    }

    #[tokio::test]
    async fn check_holds_the_video_to_the_brief_length() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("check-length");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Length").await;
        assert!(!check_rules(&svc, &pid).await.contains(&"assertions".into()));

        // The brief promises 30 s; the scene is 5 s.
        svc.agent_state()
            .update(&pid, |state| {
                state.brief = Some(json!({ "length": { "seconds": 30.0 } }));
            })
            .await
            .expect("brief");
        assert!(check_rules(&svc, &pid).await.contains(&"assertions".into()));
    }

    #[test]
    fn footage_scans_are_kept_read_and_pruned_least_recently_used_first() {
        use crate::footage_scans::{
            SCAN_VERSION, keep_scan, prune_scans, read_scan, scan_id_of, scans_folder,
        };
        let ws = TempWorkspace::new("scans");
        let folder = scans_folder(&ws.dir);
        let scan = |id: &str| json!({ "version": SCAN_VERSION, "id": id, "shots": [{ "n": 1 }] });
        for id in ["a", "b", "c"] {
            assert!(
                keep_scan(&ws.dir, id, &scan(id), &[])
                    .expect("kept")
                    .is_empty()
            );
        }
        std::fs::write(folder.join("b.jpg"), b"sheet").expect("sheet");
        assert!(keep_scan(&ws.dir, "../x", &scan("x"), &[]).is_err());
        assert_eq!(scan_id_of("clip:c"), "c");
        // Used times: a oldest, then b, then c.
        let at = |id: &str, seconds: u64| {
            let file = std::fs::File::options()
                .write(true)
                .open(folder.join(format!("{id}.json")))
                .expect("open");
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
            file.set_modified(time).expect("mtime");
        };
        at("a", 100);
        at("b", 200);
        at("c", 300);
        // Over 2 files: b goes whole (its sheet too), a is kept, and then the folder fits.
        assert_eq!(prune_scans(&ws.dir, &["a".to_string()], 2, u64::MAX), ["b"]);
        assert!(!folder.join("b.jpg").exists());
        // Reading a marks it used, so c is now the least recently used.
        assert_eq!(read_scan(&ws.dir, "a").expect("a")["id"], "a");
        assert_eq!(prune_scans(&ws.dir, &[], 1, u64::MAX), ["c"]);
        assert!(read_scan(&ws.dir, "c").is_none());
        // A changed file is parsed again, not served from memory.
        std::fs::write(folder.join("a.json"), b"{\"id\":\"a2\",\"shots\":[]}").expect("rewrite");
        assert_eq!(read_scan(&ws.dir, "a").expect("a")["id"], "a2");
    }

    /// library {topic:"footage", source:"youtube"} asks yt-dlp (a stub) for 20 results, drops
    /// edits, reactions and streams over 3 h, ranks verified and named channels first and keeps
    /// the candidates as F codes; scan downloads the stretch at 360p, measures and ranks its shots
    /// and saves the scan (keep_scan), which a repeat reuses; note and the list follow. Offline,
    /// the search is refused.
    #[cfg(unix)]
    #[tokio::test]
    async fn footage_finder_searches_scans_and_lists_youtube_videos() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("footage-finder");
        std::fs::create_dir_all(ws.dir.join("bin")).expect("bin");
        // 6 s at 320x180: a moving test pattern, then a flat orange shot.
        let clip = ws.dir.join("clip.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg("testsrc=size=320x180:rate=25:duration=3")
            .args([
                "-f",
                "lavfi",
                "-i",
                "color=c=orange:size=320x180:rate=25:duration=3",
            ])
            .args([
                "-filter_complex",
                "[0][1]concat=n=2:v=1:a=0",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&clip)
            .status();
        if !made.is_ok_and(|status| status.success()) {
            return; // No ffmpeg on this machine.
        }
        let line =
            |id: &str, title: &str, channel: &str, seconds: u32, extra: serde_json::Value| {
                let mut entry = json!({ "id": id, "title": title, "channel": channel,
                "duration": seconds, "url": format!("https://www.youtube.com/watch?v={id}"),
                "view_count": 5000 });
                for (key, value) in extra.as_object().expect("extra") {
                    entry[key] = value.clone();
                }
                entry.to_string()
            };
        let found = [
            line(
                "vidAAAAAAA1",
                "Show fight scene raw 4K",
                "Small Fan",
                6,
                json!({ "view_count": 50 }),
            ),
            line("vidCCCCCCC3", "Show fight AMV", "Editor", 90, json!({})),
            line(
                "vidBBBBBBB2",
                "Show fight",
                "Big Studio",
                600,
                json!({ "channel_is_verified": true, "channel_follower_count": 2_000_000 }),
            ),
            line(
                "vidDDDDDDD4",
                "Reacting to show fight",
                "Watcher",
                900,
                json!({}),
            ),
            line(
                "vidEEEEEEE5",
                "Clips for edits show fight",
                "Show Clips",
                30,
                json!({}),
            ),
            line(
                "vidFFFFFFF6",
                "Show fight full stream",
                "Streamer",
                20000,
                json!({}),
            ),
        ];
        let results = ws.dir.join("results.jsonl");
        std::fs::write(&results, found.join("\n")).expect("results");
        let probe = json!({ "id": "vidAAAAAAA1", "title": "Show fight scene raw 4K", "duration": 6,
            "formats": [{ "vcodec": "h264", "height": 360 }] });
        let probed = ws.dir.join("probe.json");
        std::fs::write(&probed, probe.to_string()).expect("probe");
        // Captions: a tagged cue, a 0.01 s rolling cue and a cue that repeats the row before it.
        let vtt_text = "WEBVTT\n\n00:00:00.500 --> 00:00:02.500\nWe go <c>now</c> &amp; fast\n\n00:00:02.500 --> 00:00:02.510\nWe go now & fast\n\n00:00:03.500 --> 00:00:05.500\nWe go now &amp; fast\nHold the \"line\"\n";
        let parsed = crate::footage_words::parse_captions(vtt_text);
        let said_line = |start: f64, end: f64, text: &str| crate::footage_words::Line {
            start,
            end,
            text: text.to_string(),
            gloss: None,
        };
        assert_eq!(
            parsed,
            [
                said_line(0.5, 2.5, "We go now & fast"),
                said_line(3.5, 5.5, "Hold the \"line\"")
            ]
        );
        assert!(crate::footage_words::said_matches(
            "Hold the line!",
            "hold the LINE"
        ));
        // NFKD accent folding: "cafe" matches "Café" and vice versa.
        assert!(crate::footage_words::said_matches(
            "Un café, señor",
            "cafe senor"
        ));
        assert!(crate::footage_words::said_matches("cafe", "Café"));
        // listening budget: whole windows up to 120 s, the first always, the rest counted as left.
        assert_eq!(
            crate::footage_spoken::spoken_budget(
                &[(0.0, 100.0), (100.0, 130.0), (130.0, 140.0)],
                120.0
            ),
            (vec![(0.0, 100.0), (130.0, 140.0)], 30)
        );
        assert!(!crate::footage_words::said_matches(
            "Hold on",
            "hold the line"
        ));
        assert_eq!(
            crate::footage_words::says_text(&parsed, 3.0, 3.0),
            "says \"Hold the 'line'\" 0.5-2.5 s"
        );
        assert_eq!(crate::footage_words::says_text(&parsed, 3.0, 1.0), "");
        // A logo in one corner of every read shot is a mark; subtitles in one shot are not.
        let logo = [0.02, 0.03, 0.1, 0.04];
        let mut read: Vec<Option<Vec<[f64; 4]>>> = vec![Some(vec![logo]); 4];
        read.push(Some(vec![logo, [0.3, 0.8, 0.4, 0.06]]));
        read.push(None);
        assert_eq!(
            crate::footage_finder::scan_marks(&read),
            [json!({ "where": "top-left", "box": [0.0, 0.0, 0.125, 0.083], "share": 1.0 })]
        );
        assert_eq!(
            crate::footage_finder::scan_marks(&read[..2]),
            Vec::<serde_json::Value>::new()
        );
        // A shot's figure: the body seen on a quarter of the frames read is its figure; less is
        // none (null); a shot whose frames never read people has no figure key.
        let body = [0.3, 0.2, 0.2, 0.7];
        let people = |t: f64, found: &[[f64; 4]]| json!({ "t": t, "luma": 0.5, "people": found });
        let samples = [
            people(0.0, &[body]),
            people(0.5, &[]),
            people(1.0, &[]),
            people(1.5, &[]),
            people(2.0, &[body]),
            people(2.5, &[]),
            people(3.0, &[]),
            people(3.5, &[]),
            people(4.0, &[]),
            json!({ "t": 5.0, "luma": 0.5 }),
        ];
        let facts = |start, end| crate::footage_finder::shot_facts(start, end, &samples, &[]);
        assert_eq!(
            facts(0.0, 2.0)["figure"],
            json!({ "kind": "figure", "box": body, "share": 0.14, "seen": 0.25 })
        );
        assert_eq!(
            facts(2.0, 4.5).get("figure"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(facts(5.0, 6.0).get("figure"), None);
        let vtt = ws.dir.join("captions.vtt");
        std::fs::write(&vtt, vtt_text).expect("vtt");
        let log = ws.dir.join("yt-dlp.log");
        let stub = ws.dir.join("bin").join("yt-dlp");
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> '{log}'\nfor a in \"$@\"; do\n  if [ \"$a\" = --flat-playlist ]; then cat '{results}'; exit 0; fi\n  if [ \"$a\" = -j ]; then cat '{probed}'; exit 0; fi\ndone\nprev=''\nfor a in \"$@\"; do\n  if [ \"$prev\" = -o ]; then out=\"$a\"; fi\n  if [ \"$prev\" = --download-sections ]; then sec=\"$a\"; fi\n  prev=\"$a\"\ndone\ncase \"$out\" in *take.*) s=\"${{sec#\\*}}\"; cp '{clip}' \"$(dirname \"$out\")/take.${{s%%-*}}.mp4\"; exit 0;; esac\ncase \"$out\" in */cap.*) cp '{vtt}' \"$(dirname \"$out\")/cap.vidAAAAAAA1.en.vtt\"; exit 0;; esac\ncp '{clip}' \"$(dirname \"$out\")/scan.0.mp4\"\n",
            log = log.display(),
            results = results.display(),
            probed = probed.display(),
            clip = clip.display(),
            vtt = vtt.display(),
        );
        std::fs::write(&stub, script).expect("stub");
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let mut cfg = ServiceConfig::new(&ws.dir);
        cfg.ytdlp = Some(stub.clone());
        let svc = AgentService::open(cfg).expect("open AgentService");
        let pid = create_sample_project(&svc, "Footage").await;
        let call = async |mut input: serde_json::Value| {
            input["project"] = json!(pid);
            svc.call(ToolVerb::Library, input, CallerContext::for_channel("test"))
                .await
                .expect("library")
        };
        let search = json!({ "topic": "footage", "search": "show fight", "source": "youtube",
            "want": "two people" });
        let listed = call(search).await;
        let lines: Vec<&str> = listed.text.lines().collect();
        assert_eq!(
            lines,
            [
                "Found 3 for \"show fight\"; want: \"two people\":",
                "F1 Big Studio (verified) · 10:00 · \"Show fight\"",
                "F2 Show Clips · 0:30 · \"Clips for edits show fight\"",
                "F3 Small Fan · 0:06 · \"Show fight scene raw 4K\" · doubt: few views, upscaled?",
                "Dropped 3: 1 edits, 1 reactions, 1 over 3 h.",
                "Scan one to see its best shots (it waits up to about 50 s).",
            ],
            "{}",
            listed.text
        );
        assert_eq!(
            listed.next.as_deref(),
            Some("library {\"topic\":\"footage\",\"scan\":\"top\"}")
        );
        let asked = std::fs::read_to_string(&log).expect("log");
        assert!(asked.contains("ytsearch20:show fight"), "{asked}");
        let state = svc.agent_state().read(&pid).await.expect("state");
        assert_eq!(
            state.extra["footage"]["candidates"]
                .as_array()
                .map(Vec::len),
            Some(3)
        );
        // The same search within 24 h answers from today's search: YouTube is not asked again.
        let again =
            call(json!({ "topic": "footage", "search": "Show  Fight", "source": "youtube" })).await;
        assert!(
            again.text.starts_with(
                "Found 3 for \"show fight\" (from today's search); want: \"two people\":\n"
            ),
            "{}",
            again.text
        );
        let asked = std::fs::read_to_string(&log).expect("log");
        assert_eq!(asked.matches("ytsearch20:").count(), 1, "{asked}");
        assert_eq!(
            std::fs::read_dir(ws.dir.join("footage/cache"))
                .map(Iterator::count)
                .ok(),
            Some(1)
        );
        // scan:"all" reads saved scans only; with none it says so.
        let none = call(json!({ "topic": "footage", "scan": "all" })).await;
        assert_eq!(
            none.text,
            "No scanned video in this project yet, so no shot to filter: library {\"topic\":\"footage\",\"scan\":\"top\"}"
        );
        // A saved scan of F1: scan:"all" narrows and orders its shots, says what it left out and
        // why, and the import of the first match is next.
        let face = |b: [f64; 4]| json!({ "kind": "face", "box": b, "share": b[2] * b[3] });
        let f1_shots = json!([
            { "n": 1, "start": 0.0, "end": 2.0, "luma": 0.6, "face": 1, "score": 5,
                "subject": face([0.4, 0.1, 0.2, 0.3]), "flags": [] },
            { "n": 2, "start": 2.0, "end": 3.0, "luma": 0.2, "face": 1, "score": 9,
                "subject": face([0.1, 0.4, 0.05, 0.1]), "flags": [] },
            { "n": 3, "start": 3.0, "end": 6.0, "luma": 0.9, "score": 7, "flags": [],
                "subject": { "kind": "saliency", "box": [0.6, 0.6, 0.3, 0.3], "share": 0.09 } },
            { "n": 4, "start": 6.0, "end": 7.0, "score": 1, "flags": [] },
        ]);
        let f1_scan = json!({ "version": 5, "id": "yt-vidBBBBBBB2", "shots": f1_shots,
            "vision": { "faces": true, "text": true, "flow": false, "people": false } });
        crate::footage_scans::keep_scan(&ws.dir, "yt-vidBBBBBBB2", &f1_scan, &[]).expect("scan");
        svc.agent_state()
            .update(&pid, |state| {
                let footage = state.extra.get_mut("footage").expect("footage");
                let list = footage["candidates"].as_array_mut().expect("candidates");
                let f1 = list.iter_mut().find(|c| c["code"] == "F1").expect("F1");
                f1["scan"] = json!({ "id": "yt-vidBBBBBBB2", "shots": 4 });
            })
            .await
            .expect("state");
        let narrowed = call(json!({ "topic": "footage", "scan": "all", "sort": "dark",
            "filter": { "brighter": 100, "scale": ["close", "medium"], "bogus": 1 } }))
        .await;
        let lines: Vec<&str> = narrowed.text.lines().collect();
        assert_eq!(
            lines[..2],
            [
                "1 scanned video, saved scans (nothing downloaded). Filter brighter:100 scale:[\"close\",\"medium\"], sorted by dark. 1 kept no light (an older scan) and are left out. 2 have no figure or face box and are left out. Not known, left out: bogus:1 (filter: face, speech, brighter, darker, longer, shorter, bigger, figure, scale, height, room, moving; sort: light, dark, length, size, motion, time, wide, close, room). 1 match.",
                "Per video: F1: 1 of 4",
            ],
            "{}",
            narrowed.text
        );
        assert!(
            lines[2].starts_with("F1.1 0:00.0-0:02.0 2.0s motion 0 light 153 face 1 (top, 6% of frame) close (face 30% high, top, room 94%)"),
            "{}",
            narrowed.text
        );
        assert_eq!(
            lines[3],
            "want \"two people\": a face and a figure in one frame at medium or wider (a face under 25% of the frame's height, a starting guess; the place itself is not measured): not measured in the 1 scanned video. Not read: F1 figures not read in this scan."
        );
        assert_eq!(
            narrowed.next.as_deref(),
            Some("project {\"action\":\"import\",\"file\":\"F1\",\"options\":{\"shots\":[1]}}")
        );
        // A key the scan never measured leaves that video out, never counted as no.
        let unmeasured = call(json!({ "topic": "footage", "scan": "all",
            "filter": { "moving": "still" } }))
        .await;
        assert!(
            unmeasured.text.starts_with("1 scanned video, saved scans (nothing downloaded). No filter. 0 matches.\nPer video: F1: not measured (no optical flow in this scan), left out"),
            "{}",
            unmeasured.text
        );
        // The video's song: its saved beats and shape say how many shots it needs.
        assert_eq!(crate::footage_needs::song_needs(&svc, &pid).await, None);
        let song_id = "60-0001.wav";
        let song_record: kino_store::MediaRecord = serde_json::from_value(json!({
            "id": song_id, "src": format!("/api/media/{song_id}"), "name": "Song.wav",
            "mime": "audio/wav", "projectId": pid, "duration": 30.0,
            "credit": { "id": "music:1", "title": "Song" },
        }))
        .expect("record");
        svc.media()
            .write_record(song_id, &song_record)
            .await
            .expect("record");
        let song_file = svc.media().media_path(song_id);
        std::fs::write(&song_file, b"RIFF").expect("song");
        let sidecar = |suffix: &str, value: serde_json::Value| {
            std::fs::write(
                format!("{}{suffix}", song_file.display()),
                value.to_string(),
            )
            .expect("sidecar");
        };
        sidecar(".beats", json!({ "bpm": 120.0, "confidence": 0.9 }));
        sidecar(
            ".song",
            json!({ "version": 7, "seconds": 30.0, "sections": [
                { "at": 0.0, "kind": "build" }, { "at": 10.0, "kind": "drop" },
                { "at": 20.0, "kind": "outro" },
            ] }),
        );
        let need = crate::footage_needs::song_needs(&svc, &pid)
            .await
            .expect("need");
        assert_eq!((need.shots, need.import), (18, 27));
        assert_eq!(
            crate::footage_needs::need_line(&need),
            "The song (120 bpm) needs about 18 shots: 10 on the drop (a cut every 2 beats, high motion), 8 on builds and lyrics (every 4 to 8 beats, calm faces). Import 1.5x: about 27."
        );

        // YouTube scans require a runtime (deno, node, or bun) for yt-dlp.
        let runtime = crate::ref_fetch::js_runtime(&crate::ref_fetch::tool_folders());
        if runtime.is_some() {
            let scanned = Box::pin(call(json!({ "topic": "footage", "scan": "F3" }))).await;
            assert!(
                scanned
                    .text
                    .starts_with("F3 \"Show fight scene raw 4K\" · scanned 0:06 of 0:06 · ")
                    && scanned.text.contains("\nThe image model did not run, so \"two people\" was not looked for: shots rank on motion, faces and clean frames.")
                    && scanned.text.contains("\nStills: look {mode:\"source\", ref:\"F3\"}"),
                "{}",
                scanned.text
            );
            let asked = std::fs::read_to_string(&log).expect("log");
            assert!(
                // The whole video is one plain download, not a stretch read through ffmpeg.
                asked.contains("-S res:360") && !asked.contains("--download-sections"),
                "{asked}"
            );
            let saved = crate::footage_scans::read_scan(&ws.dir, "yt-vidAAAAAAA1").expect("scan");
            let shots = saved["shots"].as_array().expect("shots");
            assert!(
                saved["version"] == 5 && saved["model"].is_null() && !shots.is_empty(),
                "{saved}"
            );
            assert_eq!(scanned.data["shots"][0]["n"], shots[0]["n"]);
            // The scan keeps a sheet of its best stills; look source ref cuts it back into them.
            let sheet = saved["sheet"].as_array().expect("sheet");
            assert!(
                !sheet.is_empty()
                    && sheet.len() <= 12
                    && ws.dir.join("footage/scans/yt-vidAAAAAAA1.jpg").is_file(),
                "{saved}"
            );
            assert_eq!(saved["stills"].as_array().map(Vec::len), Some(shots.len()));
            let look = json!({ "mode": "source", "ref": "F3", "project": pid });
            let looked = svc
                .call(ToolVerb::Look, look, CallerContext::for_channel("test"))
                .await
                .expect("look");
            let head = format!(
                "F3 \"Show fight scene raw 4K\" shot sheet: the best {} shot",
                sheet.len()
            );
            assert!(
                looked.ok
                    && looked.text.starts_with(&head)
                    && looked.data["labels"].as_array().map(Vec::len) == Some(sheet.len())
                    && looked.data["labels"][0]
                        .as_str()
                        .is_some_and(|l| l.starts_with(&format!("F3.{} 0:0", sheet[0])))
                    && looked.data["path"]
                        .as_str()
                        .is_some_and(|p| std::path::Path::new(p).is_file())
                    && looked.next.as_deref().is_some_and(|n| n.starts_with(
                        "project {\"action\":\"import\",\"file\":\"F3\",\"options\":{\"shots\":["
                    )),
                "{} | {:?}",
                looked.text,
                looked.next
            );
            // The video's captions: each shot says its lines, and the lines list the shots.
            assert!(
                scanned
                    .text
                    .contains("\nLines (en, captions):\n0:01 \"We go now & fast\" (F3.")
                    && scanned.text.contains(" says: \""),
                "{}",
                scanned.text
            );
            assert!(ws.dir.join("footage/captions/vidAAAAAAA1.json").is_file());
            let again = Box::pin(call(json!({ "topic": "footage", "scan": "F3",
                "said": "hold the line" })))
            .await;
            assert!(
                again.text.starts_with(
                    "F3: already on this computer: reused (its scan is saved here, nothing downloaded).\n"
                ),
                "{}",
                again.text
            );
            // Asked words: the line that says them is the next import, with 0.3 s each side.
            assert_eq!(
                again.next.as_deref(),
                Some(
                    "project {\"action\":\"import\",\"file\":\"F3\",\"options\":{\"from\":3.2,\"to\":5.8}}"
                ),
                "{}",
                again.text
            );
            assert_eq!(again.data["captions"]["hits"], 1);
            let asked = std::fs::read_to_string(&log).expect("log");
            assert_eq!(asked.matches("--write-subs").count(), 1, "{asked}");
            // The song's need is said, and data.song carries it.
            assert!(
                again
                    .text
                    .contains("\nThe song (120 bpm) needs about 18 shots: "),
                "{}",
                again.text
            );
            assert_eq!(again.data["song"]["import"], 27);
            // filter and sort narrow the listed shots (and so the import call).
            let filtered = Box::pin(call(json!({ "topic": "footage", "scan": "F3",
                "filter": { "shorter": 100 }, "sort": "time" })))
            .await;
            assert!(
                filtered
                    .text
                    .contains("\nFilter shorter:100, sorted by time: ")
                    && filtered.data["listed"] == json!(shots.len()),
                "{}",
                filtered.text
            );
            // A mark burned into the video: the import says where and how to crop it out.
            let mut marked = (*saved).clone();
            marked["marks"] = json!([{ "where": "top-left", "box": [0.02, 0.03, 0.16, 0.06],
                "share": 1.0 }]);
            crate::footage_scans::keep_scan(&ws.dir, "yt-vidAAAAAAA1", &marked, &[])
                .expect("keep scan");

            // The scan's next imports its best clean shots; the import downloads the shot's
            // stretch at 1080p at most and keeps the credit and F code with the clip.
            assert!(
                scanned.next.as_deref().is_some_and(|next| next.starts_with(
                    "project {\"action\":\"import\",\"file\":\"F3\",\"options\":{\"shots\":["
                )),
                "{:?}",
                scanned.next
            );
            let first = shots[0]["n"].clone();
            let import = async || {
                Box::pin(svc.call(
                    ToolVerb::Project,
                    json!({ "project": pid, "action": "import", "file": "F3",
                        "options": { "shots": [first.clone()] } }),
                    CallerContext::for_channel("test"),
                ))
                .await
                .expect("import")
            };
            let imported = import().await;
            assert!(
                imported
                    .text
                    .starts_with("Imported 1 clip of F3 \"Show fight scene raw 4K\" (")
                    && imported.text.contains(" says \"")
                    && imported.text.contains("\nNote: a mark is burned into this clip's top-left (2 to 18% across, 3 to 9% down). Pick a clean clip (library {topic:\"footage\"} lists marked ones last), or crop it out: ")
                    && imported.text.contains(
                        "\ncredit kept with each file: \"Show fight scene raw 4K\" by Small Fan (https://www.youtube.com/watch?v=vidAAAAAAA1)"
                    ),
                "{}",
                imported.text
            );
            let asked = std::fs::read_to_string(&log).expect("log");
            assert!(
                asked.contains("-S res:1080")
                    && asked.contains("bv*[height<=1080]+ba/b[height<=1080]"),
                "{asked}"
            );
            let id = imported.data["media"][0]["id"].as_str().expect("media id");
            let record = svc
                .media()
                .read_all_records()
                .expect("records")
                .into_iter()
                .find(|r| r.id == id)
                .expect("record");
            assert_eq!(record.extra["footage"]["candidate"], "clip:yt-vidAAAAAAA1");
            assert_eq!(record.extra["footage"]["shot"], first);
            assert_eq!(record.extra["credit"]["title"], "Show fight scene raw 4K");
            let state = svc.agent_state().read(&pid).await.expect("state");
            let entry = &state.extra["footage"]["candidates"]
                .as_array()
                .expect("candidates")
                .iter()
                .find(|c| c["code"] == "F3")
                .expect("F3")["imported"];
            assert!(
                entry["seconds"].as_f64().is_some_and(|s| s > 0.0),
                "{entry}"
            );
            // The same shot again is the clip already cut: nothing is downloaded twice.
            let again = import().await;
            assert!(
                again
                    .text
                    .contains("; all already on this computer: reused, nothing downloaded:"),
                "{}",
                again.text
            );
            // Only scanned footage imports.
            let unscanned = Box::pin(svc.call(
                ToolVerb::Project,
                json!({ "project": pid, "action": "import", "file": "F2.2" }),
                CallerContext::for_channel("test"),
            ))
            .await
            .expect("unscanned");
            assert_eq!(unscanned.error_code.as_deref(), Some("not_ready"));

            // A video with no captions: the scan says how said:"..." listens here, once.
            std::fs::write(
                ws.dir.join("footage/captions/vidAAAAAAA1.json"),
                json!({ "at": chrono::Utc::now().timestamp_millis(),
                    "languages": crate::footage_words::default_languages() })
                .to_string(),
            )
            .expect("no captions");
            // A line a studied reference says follows it, as a ready said: call.
            let heard: crate::references::RefRecord = serde_json::from_value(json!({
                "id": "yt:refAAAAAAA1", "title": "Ref", "channel": "Maker",
                "heard": { "lines": [{ "at": 4.26, "to": 6.0,
                    "text": "Nobody moves until I say so, right?" }] } }))
            .expect("record");
            crate::references::write_record(&ws.dir, &heard).expect("write record");
            let searches = |ids: Value| {
                svc.agent_state().update(&pid, move |draft| {
                    draft.extra.insert(
                        "refSearches".into(),
                        json!([{ "n": 1, "query": "q", "kind": "videos", "ids": ids }]),
                    );
                })
            };
            searches(json!(["yt:refAAAAAAA1"])).await.expect("searches");
            let bare = Box::pin(call(
                json!({ "topic": "footage", "scan": "F3", "said": "" }),
            ))
            .await;
            assert!(
                bare.text.ends_with(&format!(
                    "\nNo captions on this video. {}\nA line your reference yt:refAAAAAAA1 says \
                     at 4.3 s (a voice or the song): library {{\"topic\":\"footage\",\"scan\":\
                     \"F3\",\"said\":\"Nobody moves until I say so\"}}",
                    crate::footage_spoken::LISTEN_HINT
                )),
                "{}",
                bare.text
            );
            searches(json!([])).await.expect("searches");
            // said:"..." listens to the scanned stretch here; a stretch heard before is kept per
            // video (no download, no whisper), and a line in another language matches by its gloss.
            let windows = &saved["windows"];
            let (from, to) = (windows[0]["start"].clone(), windows[0]["end"].clone());
            std::fs::create_dir_all(ws.dir.join("footage/spoken")).expect("spoken");
            std::fs::write(
                ws.dir.join("footage/spoken/vidAAAAAAA1.json"),
                json!({ "at": 0, "stretches": [{ "start": from, "end": to, "language": "es",
                    "lines": [{ "start": 3.6, "end": 5.4, "text": "Un café, por favor",
                        "gloss": "A coffee, please" }] }] })
                .to_string(),
            )
            .expect("kept stretch");
            let listened = Box::pin(call(json!({ "topic": "footage", "scan": "F3",
                "said": "coffee please" })))
            .await;
            assert!(
                listened.text.contains(
                    "\nLines (es, heard on this computer):\n0:04 \"Un café, por favor\" [gloss (machine, unverified): \"A coffee, please\"] (F3."
                ) && listened.text.ends_with(") says it"),
                "{}",
                listened.text
            );
            assert_eq!(listened.data["captions"]["local"], true);
            assert_eq!(listened.data["lines"][0]["gloss"], "A coffee, please");
            let unsaid = Box::pin(call(json!({ "topic": "footage", "scan": "F3",
                "said": "hold the line" })))
            .await;
            assert!(
                unsaid.text.ends_with(
                    "\nNobody says \"hold the line\" in the scanned part (listened to 6 s here)."
                ),
                "{}",
                unsaid.text
            );
            let asked = std::fs::read_to_string(&log).expect("log");
            assert!(!asked.contains("said.%(section_start)s"), "{asked}");
        }
        let noted = call(json!({ "topic": "footage",
            "note": { "id": "F2", "verdict": "no", "why": "text over every shot" } }))
        .await;
        assert_eq!(noted.text, "F2: no saved.");
        let all = call(json!({ "topic": "footage" })).await;
        assert!(
            all.text
                .starts_with("3 found videos; want: \"two people\":")
                && all
                    .text
                    .contains("\"Clips for edits show fight\" · no: text over every shot"),
            "{}",
            all.text
        );

        let away = TempWorkspace::new("footage-offline");
        let mut cfg = ServiceConfig::new(&away.dir);
        cfg.ytdlp = Some(stub);
        cfg.no_outside = true;
        let offline = AgentService::open(cfg).expect("open offline");
        let away_id = create_sample_project(&offline, "Offline").await;
        let search = json!({ "topic": "footage", "search": "show fight", "source": "youtube",
            "project": away_id });
        let refused = offline
            .call(
                ToolVerb::Library,
                search,
                CallerContext::for_channel("test"),
            )
            .await
            .expect("offline");
        assert_eq!(refused.error_code.as_deref(), Some("offline"));
    }

    #[tokio::test]
    async fn check_variety_line_offers_unused_scanned_shots_of_one_found_video() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("variety");
        let svc = ws.service();
        let mut doc = create_document();
        doc.scenes[0].duration = 12.0;
        for (index, offset) in [100.0, 200.0, 300.0, 400.0, 500.0, 600.0]
            .iter()
            .enumerate()
        {
            let id = format!("a{index}-0001.mp4");
            let record: kino_store::MediaRecord = serde_json::from_value(json!({
                "id": id, "src": format!("/api/media/{id}"), "name": format!("part {index}.mp4"),
                "mime": "video/mp4",
                "footage": { "candidate": "clip:v", "shot": index + 1, "start": offset },
                "credit": { "id": "clip:v", "title": "Found Video" },
            }))
            .expect("record");
            svc.media()
                .write_record(&id, &record)
                .await
                .expect("record");
            let mut clip = kino_schema::create_layer(kino_schema::LayerType::Video);
            clip.name = format!("Clip {index}");
            clip.src = format!("/api/media/{id}");
            clip.media_start = index as f64 * 2.0;
            clip.media_duration = 2.0;
            doc.scenes[0].layers.push(clip);
        }
        // A song whose saved shape has its drop at 7 s, inside Clip 3's shot (6 to 8 s).
        let mut song = kino_schema::create_layer(kino_schema::LayerType::Audio);
        song.name = "Song".to_string();
        song.src = "/api/media/50-0001.wav".to_string();
        song.media_duration = 12.0;
        doc.scenes[0].layers.push(song);
        let shape = json!({ "version": 7, "sections": [
            { "at": 0.0, "kind": "intro", "weight": 1.0 }, { "at": 7.0, "kind": "drop", "weight": 1.0 },
        ] });
        let song_file = svc.media().media_path("50-0001.wav");
        std::fs::write(format!("{}.song", song_file.display()), shape.to_string()).expect("song");
        let created = svc.store().create_project(doc, None).await.expect("create");
        let pid = created.document.id.clone();
        svc.agent_state()
            .update(&pid, |state| {
                state.extra.insert(
                    "footage".to_string(),
                    json!({ "candidates": [{ "id": "clip:v", "code": "gs", "scan": true }] }),
                );
            })
            .await
            .expect("state");
        let shot = |n: u64, flags: Value| json!({ "n": n, "flags": flags, "luma": 0.5, "face": 1, "subject": { "kind": "face", "share": 0.25 } });
        let shots: Vec<Value> = (1..=6)
            .map(|n| shot(n, json!([])))
            .chain([
                shot(7, json!([])),
                shot(8, json!(["blurry"])),
                shot(9, json!(["dark"])),
            ])
            .collect();
        crate::footage_scans::keep_scan(&ws.dir, "v", &json!({ "id": "v", "shots": shots }), &[])
            .expect("scan");
        // The pool is the clean scanned shots no layer plays; a played shot's tags are its scan's.
        let state = svc.agent_state().read(&pid).await.expect("state");
        let media = crate::footage_scans::cue_media_for(&svc, &created.document, &state);
        assert_eq!(media.labels(), ["gs shot 7", "gs shot 9"]);
        assert_eq!(
            media.tags_of("/api/media/a0-0001.mp4"),
            Some(json!({ "light": 128.0, "size": 25.0, "face": true }))
        );
        let text = svc
            .call(
                ToolVerb::Check,
                json!({ "project": pid, "pixels": false }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("check")
            .text;
        let made = text.find("\nmade: ").expect("made line");
        let variety = text.find("\nvariety: 6 shots from 1 source (6 files all cut from one video; 1 effective; longest run 6 from Found Video; ").unwrap_or_else(|| panic!("{text}"));
        assert!(made < variety, "{text}");
        assert!(text.contains("offer (advice, never a gate): every shot comes from one video (Found Video): notes {action:\"needs\"} asks for other footage, and library {topic:\"footage\", search} finds other sources; unused scanned shots: gs shot 7, gs shot 9"), "{text}");
        // After it, what plays on the song's drop (sceneCueLinesFor), from the kept song shape.
        let cue = text
            .find("\non the drop at 7.00 s: layer Clip 3 (part 3.mp4) on screen since 6 s (no cut on it)")
            .unwrap_or_else(|| panic!("{text}"));
        assert!(variety < cue, "{text}");
        // The shape is kept by the file's size and modified time: a new save is read again.
        let kept = crate::timeline_ops::saved_song_shape(&song_file).expect("kept shape");
        assert_eq!(kept["sections"][1]["at"], json!(7.0));
        let moved = json!({ "version": 7, "sections": [{ "at": 10.25, "kind": "drop" }] });
        std::fs::write(format!("{}.song", song_file.display()), moved.to_string()).expect("song");
        let read = crate::timeline_ops::saved_song_shape(&song_file).expect("new shape");
        assert_eq!(read["sections"][0]["at"], json!(10.25));
        // An edit that moves a shot says the line when the scene is narrow (service-edit
        // onlyNarrow); one that moves no shot does not.
        let edit = |ops: Value| {
            let svc = &svc;
            let pid = pid.clone();
            async move {
                Box::pin(edit_call(svc, json!({ "project": pid, "ops": ops })))
                    .await
                    .text
            }
        };
        let moved = edit(json!([{ "op": "update_layer", "layer": "Clip 0", "properties": { "mediaStart": 0.5 } }])).await;
        assert!(
            moved.contains("variety: 6 shots from 1 source (6 files all cut from one video"),
            "{moved}"
        );
        let renamed = edit(json!([{ "op": "update_layer", "layer": "Clip 0", "properties": { "name": "Opening" } }])).await;
        assert!(!renamed.contains("variety: "), "{renamed}");
    }

    #[tokio::test]
    async fn check_names_what_a_final_needs_its_waivers_techniques_returns_and_a_repeat() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("check-lines");
        let svc = ws.service();
        let mut doc = create_document();
        doc.scenes[0].duration = 5.0;
        for (name, start) in [("Clip 1", 0.0), ("Clip 2", 3.0)] {
            let mut clip = kino_schema::create_layer(kino_schema::LayerType::Video);
            clip.name = name.to_string();
            clip.src = "/api/media/clip.mp4".to_string();
            clip.media_start = start;
            clip.media_duration = 2.0;
            doc.scenes[0].layers.push(clip);
        }
        // Six waivers of one rule that waive nothing: stale on a whole check, a note on a scene's.
        doc.check_waivers = Some(
            ["*", "x1", "x2", "x3", "x4", "x5"]
                .iter()
                .map(|target| kino_schema::CheckWaiver {
                    code: "linear_motion".to_string(),
                    target: target.to_string(),
                    reason: "test".to_string(),
                    detail: None,
                    extra: Default::default(),
                })
                .collect(),
        );
        let created = svc.store().create_project(doc, None).await.expect("create");
        let (pid, scene) = (created.document.id, created.document.scenes[0].id.clone());
        svc.agent_state()
            .update(&pid, |state| {
                state
                    .stops
                    .push(json!({ "id": "C1", "kind": "rough", "status": "waiting", "rev": 1 }));
            })
            .await
            .expect("stop");
        let check = |input: Value| {
            let svc = &svc;
            async move {
                svc.call(ToolVerb::Check, input, CallerContext::for_channel("test"))
                    .await
                    .expect("check")
                    .text
            }
        };
        let whole = json!({ "project": pid, "pixels": false });
        let text = check(whole.clone()).await;
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[0].contains(" · a final render also needs: the person's answer to C1 in kino (notes wait), 2 saved reference edits (library inspire) · "),
            "{text}"
        );
        assert!(text.contains("\nstale waivers (nothing left to waive): linear_motion *, linear_motion x1, linear_motion x2, linear_motion x3 +2. Drop each: edit unwaive_check {code:\"linear_motion\", target:\"*\"}.\n"), "{text}");
        assert!(!text.contains("is waived 6 times"), "{text}");
        assert!(text.contains("\ntechniques: "), "{text}");
        assert!(
            text.contains("\nreturns: shot Clip 1 (file 0s) at 0 3 ×2 · first 1 s and last frame share: shot Clip 1 (file 0s)\nmade: 0% of the time, 0% of the frame area (150 frames at 30 fps; footage and found clips never count; no lettering, drawn graphic, cut-out on a new plate, particle or matte)\n"),
            "{text}"
        );
        if lines.len() > 8 {
            assert!(
                lines[1..8].iter().any(|line| line.starts_with("next: ")),
                "{text}"
            );
        }
        // The same check again: one line instead of the findings.
        let again = check(whole).await;
        assert!(
            again
                .lines()
                .nth(1)
                .is_some_and(|line| line.starts_with("Unchanged since your same check ")),
            "{again}"
        );
        // A scene's check judges no waiver stale: the six count, and the note says so.
        let one = check(json!({ "project": pid, "scene": scene, "pixels": false })).await;
        assert!(one.contains("\nnote: linear_motion is waived 6 times here: likely a kino false positive, not taste."), "{one}");
        assert!(!one.contains("a final render also needs"), "{one}");
        // A dealt deck the video leaves unused and a title in a default sans: the advice names
        // the cards and the faces to try, and one line gives the first card's call.
        let mut doc = create_document();
        doc.scenes[0].duration = 10.0;
        let mut title = kino_schema::create_layer(kino_schema::LayerType::Text);
        title.name = "Title".to_string();
        title.text = "Night drive".to_string();
        title.font_family = "Inter".to_string();
        title.font_size = 140.0;
        doc.scenes[0].layers.push(title);
        let created = svc.store().create_project(doc, None).await.expect("create");
        let pid = created.document.id;
        svc.agent_state()
            .update(&pid, |state| {
                // Locked, so the check keeps it instead of dealing again on the material.
                state.deck = Some(json!({
                    "seed": 7, "lockedBy": "compose",
                    "cards": [{ "tag": "match_cut" }, { "tag": "whip_pan" }],
                }));
            })
            .await
            .expect("deck");
        let text = check(json!({ "project": pid, "pixels": false })).await;
        assert!(
            text.contains("deck_unused (unused cards: match_cut, whip_pan)"),
            "{text}"
        );
        assert!(text.contains("unchosen_font (Inter on display text; try Apfel Grotezk (grotesk), Mazius Display (editorial-serif), Departure Mono (mono); library {topic:\"fonts\", search:\"grotesk\"} lists more)"), "{text}");
        assert!(
            text.contains("\ndeck unused: match_cut, whip_pan; first: "),
            "{text}"
        );
        // The made line counts the title as made type and names the same unused cards.
        assert!(
            text.contains("\nmade: 100% of the time, ")
                && text.contains(
                    "by time: type 100%) · deck: 2 of 2 cards unused (match_cut, whip_pan)\n"
                ),
            "{text}"
        );
        // With pixels, the returns line says how alike the first and last picture are (a still
        // title: the same picture); without a graphics adapter the line is as it was.
        let drawn = check(json!({ "project": pid, "rules": ["empty_text"] })).await;
        let alike = " · first and last picture alike: 1 (1 is the same picture)\n";
        assert!(
            drawn.contains(alike) != drawn.contains("pixel checks skipped"),
            "{drawn}"
        );
        // A style bible whose display face differs from the title on screen: the counts line names
        // the gap with both ways to close it (bibleFontGap).
        let mut doc = create_document();
        doc.scenes[0].duration = 4.0;
        let mut title = kino_schema::create_layer(kino_schema::LayerType::Text);
        (title.name, title.text) = ("Title".to_string(), "Night drive".to_string());
        (title.font_family, title.font_size) = ("Inter".to_string(), 120.0);
        (title.x, title.y, title.width, title.height) = (360.0, 440.0, 1200.0, 200.0);
        doc.scenes[0].layers.push(title);
        let pid = svc
            .store()
            .create_project(doc, None)
            .await
            .expect("create")
            .document
            .id;
        svc.agent_state()
            .update(&pid, |state| {
                state.brief =
                    Some(json!({ "style": { "fonts": { "display": { "family": "Anton" } } } }));
            })
            .await
            .expect("brief");
        let text = check(json!({ "project": pid, "pixels": false })).await;
        assert!(
            text.lines().next().is_some_and(|line| line.contains("style fonts differ on screen: display ")
                && line.contains(" in Inter (bible Anton) (update the bible: notes brief; or set the layers back: edit set_font)")),
            "{text}"
        );
        // Tried fixes left out group by rule and reason (groupFixLines).
        let dropped = [
            "pure_frame s1: it did not clear the finding",
            "pure_frame s2: it did not clear the finding",
            "text_contrast L1: refused (no layer)",
        ]
        .map(String::from);
        assert_eq!(
            crate::check::group_fix_lines(&dropped, 4),
            [
                "pure_frame s1, s2: it did not clear the finding",
                "text_contrast L1: refused (no layer)"
            ]
        );
    }

    #[test]
    fn check_names_a_bare_background_between_shots_and_a_bare_strip() {
        let codes = kino_store::AgentCodes::default();
        let full = |id: &str, layer_type, fill: &str, animations: Value| {
            let mut layer = kino_schema::create_layer(layer_type);
            layer.id = id.to_string();
            (layer.x, layer.y, layer.width, layer.height) = (0.0, 0.0, 1920.0, 1080.0);
            layer.fill = kino_schema::Paint::solid(fill);
            layer.animations = serde_json::from_value(animations).expect("animations");
            layer
        };
        let mut scene = create_document().scenes.remove(0);
        (scene.width, scene.height, scene.duration) = (1920.0, 1080.0, 3.0);
        scene.background = kino_schema::Paint::solid("#ffffff");
        scene.background_enabled = true;
        // The shot before hides at 1 s, the shot after shows at 1.1 s: three white frames.
        scene.layers = vec![
            full(
                "a",
                kino_schema::LayerType::Rectangle,
                "#000000",
                json!([{ "id": "a.hide", "name": "Hide", "kind": "hide", "start": 1.0 }]),
            ),
            full(
                "b",
                kino_schema::LayerType::Rectangle,
                "#101010",
                json!([{ "id": "b.show", "name": "Show", "kind": "show", "start": 1.1 }]),
            ),
        ];
        let unmeasured = |_: &kino_schema::Layer, _: f64| None;
        assert_eq!(
            crate::bare_gaps::bare_gap_lines(&scene, &codes, &unmeasured),
            [
                "bare background @1s: 3 frames (1–1.1 s) show the scene background #ffffff (brightness 255) between a (brightness 0) and b (brightness 16), cover 0% at the lowest (30 fps, measured on the layers' own animations); close it with {op:\"update_animation\", animation:\"a.hide\", properties:{start:1.1}} keeps a until b is whole"
            ]
        );
        assert!(crate::bare_gaps::bare_strip_lines(&scene, &codes).is_empty());
        // A picture after the gap is named with its brightness, read from one small frame of its
        // file (boxColor): rgb(100, 150, 200) is 143.
        let root = std::env::temp_dir().join(format!(
            "kino-bare-lit-{}",
            &Uuid::new_v4().to_string()[..8]
        ));
        let library = kino_store::MediaLibrary::open(&root).expect("library");
        let file = library.media_path("b1e0.png");
        std::fs::create_dir_all(file.parent().expect("folder")).expect("media folder");
        image::RgbaImage::from_pixel(64, 36, image::Rgba([100, 150, 200, 255]))
            .save(&file)
            .expect("blue.png");
        let media = crate::stage_media::StageMedia::new(&library);
        let measure = |layer: &kino_schema::Layer, time: f64| {
            crate::bare_gaps::shot_brightness(&media, &library, &scene, layer, time)
        };
        let mut lit = scene.clone();
        let mut picture = full(
            "p",
            kino_schema::LayerType::Image,
            "#000000",
            json!([{ "id": "p.show", "name": "Show", "kind": "show", "start": 1.1 }]),
        );
        picture.src = "/api/media/b1e0.png".to_string();
        lit.layers[1] = picture;
        let line = crate::bare_gaps::bare_gap_lines(&lit, &codes, &measure);
        assert!(
            line[0].contains(" between a (brightness 0) and p (brightness 143), "),
            "{line:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
        // A move that ends before the gap keeps its state; Hide still ends the shot at 1 s.
        let before = crate::bare_gaps::bare_gap_lines(&scene, &codes, &unmeasured);
        scene.layers[0].animations = serde_json::from_value(json!([
            { "id": "a.move", "name": "Move", "kind": "custom", "start": 0.0, "duration": 0.5, "easing": "linear", "from": { "x": -400 }, "to": { "x": 0 } },
            { "id": "a.hide", "name": "Hide", "kind": "hide", "start": 1.0 }
        ]))
        .expect("animations");
        assert_eq!(
            crate::bare_gaps::bare_gap_lines(&scene, &codes, &unmeasured),
            before
        );
        // A full-frame clip 40 px to the right leaves the left edge bare for its whole shot.
        let mut clip = full("v", kino_schema::LayerType::Video, "#000000", json!([]));
        clip.x = 40.0;
        scene.layers = vec![clip];
        assert!(crate::bare_gaps::bare_gap_lines(&scene, &codes, &unmeasured).is_empty());
        assert_eq!(
            crate::bare_gaps::bare_strip_lines(&scene, &codes),
            [
                "bare strip: v leaves 40 px at the left of the frame uncovered for its whole shot (0–3 s; nothing else covers it, 5 samples); scale it ×1.04 about its pivot: {op:\"update_layer\", layer:\"v\", properties:{scaleX:1.042, scaleY:1.042}} or move it: {op:\"update_layer\", layer:\"v\", properties:{x:0}}"
            ]
        );
    }

    #[tokio::test]
    async fn check_auto_fix_keeps_a_fix_that_removes_its_finding() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("check-autofix");
        let svc = ws.service();
        // A new scene has a pure white background: `pure_frame`, with a safe fix.
        let pid = create_sample_project(&svc, "Fixes").await;
        let caller = CallerContext::for_channel("test");
        let before = check_rules(&svc, &pid).await;
        assert!(before.contains(&"pure_frame".into()), "{before:?}");
        let fixed = svc
            .call(
                ToolVerb::Check,
                json!({ "project": pid, "fix": "auto" }),
                caller,
            )
            .await
            .expect("check");
        assert!(fixed.ok);
        assert!(
            fixed.data["appliedFixes"].as_u64().unwrap() > 0,
            "{}",
            fixed.text
        );
        // The original's words: what was applied, then each fix on its own line.
        assert!(
            fixed
                .text
                .contains("\napplied 1 auto fix in one edit (now rev "),
            "{}",
            fixed.text
        );
        assert!(
            fixed.text.contains("\n  fixed pure_frame s1"),
            "{}",
            fixed.text
        );
        let after = check_rules(&svc, &pid).await;
        assert!(!after.contains(&"pure_frame".into()), "{after:?}");
    }

    #[test]
    fn token_budget_truncation_preserves_utf8() {
        let huge = "🎬 ".repeat(12_000);
        let resp = ToolResponse::ok(json!({}), huge);
        let bounded = service::enforce_token_budget(resp);
        assert!(bounded.text.len() <= service::MAX_RESPONSE_BYTES);
        assert!(
            bounded
                .text
                .contains("truncated to stay within 8,000-token budget")
        );
    }

    #[tokio::test]
    async fn a_programs_default_name_and_layer_scope_the_animation_name() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("program-names");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Program Names").await;
        let code = "fn paint(uv: vec2f) -> vec4f { return layer(uv); }";
        let edit = |ops: Value| {
            svc.call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": ops }),
                caller.clone(),
            )
        };
        let added = edit(json!([
            { "op": "add_text", "id": "bot6", "name": "bot6 word", "text": "Six" },
            { "op": "add_text", "id": "top1", "name": "top1 word", "text": "One" },
            { "op": "add_animation", "layer": "bot6", "effect": "program", "code": code },
            { "op": "add_animation", "layer": "top1", "effect": "program", "code": code },
            // The effect's own name, which both layers' programs answer to.
            { "op": "update_animation", "layer": "bot6", "animation": "program", "properties": { "duration": 1.5 } }
        ]))
        .await
        .expect("add");
        assert!(added.ok, "{}", added.text);
        let later = edit(json!([
            { "op": "update_animation", "layer": "top1", "animation": "program", "properties": { "duration": 2 } }
        ]))
        .await
        .expect("update");
        assert!(later.ok, "{}", later.text);
        let entry = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap();
        let programs: Vec<(String, f64)> = entry.document.scenes[0]
            .layers
            .iter()
            .flat_map(|layer| &layer.animations)
            .map(|a| serde_json::to_value(a).unwrap())
            .map(|a| {
                (
                    a["name"].as_str().unwrap().to_string(),
                    a["duration"].as_f64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            programs,
            [
                ("bot6 program".to_string(), 1.5),
                ("top1 program".to_string(), 2.0)
            ]
        );
    }

    #[tokio::test]
    async fn outline_text_reads_a_bundled_face() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("outline-bundled");
        let svc = ws.service();
        let pid = create_sample_project(&svc, "Outline").await;
        let edit = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [
                    { "op": "add_text", "id": "word", "name": "word", "text": "HEAVY" },
                    { "op": "set_font", "layers": ["word"], "family": "Montserrat" },
                    { "op": "outline_text", "layer": "word" }
                ] }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("edit");
        assert!(edit.ok, "{}", edit.text);
        let entry = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap();
        let layers = &entry.document.scenes[0].layers;
        assert!(
            layers.iter().any(|layer| layer.name == "word outlines"),
            "{}",
            edit.text
        );
    }

    #[tokio::test]
    async fn refs_short_codes_layer_job_and_gone_tracking() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("refs");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Refs Test").await;

        let ed = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [
                        { "op": "add_text", "id": "cta", "name": "CTA", "text": "Try Now" },
                        { "op": "add_animation", "layer": "cta", "preset": "fade", "start": 0.0, "duration": 0.4 }
                    ]
                }),
                caller.clone(),
            )
            .await
            .expect("add cta");
        assert!(ed.ok, "{}", ed.text);

        let entry = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap();
        let state = svc.agent_state().read(&pid).await.unwrap();
        let resolver = refs::RefResolver::new(&entry.document, &state.codes);

        // Short code s1, L1, A1 and layer.job ("cta.in") all resolve cleanly.
        assert_eq!(
            resolver.resolve("s1", refs::RefKind::Scene).unwrap(),
            entry.document.scenes[0].id
        );
        assert_eq!(resolver.resolve("L1", refs::RefKind::Layer).unwrap(), "cta");
        let anim_id = resolver
            .resolve("cta.in", refs::RefKind::Animation)
            .unwrap();
        assert_eq!(
            resolver.resolve("A1", refs::RefKind::Animation).unwrap(),
            anim_id
        );

        // Deleting L1 moves its short code into `gone` without reusing L1 for the next layer.
        let del = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [
                        { "op": "delete_layer", "layer": "L1" },
                        { "op": "add_rect", "id": "card2", "name": "Card 2" }
                    ]
                }),
                caller,
            )
            .await
            .expect("delete and add");
        assert!(del.ok);
        let state2 = svc.agent_state().read(&pid).await.unwrap();
        assert_eq!(
            state2.codes.by_id.get("card2").map(String::as_str),
            Some("L2")
        );
        assert_eq!(
            state2
                .codes
                .gone
                .as_ref()
                .and_then(|g| g.get("cta"))
                .map(String::as_str),
            Some("L1")
        );
    }

    #[tokio::test]
    async fn names_are_looked_up_in_the_ops_scene_first_and_a_rebuilt_layer_keeps_its_code() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("scene-first");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Scene First").await;
        let edit = |ops: Value| {
            svc.call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": ops }),
                caller.clone(),
            )
        };
        let first = edit(json!([
            { "op": "add_rect", "scene": "s1", "name": "card", "x": 100 },
            { "op": "add_scene", "id": "hall", "name": "Hall", "duration": 4 }
        ]))
        .await
        .expect("two scenes");
        assert!(first.ok, "{}", first.text);

        // The copy made earlier in the call, not the layer it came from.
        let copied = edit(json!([
            { "op": "copy_layers", "layers": ["card"], "fromScene": "s1", "scene": "hall" },
            { "op": "update_layer", "scene": "hall", "layer": "card", "x": 500 }
        ]))
        .await
        .expect("copy and move");
        assert!(copied.ok, "{}", copied.text);
        // Now the name is in both scenes: the scene the op gives decides.
        let moved = edit(json!([
            { "op": "update_layer", "scene": "s1", "layer": "card", "x": 700 },
            { "op": "waive_check", "code": "overlap", "scene": "s1", "targets": ["card"],
              "reason": "meant" }
        ]))
        .await
        .expect("the first scene's card");
        assert!(moved.ok, "{}", moved.text);
        let read = async || {
            let store = svc.store();
            let entry = store.get_project_readonly(&pid).await.unwrap().unwrap();
            let card = |scene: usize| {
                let layers = &entry.document.scenes[scene].layers;
                layers.iter().find(|l| l.name == "card").unwrap().clone()
            };
            let codes = svc.agent_state().read(&pid).await.unwrap().codes;
            (card(0), card(1), codes)
        };
        let (card, copy, codes) = read().await;
        assert_eq!((card.x, copy.x), (700.0, 500.0));
        let code = codes.by_id[&card.id].clone();

        // Deleted and added again under its name in one edit: a new layer with the old code.
        let rebuilt = edit(json!([
            { "op": "delete_layer", "scene": "s1", "layer": "card" },
            { "op": "add_rect", "scene": "s1", "name": "card", "x": 300 }
        ]))
        .await
        .expect("rebuild");
        assert!(rebuilt.ok, "{}", rebuilt.text);
        assert!(rebuilt.text.contains("waivers kept"), "{}", rebuilt.text);
        let (again, copy, codes) = read().await;
        assert_ne!(again.id, card.id);
        assert_eq!(codes.by_id[&again.id], code);
        assert_ne!(codes.by_id[&copy.id], code);
    }

    #[tokio::test]
    async fn edit_idempotent_receipt_and_three_way_merge() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("idempotent-merge");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Merge Test").await;

        let req = json!({
            "project": pid,
            "baseRev": 1,
            "receiptId": "idemp-12345",
            "ops": [{ "op": "add_rect", "id": "box-a", "name": "Box A", "width": 100, "height": 100 }]
        });
        let first = svc
            .call(ToolVerb::Edit, req.clone(), caller.clone())
            .await
            .expect("first edit");
        assert!(first.ok);
        assert_eq!(first.data["rev"], 2);

        // Concurrent edit based on rev 1 touching a distinct layer merges cleanly via 3-way merge.
        let concurrent = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "baseRev": 1,
                    "ops": [{ "op": "add_rect", "id": "box-b", "name": "Box B", "width": 120, "height": 80 }]
                }),
                caller,
            )
            .await
            .expect("concurrent edit");
        assert!(concurrent.ok);
        assert_eq!(concurrent.data["rev"], 3);
        assert_eq!(concurrent.data["merged"], true);
        let final_doc = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap();
        let ids: Vec<&str> = final_doc.document.scenes[0]
            .layers
            .iter()
            .map(|l| l.id.as_str())
            .collect();
        assert!(ids.contains(&"box-a"));
        assert!(ids.contains(&"box-b"));
    }

    #[tokio::test]
    #[ignore = "hand-run --release benchmark: 30 projects, 60 animated layers each"]
    async fn perf_30_projects_60_layers_bench() {
        let _exclusive = perf_gate().write().await;
        let ws = TempWorkspace::new("perf-30x60");
        let svc = ws.service();
        let caller = CallerContext::for_channel("perf");

        for p_idx in 0..30usize {
            let id = format!("perf-{p_idx}");
            let created = svc
                .call(
                    ToolVerb::Project,
                    json!({
                        "action": "create",
                        "id": id,
                        "name": format!("Perf {p_idx}"),
                        "width": 1920,
                        "height": 1080,
                        "duration": 6
                    }),
                    caller.clone(),
                )
                .await
                .expect("create perf project");
            assert!(created.ok, "create {id}: {}", created.text);

            let ops: Vec<Value> = (0..60usize)
                .map(|i| {
                    let mut props = json!({
                        "x": 40 + (i % 10) * 180,
                        "y": 60 + (i / 10) * 160,
                        "width": 160,
                        "height": 120,
                    });
                    let layer_type = if i % 3 != 0 {
                        props["fill"] = json!("#3CC8B4");
                        "rectangle"
                    } else {
                        props["text"] = json!(format!("Line {i}"));
                        props["fontSize"] = json!(48);
                        props["fill"] = json!("#F0F0F0");
                        "text"
                    };
                    json!({
                        "op": "add_layer",
                        "layerType": layer_type,
                        "name": format!("layer {i}"),
                        "properties": props,
                        "animations": [{
                            "preset": "preset-fade",
                            "start": (i % 12) as f64 * 0.2,
                            "duration": 0.6
                        }]
                    })
                })
                .collect();

            let edited = svc
                .call(
                    ToolVerb::Edit,
                    json!({ "project": id, "ops": ops }),
                    caller.clone(),
                )
                .await
                .expect("seed 60 layers");
            assert!(edited.ok, "seed {id}: {}", edited.text);
        }

        let project = "perf-0";
        // Warmup once per verb.
        assert!(
            svc.call(
                ToolVerb::Status,
                json!({ "project": project }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        assert!(
            svc.call(
                ToolVerb::Inspect,
                json!({ "project": project, "targets": ["s1"] }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        assert!(
            svc.call(
                ToolVerb::Check,
                json!({ "project": project, "pixels": false }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        assert!(svc.call(ToolVerb::Edit, json!({ "project": project, "ops": [{ "op": "update_layer", "layer": "layer 1", "properties": { "x": 299 } }] }), caller.clone()).await.unwrap().ok);

        // Verify store.json & state write counts against tests/perf-budget.json.
        for (verb, payload, exp_store_writes, exp_doc_texts, max_state_writes) in [
            (
                ToolVerb::Status,
                json!({ "project": project }),
                0u64,
                0u64,
                1u64,
            ),
            (
                ToolVerb::Inspect,
                json!({ "project": project, "targets": ["s1"] }),
                0,
                0,
                1,
            ),
            (
                ToolVerb::Check,
                json!({ "project": project, "pixels": false }),
                0,
                0,
                1,
            ),
            (
                ToolVerb::Edit,
                json!({ "project": project, "ops": [{ "op": "update_layer", "layer": "layer 1", "properties": { "x": 300 } }] }),
                1,
                1,
                2,
            ),
        ] {
            let before = global_perf_counters().snapshot();
            let resp = svc.call(verb, payload, caller.clone()).await.unwrap();
            assert!(resp.ok, "{} failed: {}", verb.as_str(), resp.text);
            let delta = global_perf_counters().snapshot().delta(&before);
            println!(
                "budget {}: storeParses={} storeWrites={} storeDocumentTexts={} stateWrites={} fontRegistriesBuilt={}",
                verb.as_str(),
                delta.store_parses,
                delta.store_writes,
                delta.store_document_texts,
                delta.state_writes,
                delta.font_registries_built
            );
            assert_eq!(delta.store_parses, 0, "{} storeParses", verb.as_str());
            assert_eq!(
                delta.store_writes,
                exp_store_writes,
                "{} storeWrites",
                verb.as_str()
            );
            assert_eq!(
                delta.store_document_texts,
                exp_doc_texts,
                "{} storeDocumentTexts",
                verb.as_str()
            );
            assert!(
                delta.state_writes <= max_state_writes,
                "{} stateWrites={} > {}",
                verb.as_str(),
                delta.state_writes,
                max_state_writes
            );
            assert_eq!(
                delta.font_registries_built,
                0,
                "{} fontRegistriesBuilt",
                verb.as_str()
            );
        }

        fn median_ms(mut samples: Vec<f64>) -> f64 {
            samples.sort_by(|a, b| a.total_cmp(b));
            samples[samples.len() / 2]
        }

        let iters = 10usize;
        let mut status_ms = Vec::with_capacity(iters);
        let mut inspect_ms = Vec::with_capacity(iters);
        let mut check_ms = Vec::with_capacity(iters);
        let mut edit_ms = Vec::with_capacity(iters);

        // Sequential benchmark batches (10 timed runs each after warmup).
        for _ in 0..iters {
            let t0 = std::time::Instant::now();
            assert!(
                svc.call(
                    ToolVerb::Status,
                    json!({ "project": project }),
                    caller.clone()
                )
                .await
                .unwrap()
                .ok
            );
            status_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        for _ in 0..iters {
            let t0 = std::time::Instant::now();
            assert!(
                svc.call(
                    ToolVerb::Inspect,
                    json!({ "project": project, "targets": ["s1"] }),
                    caller.clone()
                )
                .await
                .unwrap()
                .ok
            );
            inspect_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        for _ in 0..iters {
            let t0 = std::time::Instant::now();
            assert!(
                svc.call(
                    ToolVerb::Check,
                    json!({ "project": project, "pixels": false }),
                    caller.clone()
                )
                .await
                .unwrap()
                .ok
            );
            check_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        for i in 0..iters {
            let t0 = std::time::Instant::now();
            assert!(
                svc.call(
                    ToolVerb::Edit,
                    json!({ "project": project, "ops": [{ "op": "update_layer", "layer": "layer 1", "properties": { "x": 310 + i } }] }),
                    caller.clone()
                )
                .await
                .unwrap()
                .ok
            );
            edit_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        // The first check on a new revision: nothing kept for it yet.
        let mut fresh_check_ms = Vec::with_capacity(iters);
        for i in 0..iters {
            let moved = json!({ "project": project, "ops": [{ "op": "update_layer", "layer": "layer 1", "properties": { "x": 400 + i } }] });
            assert!(
                svc.call(ToolVerb::Edit, moved, caller.clone())
                    .await
                    .unwrap()
                    .ok
            );
            let t0 = std::time::Instant::now();
            let checked = json!({ "project": project, "pixels": false });
            assert!(
                svc.call(ToolVerb::Check, checked, caller.clone())
                    .await
                    .unwrap()
                    .ok
            );
            fresh_check_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        println!(
            "first check on a new revision, median of {iters}: {:.2}ms",
            median_ms(fresh_check_ms)
        );

        println!(
            "30-project 60-layer --release medians (10 runs): status={:.2}ms (Node 9.0ms) inspect={:.2}ms (Node 4.5ms) check={:.2}ms (Node 30.2ms) edit={:.2}ms (Node 67.1ms)",
            median_ms(status_ms),
            median_ms(inspect_ms),
            median_ms(check_ms),
            median_ms(edit_ms),
        );
    }

    #[tokio::test]
    async fn check_runs_speech_song_bands_burned_text_and_clip_damage_from_saved_sidecars() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("check-sidecars");
        let svc = ws.service();
        let media_dir = ws.dir.join("media");
        std::fs::create_dir_all(&media_dir).expect("media dir");

        // Non-audio dummy bytes prove check reads saved sidecars without decoding or transcribing.
        let voice_id = "11111111-0000-4000-8000-000000000001.wav";
        let voice_file = svc.media().media_path(voice_id);
        std::fs::write(&voice_file, b"not-a-real-wav").expect("voice dummy");
        let model = crate::transcripts::current_model_name();
        let transcript = json!({
            "version": 2,
            "model": model,
            "duration": 6.0,
            "tail": 4.0,
            "words": [
                { "text": "This", "start": 0.2, "end": 0.5, "p": 0.95 },
                { "text": "ships", "start": 0.6, "end": 1.0, "p": 0.95 },
                { "text": "today.", "start": 1.1, "end": 1.5, "p": 0.95 },
                { "text": "Every", "start": 2.0, "end": 2.4, "p": 0.95 },
                { "text": "check", "start": 2.5, "end": 2.9, "p": 0.95 },
                { "text": "works.", "start": 3.0, "end": 3.5, "p": 0.95 }
            ]
        });
        crate::audio_measure::keep(&voice_file, &format!(".words-{model}"), &transcript);

        let song_id = "11111111-0000-4000-8000-000000000002.mp3";
        let song_file = svc.media().media_path(song_id);
        std::fs::write(&song_file, b"not-a-real-mp3").expect("song dummy");
        let mut low_hits = vec![0.0_f64; 181];
        for hit_sec in 1..=5 {
            low_hits[hit_sec * 30] = 1.0;
        }
        let bands = json!({
            "version": kino_audio::AUDIO_LEVELS_VERSION,
            "rate": 30,
            "duration": 6.0,
            "all": vec![0.2; 181],
            "low": low_hits,
            "mid": vec![0.0; 181],
            "high": vec![0.0; 181],
            "hits": {
                "all": low_hits,
                "low": low_hits,
                "mid": vec![0.0; 181],
                "high": vec![0.0; 181]
            }
        });
        crate::audio_measure::keep(&song_file, ".bands", &bands);
        let bands_path = crate::audio_measure::sidecar(&song_file, ".bands");
        let bands_mtime = std::fs::metadata(&bands_path)
            .expect("bands meta")
            .modified()
            .expect("mtime");

        let clip_id = "11111111-0000-4000-8000-000000000003.mp4";
        let clip_file = svc.media().media_path(clip_id);
        std::fs::write(&clip_file, b"not-a-real-mp4").expect("clip dummy");
        let clip_record = json!({
            "id": clip_id,
            "name": "camera-shot.mp4",
            "width": 1920,
            "height": 1080,
            "duration": 10.0,
            "footage": { "marks": [{ "where": "top-left", "box": [0.02, 0.02, 0.14, 0.06] }] },
            "burnedText": {
                "version": 5,
                "step": 0.25,
                "read": 10,
                "marks": [],
                "subtitles": [
                    { "from": 1.0, "to": 2.4, "words": "Watch this part", "box": [0.35, 0.85, 0.3, 0.06] }
                ],
                "words": [
                    { "t": 1.0, "lines": [[0.05, 0.5, 0.05, 15, "left-banner", 1]] },
                    { "t": 1.25, "lines": [] }
                ]
            },
            "damage": {
                "errors": 2,
                "first": "Invalid NAL unit size",
                "spans": [{ "start": 3.0, "end": 4.5 }]
            }
        });
        std::fs::write(
            media_dir.join(format!("{clip_id}.json")),
            clip_record.to_string(),
        )
        .expect("clip record");

        // Build a 6s scene triggering speech_cut, music_follow, burned_in_mark, burned_subtitles,
        // burned_text, and damaged_clip.
        let mut doc = create_document();
        doc.scenes[0].width = 1920.0;
        doc.scenes[0].height = 1080.0;
        doc.scenes[0].duration = 6.0;

        let mut clip = kino_schema::create_layer_with_id(kino_schema::LayerType::Video, "clip");
        clip.name = "Clip".to_string();
        clip.src = format!("/api/media/{clip_id}");
        (clip.x, clip.y, clip.width, clip.height) = (0.0, 0.0, 1920.0, 1080.0);
        clip.media_offset = 0.0;
        clip.media_duration = 6.0;
        clip.media_source_duration = 10.0;

        let mut voice = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, "voice");
        voice.name = "Voice".to_string();
        voice.src = format!("/api/media/{voice_id}");
        voice.media_offset = 0.8; // cuts mid-word inside "ships" (0.6..1.0)
        voice.media_duration = 4.0;
        voice.media_source_duration = 6.0;

        let mut song = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, "song");
        song.name = "Music".to_string();
        song.src = format!("/api/media/{song_id}");
        song.media_duration = 6.0;

        let mut title = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "title");
        title.name = "Title".to_string();
        title.text = "Hello".to_string();
        (title.x, title.y, title.width, title.height) = (400.0, 200.0, 400.0, 80.0);
        title.font_size = 64.0;

        doc.scenes[0].layers = vec![clip, voice, song, title];
        let pid = svc
            .store()
            .create_project(doc, None)
            .await
            .expect("create")
            .document
            .id;

        let caller = CallerContext {
            client: Some("cli".to_string()),
            ..CallerContext::for_channel("test")
        };
        let check_rules = |rules: &[&str]| {
            let svc = svc.clone();
            let pid = pid.clone();
            let caller = caller.clone();
            let list: Vec<String> = rules.iter().map(|s| s.to_string()).collect();
            async move {
                let res = svc
                    .call(
                        ToolVerb::Check,
                        json!({ "project": pid, "pixels": false, "rules": list }),
                        caller,
                    )
                    .await
                    .expect("check");
                assert!(res.ok, "{}", res.text);
                res.data["findings"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|f| f["rule"].as_str().map(str::to_string))
                    .collect::<std::collections::HashSet<String>>()
            }
        };

        let rules = [
            "speech_cut",
            "speech_unplayed",
            "music_follow",
            "burned_in_mark",
            "burned_subtitles",
            "burned_text",
            "word_load",
            "damaged_clip",
        ];
        let hit = check_rules(&rules).await;
        assert!(hit.contains("speech_cut"), "{hit:?}");
        assert!(hit.contains("music_follow"), "{hit:?}");
        assert!(hit.contains("burned_in_mark"), "{hit:?}");
        assert!(hit.contains("burned_subtitles"), "{hit:?}");
        assert!(hit.contains("burned_text"), "{hit:?}");
        assert!(hit.contains("word_load"), "{hit:?}");
        assert!(hit.contains("damaged_clip"), "{hit:?}");
        assert!(
            !hit.contains("speech_unplayed"),
            "voice is unmuted: {hit:?}"
        );

        // Verify .bands sidecar was read without rewriting or decoding.
        assert_eq!(
            std::fs::metadata(&bands_path)
                .expect("bands meta")
                .modified()
                .expect("mtime"),
            bands_mtime
        );

        // Cropping Clip so the burned-in words at across=0.05 sit off-screen (x=-375 < 0)
        // clears word_load even while file second 1.0 still plays.
        let cropped = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "update_layer", "layer": "Clip", "properties": { "x": -500.0, "width": 2500.0 } }
            ] }),
        ))
        .await;
        assert!(cropped.ok, "{}", cropped.text);
        let hit_cropped = check_rules(&["word_load"]).await;
        assert!(
            !hit_cropped.contains("word_load"),
            "cropped-off burnedText.words line must stay quiet: {hit_cropped:?}"
        );

        // Muting Voice over a 0.05 s boundary graze of line 1 (1.45..1.50) must NOT trigger
        // speech_unplayed, whereas a 0.40 s partial overlap (1.10..1.50) DOES trigger it.
        let graze = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "update_layer", "layer": "Voice", "properties": { "volume": 0.0, "mediaOffset": 1.45, "mediaDuration": 0.5 } }
            ] }),
        ))
        .await;
        assert!(graze.ok, "{}", graze.text);
        let hit_graze = check_rules(&["speech_unplayed"]).await;
        assert!(
            !hit_graze.contains("speech_unplayed"),
            "0.05 s boundary graze must stay quiet: {hit_graze:?}"
        );

        let partial = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [
                { "op": "update_layer", "layer": "Voice", "properties": { "volume": 0.0, "mediaOffset": 1.1, "mediaDuration": 0.9 } }
            ] }),
        ))
        .await;
        assert!(partial.ok, "{}", partial.text);
        let hit_partial = check_rules(&["speech_cut", "speech_unplayed"]).await;
        assert!(
            hit_partial.contains("speech_unplayed"),
            "0.40 s partial overlap must trigger speech_unplayed: {hit_partial:?}"
        );
        assert!(!hit_partial.contains("speech_cut"), "{hit_partial:?}");

        // Clean everything: unmute Voice at clean offset 0.0, crop Clip past top-left mark and
        // trim to clean file seconds 5.0..10.0, and sync Title motion onto the strong low hits.
        let mut clean_ops = vec![
            json!({ "op": "update_layer", "layer": "Voice", "properties": { "volume": 1.0, "mediaOffset": 0.0, "mediaDuration": 4.0 } }),
            json!({ "op": "update_layer", "layer": "Clip", "properties": { "x": -500.0, "width": 2500.0, "mediaOffset": 5.0, "mediaDuration": 5.0 } }),
        ];
        for hit_sec in 1..=5 {
            let t = hit_sec as f64;
            clean_ops.push(json!({
                "op": "add_animation",
                "layer": "Title",
                "animation": {
                    "id": format!("hit-{hit_sec}"),
                    "name": "Hit",
                    "kind": "custom",
                    "start": t - 0.04,
                    "duration": 0.05,
                    "easing": "linear",
                    "from": { "x": 400.0 },
                    "to": { "x": 580.0 }
                }
            }));
            clean_ops.push(json!({
                "op": "add_animation",
                "layer": "Title",
                "animation": {
                    "id": format!("back-{hit_sec}"),
                    "name": "Back",
                    "kind": "custom",
                    "start": t + 0.02,
                    "duration": 0.26,
                    "easing": "linear",
                    "from": { "x": 580.0 },
                    "to": { "x": 400.0 }
                }
            }));
        }
        let cleaned = Box::pin(edit_call(&svc, json!({ "project": pid, "ops": clean_ops }))).await;
        assert!(cleaned.ok, "{}", cleaned.text);

        let clean_hit = check_rules(&rules).await;
        assert!(
            clean_hit.is_empty(),
            "all speech/band/burned/damage rules should stay quiet when clean: {clean_hit:?}"
        );
    }

    #[tokio::test]
    async fn speech_only_video_without_footage_triggers_viewer_and_needs_unchecked() {
        let _guard = perf_gate().read().await;
        let ws = TempWorkspace::new("speech-only-gates");
        let svc = ws.service();
        let media_dir = ws.dir.join("media");
        std::fs::create_dir_all(&media_dir).expect("media dir");

        let voice_id = "22222222-0000-4000-8000-000000000001.wav";
        let voice_file = svc.media().media_path(voice_id);
        std::fs::write(&voice_file, b"dummy-voice").expect("voice dummy");
        let model = crate::transcripts::current_model_name();
        let words = json!({
            "version": 2,
            "model": model,
            "duration": 20.0,
            "tail": 5.0,
            "words": [
                { "text": "Welcome", "start": 0.5, "end": 1.0, "p": 0.95 },
                { "text": "to", "start": 1.1, "end": 1.3, "p": 0.95 },
                { "text": "kino.", "start": 1.4, "end": 1.9, "p": 0.95 }
            ]
        });
        crate::audio_measure::keep(&voice_file, &format!(".words-{model}"), &words);

        let music_id = "22222222-0000-4000-8000-000000000002.mp3";
        let music_file = svc.media().media_path(music_id);
        std::fs::write(&music_file, b"dummy-music").expect("music dummy");
        // Mark as a music file with saved beats (plus a transcript to prove music is still ignored).
        let beats = json!({
            "version": kino_audio_plan::beats::BEAT_ANALYSIS_VERSION,
            "bpm": 120.0,
            "confidence": 0.9,
            "duration": 20.0,
            "beats": [0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0]
        });
        crate::audio_measure::keep(&music_file, ".beats", &beats);
        crate::audio_measure::keep(&music_file, &format!(".words-{model}"), &words);

        // 1. Speech-only 20s video (NO video layers, only voice audio + title).
        let mut doc = create_document();
        doc.scenes[0].duration = 20.0;
        let mut voice = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, "voice");
        voice.name = "Narrator".to_string();
        voice.src = format!("/api/media/{voice_id}");
        voice.media_duration = 20.0;
        let mut title = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "title");
        title.name = "Title".to_string();
        title.text = "Speech only".to_string();
        doc.scenes[0].layers = vec![voice, title];

        let pid = svc
            .store()
            .create_project(doc.clone(), None)
            .await
            .expect("create")
            .document
            .id;
        svc.agent_state()
            .update(&pid, |draft| {
                draft.brief = Some(json!({ "goal": "an audio explainer" }));
            })
            .await
            .expect("brief");

        let state = svc.agent_state().read(&pid).await.expect("state");
        let scene = &doc.scenes[0];
        let agent = CallerContext::for_channel("mcp");
        assert!(crate::needs::has_speech(
            &svc,
            &doc,
            state.brief.as_ref(),
            scene
        ));
        assert!(!crate::needs::has_footage(scene));

        // needs_gate refuses with needs_unchecked.
        let gate = crate::needs::needs_gate(&state, &agent, &doc, scene, false, None, || {
            crate::needs::has_speech(&svc, &doc, state.brief.as_ref(), scene)
        })
        .expect("speech-only video should hit needs_unchecked");
        assert_eq!(gate.error_code.as_deref(), Some("needs_unchecked"));
        // It is a step left in ask mode; in auto mode the order of work is advice.
        let mut settings = svc.dashboard_state().settings();
        let steps = |settings: &kino_schema::DashboardSettings| {
            let gates =
                crate::final_gates::final_gates(&svc, &pid, 1, &doc, &state, settings, None);
            let gates = gates.expect("gates").into_iter();
            gates.map(|gate| gate.code).collect::<Vec<_>>()
        };
        assert!(steps(&settings).contains(&"needs_unchecked"));
        settings.approval_mode = kino_schema::ApprovalMode::Auto;
        assert!(!steps(&settings).contains(&"needs_unchecked"));

        // material_step offers check material: notes needs.
        let step = crate::needs::material_step(&state, &doc, |s| {
            crate::needs::has_speech(&svc, &doc, state.brief.as_ref(), s)
        });
        assert_eq!(
            step.as_ref().map(|(s, _)| s.as_str()),
            Some("check material: notes needs")
        );

        // final_gates lists needs_unchecked for speech-only video.
        let settings = svc.dashboard_state().settings();
        let gates = crate::final_gates::final_gates(&svc, &pid, 1, &doc, &state, &settings, None)
            .expect("final gates");
        assert!(
            gates.iter().any(|g| g.code == "needs_unchecked"),
            "expected needs_unchecked in final_gates: {gates:?}"
        );

        // final_open_notes includes the viewer open note ("no viewer report yet").
        let open_notes =
            crate::render::final_open_notes(&svc, &agent, &pid, 1, &doc, scene, false, None)
                .await
                .expect("open notes");
        assert!(
            open_notes.contains("viewer:") && open_notes.contains("no viewer report yet"),
            "expected viewer open note for speech-only video: {open_notes}"
        );

        // With nothing open, the plain call records the check and clears needs_unchecked.
        let checked_needs = svc
            .call(
                ToolVerb::Notes,
                json!({ "project": pid, "action": "needs" }),
                agent.clone(),
            )
            .await
            .expect("notes needs");
        assert!(checked_needs.ok, "{}", checked_needs.text);
        let state_after = svc.agent_state().read(&pid).await.expect("state after");
        assert!(
            crate::needs::needs_gate(&state_after, &agent, &doc, scene, false, None, || {
                crate::needs::has_speech(&svc, &doc, state_after.brief.as_ref(), scene)
            })
            .is_none()
        );

        // 2. Music-only 20s video (no footage, only a music file with .beats): neither triggers.
        let mut music_doc = create_document();
        music_doc.scenes[0].duration = 20.0;
        let mut song = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, "song");
        song.name = "Music".to_string();
        song.src = format!("/api/media/{music_id}");
        song.media_duration = 20.0;
        music_doc.scenes[0].layers = vec![song];
        let music_pid = svc
            .store()
            .create_project(music_doc.clone(), None)
            .await
            .expect("music project")
            .document
            .id;
        svc.agent_state()
            .update(&music_pid, |draft| {
                draft.brief = Some(json!({ "goal": "a title card with music" }));
            })
            .await
            .expect("music brief");
        let music_state = svc
            .agent_state()
            .read(&music_pid)
            .await
            .expect("music state");
        let music_scene = &music_doc.scenes[0];
        assert!(!crate::needs::has_speech(
            &svc,
            &music_doc,
            music_state.brief.as_ref(),
            music_scene
        ));
        assert!(
            crate::needs::needs_gate(
                &music_state,
                &agent,
                &music_doc,
                music_scene,
                false,
                None,
                || {
                    crate::needs::has_speech(
                        &svc,
                        &music_doc,
                        music_state.brief.as_ref(),
                        music_scene,
                    )
                }
            )
            .is_none()
        );
        let music_open_notes = crate::render::final_open_notes(
            &svc,
            &agent,
            &music_pid,
            1,
            &music_doc,
            music_scene,
            false,
            None,
        )
        .await
        .expect("music open notes");
        assert!(
            !music_open_notes.contains("viewer:"),
            "music-only video must not ask a viewer report: {music_open_notes}"
        );
    }
}
