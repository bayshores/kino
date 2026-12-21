//! Editorial crafting stage shown while the video has no visual layers yet.
//!
//! Combines two harmonious layers over a clean matte cinema surface:
//! 1. **Background rising stream**: every real visual, file, soundtrack waveform, and step the
//!    agent touches launches smoothly from below the bottom edge across 5 non-overlapping lanes
//!    and drifts gently upward until floating cleanly out of view at the top. Rapid bursts of
//!    agent file reads enqueue cleanly instead of strobing or flashing the screen.
//! 2. **Foreground animated 2D vector SVG centerpiece**: a bespoke 2D editorial SVG wordmark
//!    (`kino is cooking`, `finding the rhythm`, `cutting the edit`, `locking to the beat`, etc.,
//!    varied per project and phase) animated live at 60fps on macOS Metal with an unbroken hollow
//!    outline fill-reveal wave, serene editorial ink sheen, rotating `i`-dot stars, and a quiet
//!    phase line below it.
//!
//! Zero glowy background orbs, zero 4-corner frame brackets, zero React card boxes, zero 1px grid
//! hairlines, zero clipped side text, zero rapid strobe switches, and zero idle CPU when settled,
//! paused, or under Reduce Motion.

use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, DispatchPhase, Div, Element, ElementId, FontWeight, GlobalElementId,
    Hsla, InspectorElementId, IntoElement, LayoutId, MouseMoveEvent, ObjectFit, Pixels,
    SharedString, Window, div, img, prelude::*, px, relative,
};

use crate::desk::DeskItem;
use crate::desk_cards::{RotatedCard, flipbook_deck, picture_eligible_for_stage};
use crate::desk_wordmark::{StageWordmark, WordmarkMood, project_seed, render_animated_wordmark};
use crate::motion::motion_reduced;
use crate::state::AppState;
use crate::theme::{BundledFonts, KinoTheme, ThemeMode, hex};

/// Calm full cycle for primary floating buoyancy (>= 5s per Rule R7).
const FLOAT_A_PERIOD_SECS: f32 = 8.4;
/// Calm full cycle for serene ambient surface breath (>= 5s per Rule R7).
const AMBIENT_BREATH_PERIOD_SECS: f32 = 7.6;
/// Exponential damping rate for pointer parallax (silky ~130ms settle, zero overshoot).
const PARALLAX_DAMP_RATE: f32 = 7.5;
/// Exponential ease rate when starting or pausing ambient motion (~300ms silky transition).
const DRIFT_EASE_RATE: f32 = 3.2;
/// Maximum simultaneously floating items in the background stream.
const MAX_ACTIVE_PARTICLES: usize = 7;
/// Maximum real artifacts retained in the recycling pool per session.
const MAX_STREAM_POOL: usize = 18;
/// Seconds between launching freshly arrived items from the queue (prevents strobe bursts).
const FRESH_SPAWN_INTERVAL_SECS: f32 = 0.85;
/// Seconds between gently recycling known artifacts during long Thinking lulls.
const RECYCLE_SPAWN_INTERVAL_SECS: f32 = 1.45;
/// Minimum seconds a foreground status subtitle holds before cross-fading to a new one.
const SUBTITLE_HOLD_SECS: f32 = 1.8;
/// Minimum seconds a displayed SVG wordmark holds before transitioning to a new phrase.
const WORDMARK_HOLD_SECS: f32 = 12.0;

/// Normalized X coordinates of the 5 discrete rising lanes (keeps outer flanks vivid and center airy).
const STREAM_LANES: [f32; 5] = [0.16, 0.33, 0.50, 0.67, 0.84];

#[derive(Clone, Copy)]
struct TablePalette {
    dark: bool,
    surface: Hsla,
    slip_bg: Hsla,
    ink: Hsla,
    dim: Hsla,
    amber: Hsla,
    wave_accent: Hsla,
    ambient_breath: Hsla,
}

impl TablePalette {
    fn of(theme: &KinoTheme) -> Self {
        if theme.mode == ThemeMode::Dark {
            Self {
                dark: true,
                surface: hex(0x08090c),
                slip_bg: hex(0x13151a).opacity(0.86),
                ink: hex(0xf3f4f6),
                dim: hex(0x98a4b8),
                amber: theme.needs_orange,
                wave_accent: hex(0xff7a4d),
                ambient_breath: hex(0xffffff),
            }
        } else {
            Self {
                dark: false,
                surface: hex(0xeceae4),
                slip_bg: hex(0xf8f6f1).opacity(0.88),
                ink: hex(0x12161f),
                dim: hex(0x525b68),
                amber: theme.needs_orange,
                wave_accent: hex(0xd9582e),
                ambient_breath: hex(0x12161f),
            }
        }
    }
}

/// One real artifact flowing upward in the crafting stage's background stream.
#[derive(Clone, Debug, PartialEq)]
enum StreamArtifact {
    Image {
        key: String,
        path: String,
        label: String,
        is_reference: bool,
        frame_index: usize,
    },
    FileSlip {
        key: String,
        name: String,
        lines: Vec<String>,
    },
    WaveSlip {
        key: String,
        name: String,
        peaks: Vec<f32>,
    },
    NoteSlip {
        key: String,
        title: String,
        detail: String,
    },
}

impl StreamArtifact {
    fn key(&self) -> &str {
        match self {
            Self::Image { key, .. }
            | Self::FileSlip { key, .. }
            | Self::WaveSlip { key, .. }
            | Self::NoteSlip { key, .. } => key,
        }
    }
}

/// High-level stage mode before visual video layers exist.
#[derive(Clone, Debug, PartialEq)]
enum StageModeKind {
    /// Active macOS guarded-folder permission prompt when not actively crafting.
    Access { headline: String, subtitle: String },
    /// Active crafting canvas: rising artifact stream behind bespoke SVG display wordmark.
    Crafting {
        wordmark: StageWordmark,
        subtitle: String,
        access_notice: Option<String>,
    },
    /// Quiet centered status when paused, awaiting plan approval, or idle.
    Quiet { headline: String },
}

/// Returns true for internal kino instruction/doc filenames that should not float as user artifacts.
fn is_internal_doc_name(name: &str) -> bool {
    let trimmed = name.trim();
    let base = Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(trimmed);
    let lower = base.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "moves.md"
            | "skill.md"
            | "fields.md"
            | "metrics.tsv"
            | "agents.md"
            | "claude.md"
            | "screens.md"
            | "building-blocks.md"
            | "instructions.md"
            | "sound.md"
            | "inspire.md"
            | "taste.md"
            | "script-layers.md"
            | "voice.md"
            | "transitions.md"
            | "captions.md"
            | "camera.md"
            | "cutouts.md"
            | "3d.md"
            | "plan.md"
    )
}

/// Classifies the current agent state into a curated `WordmarkMood`.
///
/// Inspects `state.voice.work_phase` and `active_step.summary` (never shell-command or file-search
/// `detail` text) so a file search mentioning `"song"` or `"music"` never snaps the mood away from
/// crafting/research.
fn detect_wordmark_mood(state: &AppState) -> WordmarkMood {
    let active_step = state
        .live_steps
        .iter()
        .rev()
        .find(|s| !s.done)
        .or_else(|| state.live_steps.last());

    let primary = format!(
        "{} {}",
        state.voice.work_phase,
        active_step.map(|s| s.summary.as_str()).unwrap_or(""),
    )
    .to_ascii_lowercase();

    let is_polishing = primary.contains("looking at frames")
        || primary.contains("checking")
        || primary.contains("polish")
        || primary.contains("review");
    if is_polishing {
        return WordmarkMood::Polishing;
    }

    let is_editing = primary.contains("editing")
        || primary.contains("building")
        || primary.contains("render")
        || primary.contains("timeline")
        || primary.contains("scene")
        || primary.contains("compose");
    if is_editing {
        return WordmarkMood::Editing;
    }

    let is_sound_phase = primary.contains("sound")
        || primary.contains("audio")
        || primary.contains("mix")
        || primary.contains("beat")
        || primary.contains("bpm")
        || primary.contains("measur")
        || primary.contains("stems")
        || primary.contains("voice")
        || primary.contains("music");
    let sound_just_added = matches!(
        state.desk.last().map(|e| &e.item),
        Some(DeskItem::Sound { .. })
    );
    if is_sound_phase || sound_just_added {
        return WordmarkMood::Sound;
    }

    WordmarkMood::Cooking
}

/// Extracts a calm, human-readable subtitle describing what the agent is currently working on.
fn live_activity_subtitle(state: &AppState) -> String {
    let active_step = state
        .live_steps
        .iter()
        .rev()
        .find(|s| !s.done)
        .or_else(|| state.live_steps.last());

    if let Some(step) = active_step {
        let detail = step.detail.trim();
        let summary = step.summary.trim();
        if !detail.is_empty() {
            return detail.to_string();
        }
        if !summary.is_empty() {
            return summary.to_string();
        }
    }

    if let Some(said) = state.desk.iter().rev().find_map(|e| match &e.item {
        DeskItem::Words { said, .. } if !said.trim().is_empty() => Some(said.trim()),
        _ => None,
    }) {
        return said.to_string();
    }

    let phase = state.voice.work_phase.trim();
    if !phase.is_empty() {
        return phase.to_string();
    }
    String::new()
}

/// Collects all real artifacts touched by the agent for the rising background stream.
fn collect_stream_artifacts(state: &AppState) -> Vec<StreamArtifact> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for entry in &state.desk {
        match &entry.item {
            DeskItem::Reference { title, strip }
                if !strip.trim().is_empty() && Path::new(strip.trim()).is_file() =>
            {
                let path = strip.trim().to_string();
                // Queue up to 3 distinct frames from each reference strip so multiple stills
                // drift upward like cinema film clips.
                for frame_index in 0..3usize {
                    let key = format!("ref:{}:{frame_index}", entry.key);
                    if seen.insert(key.clone()) {
                        out.push(StreamArtifact::Image {
                            key,
                            path: path.clone(),
                            label: title.trim().to_string(),
                            is_reference: true,
                            frame_index,
                        });
                    }
                }
            }
            DeskItem::Picture { name, path }
                if !path.trim().is_empty() && picture_eligible_for_stage(path.trim()) =>
            {
                let key = format!("pic:{}", path.trim());
                if seen.insert(key.clone()) {
                    out.push(StreamArtifact::Image {
                        key,
                        path: path.trim().to_string(),
                        label: name.trim().to_string(),
                        is_reference: false,
                        frame_index: 0,
                    });
                }
            }
            DeskItem::Sound { name, peaks, .. } if !peaks.is_empty() => {
                let key = format!("snd:{}", entry.key);
                if seen.insert(key.clone()) {
                    out.push(StreamArtifact::WaveSlip {
                        key,
                        name: name.clone(),
                        peaks: peaks.clone(),
                    });
                }
            }
            DeskItem::FileText { name, lines }
                if !name.trim().is_empty() && !is_internal_doc_name(name) =>
            {
                let key = format!("file:{}", name.trim());
                if seen.insert(key.clone()) {
                    let snippet: Vec<String> = lines
                        .iter()
                        .map(|l| l.trim())
                        .filter(|l| !l.is_empty())
                        .take(3)
                        .map(|l| truncate_chars(l, 34))
                        .collect();
                    out.push(StreamArtifact::FileSlip {
                        key,
                        name: name.trim().to_string(),
                        lines: snippet,
                    });
                }
            }
            DeskItem::Words { said, target } if !said.trim().is_empty() => {
                let key = format!("words:{}", entry.key);
                if seen.insert(key.clone()) {
                    out.push(StreamArtifact::NoteSlip {
                        key,
                        title: truncate_chars(said.trim(), 38),
                        detail: truncate_chars(target.trim(), 38),
                    });
                }
            }
            _ => {}
        }
    }

    // Saved references with strips on disk.
    for saved in &state.studying.saved {
        if let Some(strip) = saved
            .strip_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty() && Path::new(p).is_file())
        {
            for frame_index in 0..2usize {
                let key = format!("saved:{}:{frame_index}", saved.id);
                if seen.insert(key.clone()) {
                    out.push(StreamArtifact::Image {
                        key,
                        path: strip.to_string(),
                        label: saved.title.trim().to_string(),
                        is_reference: true,
                        frame_index,
                    });
                }
            }
        }
    }

    // Found references from library searches.
    for found in &state.studying.found {
        let title = found.title.trim();
        if title.is_empty() {
            continue;
        }
        let key = format!("found:{}", found.id);
        if seen.insert(key.clone()) {
            let detail = if !found.maker.trim().is_empty() {
                found.maker.trim().to_string()
            } else {
                found.length_label.clone()
            };
            out.push(StreamArtifact::NoteSlip {
                key,
                title: truncate_chars(title, 34),
                detail: truncate_chars(&detail, 30),
            });
        }
    }

    // Recent live work steps ensure the stream always has real items from second 1.
    for step in state.live_steps.iter().rev().take(8) {
        let detail = step.detail.trim();
        let summary = step.summary.trim();
        let title = if !detail.is_empty() { detail } else { summary };
        if title.is_empty() {
            continue;
        }
        let key = format!("step:{title}");
        if seen.insert(key.clone()) {
            let sub = if !detail.is_empty() && !summary.eq_ignore_ascii_case(detail) {
                summary
            } else {
                ""
            };
            out.push(StreamArtifact::NoteSlip {
                key,
                title: truncate_chars(title, 36),
                detail: truncate_chars(sub, 30),
            });
        }
    }

    out
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        let head: String = text.chars().take(max.saturating_sub(3)).collect();
        format!("{head}...")
    }
}

/// Resolves the stage mode (`Access`, `Crafting`, or `Quiet`).
///
/// While actively working (and not paused), a running macOS guarded-folder prompt stays inside
/// `StageModeKind::Crafting` as an inline `access_notice` so the rising crafting stream never
/// unmounts or resets mid-session.
fn resolve_stage_mode(state: &AppState, working: bool) -> StageModeKind {
    let active_access = state.desk.iter().rev().find_map(|entry| match &entry.item {
        DeskItem::Access {
            places,
            said,
            running,
        } if *running => Some((places.as_slice(), said.as_str())),
        _ => None,
    });

    // Standalone Access screen only when not actively crafting (idle or paused).
    if (!working || state.held)
        && let Some((places, said)) = active_access
    {
        return StageModeKind::Access {
            headline: format!("Looking in {}", crate::drawer::join_places(places)),
            subtitle: said.to_string(),
        };
    }

    // Priority 1: Plan approval or explicit pause.
    if state
        .plan_progress
        .as_ref()
        .is_some_and(|p| p.total > 0 && p.awaiting_approval)
    {
        return StageModeKind::Quiet {
            headline: "Review the plan to start building".to_string(),
        };
    }
    if state.held {
        return StageModeKind::Quiet {
            headline: "Agent paused".to_string(),
        };
    }

    // Priority 2: Active crafting stage with custom SVG display centerpiece + rising stream.
    if working {
        let seed = project_seed(&state.project.id, &state.project.title);
        let mood = detect_wordmark_mood(state);
        let wordmark = StageWordmark::pick(mood, seed);
        let subtitle = live_activity_subtitle(state);
        let access_notice = active_access.map(|(places, _)| {
            format!(
                "Looking in {}. macOS may ask you to allow kino.",
                crate::drawer::join_places(places)
            )
        });
        return StageModeKind::Crafting {
            wordmark,
            subtitle,
            access_notice,
        };
    }

    StageModeKind::Quiet {
        headline: "Send a note to start".to_string(),
    }
}

/// One live rising particle drifting upward across the crafting stage.
#[derive(Clone, Debug)]
struct RisingParticle {
    artifact: StreamArtifact,
    lane: usize,
    /// Normalized vertical progress `0.0` (below bottom edge) -> `1.0` (above top edge).
    progress: f32,
    /// Full traversal duration in seconds (outer lanes move slightly faster than far center lane).
    duration_secs: f32,
    /// Deterministic phase seed for gentle horizontal sway and lane jitter.
    seed: f32,
    /// Depth scale multiplier (`0.78..1.02`).
    scale: f32,
    /// Base peak opacity before fade-in/out and center-zone attenuation.
    base_opacity: f32,
}

/// Persistent queue and rising particle simulation held in GPUI element state across frames.
#[derive(Clone, Default)]
struct RisingStreamState {
    seen_keys: HashSet<String>,
    pending_queue: VecDeque<StreamArtifact>,
    pool: Vec<StreamArtifact>,
    particles: Vec<RisingParticle>,
    next_id: u64,
    recycle_cursor: usize,
    spawn_cooldown: f32,
    seeded: bool,
    /// Stabilized foreground subtitle so rapid tool bursts never strobe the center text.
    shown_subtitle: String,
    subtitle_age: f32,
    /// Stabilized foreground wordmark with dwell hysteresis so quick tool bursts never flip phrases.
    shown_wordmark: Option<StageWordmark>,
    wordmark_age: f32,
}

impl RisingStreamState {
    /// Ingests newly discovered artifacts into the queue without flashing or replacing live ones.
    fn ingest(&mut self, incoming: &[StreamArtifact]) {
        for item in incoming {
            let key = item.key();
            if self.seen_keys.insert(key.to_string()) {
                // Prefer showing images and measured soundtracks promptly at the front of the queue.
                if matches!(
                    item,
                    StreamArtifact::Image { .. } | StreamArtifact::WaveSlip { .. }
                ) {
                    self.pending_queue.push_front(item.clone());
                } else {
                    self.pending_queue.push_back(item.clone());
                }
                self.pool.push(item.clone());
                if self.pool.len() > MAX_STREAM_POOL {
                    self.pool.remove(0);
                }
            }
        }
    }

    /// Pre-populates 3-4 staggered particles on the first frame so the stage never starts empty.
    fn seed_initial_if_needed(&mut self) {
        if self.seeded || !self.particles.is_empty() || self.pool.is_empty() {
            return;
        }
        self.seeded = true;
        let initial_slots: [(usize, f32); 4] = [(0, 0.22), (4, 0.44), (1, 0.66), (3, 0.80)];
        for (lane, progress) in initial_slots {
            let Some(artifact) = self.pop_next_artifact() else {
                break;
            };
            self.push_particle(artifact, lane, progress);
        }
        self.spawn_cooldown = 0.65;
    }

    fn pop_next_artifact(&mut self) -> Option<StreamArtifact> {
        if let Some(fresh) = self.pending_queue.pop_front() {
            return Some(fresh);
        }
        if self.pool.is_empty() {
            return None;
        }
        let idx = self.recycle_cursor % self.pool.len();
        self.recycle_cursor = self.recycle_cursor.wrapping_add(1);
        Some(self.pool[idx].clone())
    }

    fn pick_free_lane(&self) -> Option<usize> {
        // Order lanes to favor outer flanks first, keeping the center airy around the wordmark.
        let order = [0usize, 4, 1, 3, 2];
        let start = (self.next_id as usize) % order.len();
        for offset in 0..order.len() {
            let lane = order[(start + offset) % order.len()];
            let blocked = self
                .particles
                .iter()
                .any(|p| p.lane == lane && p.progress < 0.34);
            if !blocked {
                return Some(lane);
            }
        }
        None
    }

    fn push_particle(&mut self, artifact: StreamArtifact, lane: usize, progress: f32) {
        self.next_id += 1;
        let id = self.next_id;
        let seed =
            ((id.wrapping_mul(2654435761) & 0xffff) as f32 / 65535.0) * std::f32::consts::TAU;
        let (duration_secs, scale, base_opacity) = match lane {
            0 | 4 => (10.4 + (id % 3) as f32 * 0.9, 0.96, 0.68),
            1 | 3 => (12.2 + (id % 3) as f32 * 0.9, 0.86, 0.50),
            _ => (14.0 + (id % 2) as f32 * 1.1, 0.78, 0.32),
        };
        self.particles.push(RisingParticle {
            artifact,
            lane,
            progress,
            duration_secs,
            seed,
            scale,
            base_opacity,
        });
    }

    fn tick(
        &mut self,
        dt: f32,
        active: bool,
        latest_subtitle: &str,
        requested_wordmark: Option<StageWordmark>,
    ) {
        self.subtitle_age += dt;
        if self.shown_subtitle.is_empty()
            || (self.subtitle_age >= SUBTITLE_HOLD_SECS
                && !latest_subtitle.is_empty()
                && self.shown_subtitle != latest_subtitle)
        {
            self.shown_subtitle = latest_subtitle.to_string();
            self.subtitle_age = 0.0;
        }

        self.wordmark_age += dt;
        if let Some(req) = requested_wordmark
            && (self.shown_wordmark.is_none()
                || (self.wordmark_age >= WORDMARK_HOLD_SECS && self.shown_wordmark != Some(req)))
        {
            self.shown_wordmark = Some(req);
            self.wordmark_age = 0.0;
        }

        self.seed_initial_if_needed();
        if !active {
            return;
        }

        for p in &mut self.particles {
            p.progress += dt / p.duration_secs.max(4.0);
        }
        self.particles.retain(|p| p.progress < 1.0);

        self.spawn_cooldown -= dt;
        if self.spawn_cooldown <= 0.0 && self.particles.len() < MAX_ACTIVE_PARTICLES {
            let has_fresh = !self.pending_queue.is_empty();
            if let Some(lane) = self.pick_free_lane()
                && let Some(artifact) = self.pop_next_artifact()
            {
                self.push_particle(artifact, lane, 0.0);
                self.spawn_cooldown = if has_fresh {
                    FRESH_SPAWN_INTERVAL_SECS
                } else {
                    RECYCLE_SPAWN_INTERVAL_SECS
                };
            } else {
                self.spawn_cooldown = 0.25;
            }
        }
    }
}

/// Smooth pose sampled per frame for calm buoyancy, subtle pointer parallax, live vector clock,
/// stabilized wordmark, and rising particles.
#[derive(Clone, Debug, Default)]
struct SpatialPose {
    px: f32,
    py: f32,
    float_a: f32,
    active_secs: f32,
    particles: Vec<RisingParticle>,
    subtitle: String,
    wordmark: Option<StageWordmark>,
}

#[derive(Clone, Copy, Default)]
struct PointerGoal {
    target_x: f32,
    target_y: f32,
    inside: bool,
}

#[derive(Clone)]
struct SpatialMotionState {
    goal: Rc<RefCell<PointerGoal>>,
    cur_x: f32,
    cur_y: f32,
    active_secs: f32,
    drift_amp: f32,
    last_tick: Option<Instant>,
    stream: RisingStreamState,
}

impl Default for SpatialMotionState {
    fn default() -> Self {
        Self {
            goal: Rc::new(RefCell::new(PointerGoal::default())),
            cur_x: 0.0,
            cur_y: 0.0,
            active_secs: 0.0,
            drift_amp: 0.0,
            last_tick: None,
            stream: RisingStreamState::default(),
        }
    }
}

impl SpatialMotionState {
    #[allow(clippy::too_many_arguments)]
    fn step(
        &mut self,
        active: bool,
        track_pointer: bool,
        reduce_motion: bool,
        incoming: &[StreamArtifact],
        latest_subtitle: &str,
        requested_wordmark: Option<StageWordmark>,
        now: Instant,
    ) -> (SpatialPose, bool) {
        self.stream.ingest(incoming);

        if reduce_motion {
            self.stream.seed_initial_if_needed();
            self.stream.shown_subtitle = latest_subtitle.to_string();
            if let Some(req) = requested_wordmark {
                self.stream.shown_wordmark = Some(req);
            }
            self.cur_x = 0.0;
            self.cur_y = 0.0;
            self.drift_amp = 0.0;
            self.last_tick = None;
            return (
                SpatialPose {
                    particles: self.stream.particles.clone(),
                    subtitle: self.stream.shown_subtitle.clone(),
                    wordmark: self.stream.shown_wordmark,
                    ..SpatialPose::default()
                },
                false,
            );
        }

        let dt = self
            .last_tick
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .clamp(0.0, 0.05);

        let target_amp = if active { 1.0 } else { 0.0 };
        let amp_alpha = 1.0 - (-dt * DRIFT_EASE_RATE).exp();
        self.drift_amp += (target_amp - self.drift_amp) * amp_alpha;
        if (target_amp - self.drift_amp).abs() < 0.002 {
            self.drift_amp = target_amp;
        }
        if self.drift_amp > 0.001 {
            self.active_secs += dt;
        }

        let (gx, gy, inside) = if track_pointer {
            let g = *self.goal.borrow();
            (g.target_x, g.target_y, g.inside)
        } else {
            (0.0, 0.0, false)
        };
        let p_alpha = 1.0 - (-dt * PARALLAX_DAMP_RATE).exp();
        self.cur_x += (gx - self.cur_x) * p_alpha;
        self.cur_y += (gy - self.cur_y) * p_alpha;

        let pointer_settled = (gx - self.cur_x).abs() < 0.0015 && (gy - self.cur_y).abs() < 0.0015;
        if pointer_settled {
            self.cur_x = gx;
            self.cur_y = gy;
        }

        self.stream
            .tick(dt, active, latest_subtitle, requested_wordmark);

        let running =
            active || self.drift_amp > 0.002 || (track_pointer && (inside || !pointer_settled));
        self.last_tick = running.then_some(now);

        let fa =
            (self.active_secs * std::f32::consts::TAU / FLOAT_A_PERIOD_SECS).sin() * self.drift_amp;

        (
            SpatialPose {
                px: self.cur_x,
                py: self.cur_y,
                float_a: fa,
                active_secs: self.active_secs,
                particles: self.stream.particles.clone(),
                subtitle: self.stream.shown_subtitle.clone(),
                wordmark: self.stream.shown_wordmark,
            },
            running,
        )
    }
}

/// Requests animation frames strictly while moving or active, and zero on idle.
struct SpatialTableMotion {
    id: ElementId,
    active: bool,
    track_pointer: bool,
    reduce_motion: bool,
    incoming: Vec<StreamArtifact>,
    latest_subtitle: String,
    requested_wordmark: Option<StageWordmark>,
    build: Option<Box<dyn FnOnce(SpatialPose) -> AnyElement>>,
}

#[allow(clippy::too_many_arguments)]
fn spatial_table_motion<E: IntoElement>(
    id: impl Into<ElementId>,
    active: bool,
    track_pointer: bool,
    reduce_motion: bool,
    incoming: Vec<StreamArtifact>,
    latest_subtitle: String,
    requested_wordmark: Option<StageWordmark>,
    build: impl FnOnce(SpatialPose) -> E + 'static,
) -> SpatialTableMotion {
    SpatialTableMotion {
        id: id.into(),
        active,
        track_pointer,
        reduce_motion,
        incoming,
        latest_subtitle,
        requested_wordmark,
        build: Some(Box::new(move |pose| build(pose).into_any_element())),
    }
}

struct SpatialLayoutState {
    element: AnyElement,
    goal: Rc<RefCell<PointerGoal>>,
    track_pointer: bool,
    reduce_motion: bool,
}

impl Element for SpatialTableMotion {
    type RequestLayoutState = SpatialLayoutState;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let reduce_motion = self.reduce_motion || motion_reduced(cx);
        let active = self.active;
        let track_pointer = self.track_pointer;
        let incoming = std::mem::take(&mut self.incoming);
        let latest_subtitle = std::mem::take(&mut self.latest_subtitle);
        let requested_wordmark = self.requested_wordmark;
        let (pose, goal, running) = match global_id {
            Some(gid) => window.with_element_state(gid, |state: Option<SpatialMotionState>, _| {
                let mut st = state.unwrap_or_default();
                let (pose, running) = st.step(
                    active,
                    track_pointer,
                    reduce_motion,
                    &incoming,
                    &latest_subtitle,
                    requested_wordmark,
                    Instant::now(),
                );
                let goal = Rc::clone(&st.goal);
                ((pose, goal, running), st)
            }),
            None => (
                SpatialPose::default(),
                Rc::new(RefCell::new(PointerGoal::default())),
                false,
            ),
        };
        if running {
            window.request_animation_frame();
        }
        let build = self.build.take().expect("spatial motion laid out once");
        let mut element = build(pose);
        let layout_id = element.request_layout(window, cx);
        (
            layout_id,
            SpatialLayoutState {
                element,
                goal,
                track_pointer,
                reduce_motion,
            },
        )
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        state.element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        state.element.paint(window, cx);
        if state.reduce_motion || !state.track_pointer {
            return;
        }
        let goal = Rc::clone(&state.goal);
        let view = window.current_view();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let w = f32::from(bounds.size.width).max(1.0);
            let h = f32::from(bounds.size.height).max(1.0);
            let inside = bounds.contains(&ev.position);
            let mut g = goal.borrow_mut();
            if inside {
                let nx = (((f32::from(ev.position.x - bounds.origin.x) / w) - 0.5) * 2.0)
                    .clamp(-1.0, 1.0);
                let ny = (((f32::from(ev.position.y - bounds.origin.y) / h) - 0.5) * 2.0)
                    .clamp(-1.0, 1.0);
                if !g.inside || (nx - g.target_x).abs() > 0.015 || (ny - g.target_y).abs() > 0.015 {
                    g.target_x = nx;
                    g.target_y = ny;
                    g.inside = true;
                    cx.notify(view);
                }
            } else if g.inside {
                g.inside = false;
                g.target_x = 0.0;
                g.target_y = 0.0;
                cx.notify(view);
            }
        });
    }
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Computes visual `(x, y, opacity)` for one rising particle and attenuates gently when passing
/// behind the central SVG wordmark so the centerpiece stays effortlessly readable.
fn particle_layout(
    p: &RisingParticle,
    pose: &SpatialPose,
    stage_w: f32,
    stage_h: f32,
    item_w: f32,
    item_h: f32,
) -> (f32, f32, f32) {
    let lane_frac = STREAM_LANES[p.lane.min(STREAM_LANES.len() - 1)];
    let lane_jitter = (p.seed.cos()) * 0.025;
    let sway = (p.progress * std::f32::consts::TAU * 1.15 + p.seed).sin() * 14.0;
    let parallax_x = pose.px * (4.0 + p.scale * 6.0);
    let parallax_y = pose.py * (2.5 + p.scale * 4.0);

    let center_x = stage_w * (lane_frac + lane_jitter) + sway + parallax_x;
    let start_y = stage_h + item_h * 0.5 + 32.0;
    let end_y = -item_h * 0.5 - 32.0;
    let center_y = start_y + (end_y - start_y) * p.progress + parallax_y;

    let fade_in = smoothstep(0.0, 0.16, p.progress);
    let fade_out = 1.0 - smoothstep(0.78, 0.98, p.progress);

    // Gentle center-zone attenuation behind the animated 2D vector centerpiece so type stays sharp.
    let dx_n = (center_x / stage_w.max(1.0) - 0.5) / 0.28;
    let dy_n = (center_y / stage_h.max(1.0) - 0.49) / 0.22;
    let dist = (dx_n * dx_n + dy_n * dy_n).sqrt();
    let center_attenuation = 0.14 + 0.86 * smoothstep(0.58, 1.30, dist);

    let opacity = (p.base_opacity * fade_in * fade_out * center_attenuation).clamp(0.0, 0.88);
    let margin = 18.0_f32;
    let left = (center_x - item_w * 0.5).clamp(margin, (stage_w - item_w - margin).max(margin));
    let top = center_y - item_h * 0.5;
    (left, top, opacity)
}

fn render_floating_particle(
    p: &RisingParticle,
    pose: &SpatialPose,
    pal: TablePalette,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
) -> Option<Div> {
    match &p.artifact {
        StreamArtifact::Image {
            path,
            is_reference,
            frame_index,
            ..
        } => {
            let max_w = (stage_w * 0.22).clamp(124.0, 210.0) * p.scale;
            let max_h = (stage_h * 0.22).clamp(86.0, 142.0) * p.scale;
            let deck = flipbook_deck(path, *is_reference, max_w, max_h, 10.0, pal.dark, 0.78)?;
            let idx = (deck.best_index + *frame_index) % deck.frames.len();
            let card: RotatedCard = deck.frames[idx].clone();
            let (left, top, opacity) =
                particle_layout(p, pose, stage_w, stage_h, deck.frame_w, deck.frame_h);
            if opacity <= 0.01 {
                return None;
            }
            Some(
                div()
                    .absolute()
                    .left(px(left - card.pad_x))
                    .top(px(top - card.pad_y))
                    .w(px(card.width))
                    .h(px(card.height))
                    .opacity(opacity)
                    .child(img(card.image).size_full().object_fit(ObjectFit::Fill)),
            )
        }
        StreamArtifact::FileSlip { name, lines, .. } => {
            let w = (188.0 * p.scale).clamp(146.0, 206.0);
            let h = if lines.is_empty() { 42.0 } else { 78.0 };
            let (left, top, opacity) = particle_layout(p, pose, stage_w, stage_h, w, h);
            if opacity <= 0.01 {
                return None;
            }
            let mut slip = div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(w))
                .px(px(12.0))
                .py(px(9.0))
                .rounded(px(11.0))
                .bg(pal.slip_bg)
                .opacity(opacity)
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.ink)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(name.clone()),
                );
            for line in lines.iter().take(3) {
                slip = slip.child(
                    div()
                        .font_family(fonts.code_mono.clone())
                        .text_size(px(9.5))
                        .line_height(px(12.5))
                        .text_color(pal.dim)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(line.clone()),
                );
            }
            Some(slip)
        }
        StreamArtifact::WaveSlip { name, peaks, .. } => {
            let w = (196.0 * p.scale).clamp(152.0, 212.0);
            let h = 68.0;
            let (left, top, opacity) = particle_layout(p, pose, stage_w, stage_h, w, h);
            if opacity <= 0.01 {
                return None;
            }
            let bars = crate::desk::wave_bars(peaks, 26);
            let accent = pal.wave_accent;
            let ink = pal.ink;
            let wave_row = div()
                .w_full()
                .h(px(28.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .children(bars.into_iter().enumerate().map(|(i, amp)| {
                    let bar_h = (amp * 26.0).clamp(3.0, 26.0);
                    let col = if i % 5 == 2 {
                        accent.opacity(0.85)
                    } else {
                        ink.opacity(0.65)
                    };
                    div().w(px(3.0)).h(px(bar_h)).rounded(px(2.0)).bg(col)
                }));
            Some(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(w))
                    .px(px(12.0))
                    .py(px(9.0))
                    .rounded(px(11.0))
                    .bg(pal.slip_bg)
                    .opacity(opacity)
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(wave_row)
                    .child(
                        div()
                            .font_family(fonts.ui_sans.clone())
                            .text_size(px(11.0))
                            .text_color(pal.dim)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(name.clone()),
                    ),
            )
        }
        StreamArtifact::NoteSlip { title, detail, .. } => {
            let w = (192.0 * p.scale).clamp(148.0, 210.0);
            let h = if detail.is_empty() { 44.0 } else { 58.0 };
            let (left, top, opacity) = particle_layout(p, pose, stage_w, stage_h, w, h);
            if opacity <= 0.01 {
                return None;
            }
            let mut slip = div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(w))
                .px(px(12.0))
                .py(px(9.0))
                .rounded(px(11.0))
                .bg(pal.slip_bg)
                .opacity(opacity)
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .font_family(fonts.ui_sans.clone())
                        .text_size(px(11.5))
                        .line_height(px(15.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.ink)
                        .line_clamp(2)
                        .child(title.clone()),
                );
            if !detail.is_empty() {
                slip = slip.child(
                    div()
                        .font_family(fonts.ui_sans.clone())
                        .text_size(px(10.5))
                        .text_color(pal.dim)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(detail.clone()),
                );
            }
            Some(slip)
        }
    }
}

/// Renders the Editorial Crafting Stage across `(stage_w x stage_h)` while the video has no
/// visual layer yet. Returns `None` once the video has a visual layer.
pub(crate) fn render_desk(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
) -> Option<Div> {
    if !state.stage_awaiting_visuals() {
        return None;
    }

    let pal = TablePalette::of(theme);
    let working = state.voice.working || state.crew.iter().any(|c| c.working);
    let reduce_motion = state.settings.reduce_motion;
    let live_anim = working && !state.held && !reduce_motion;

    match resolve_stage_mode(state, working) {
        StageModeKind::Access { headline, subtitle } => Some(render_focal_canvas(
            headline,
            subtitle,
            true,
            pal,
            fonts,
            stage_w,
            stage_h,
            live_anim,
            reduce_motion,
        )),
        StageModeKind::Quiet { headline } => Some(render_focal_canvas(
            headline,
            String::new(),
            false,
            pal,
            fonts,
            stage_w,
            stage_h,
            false,
            reduce_motion,
        )),
        StageModeKind::Crafting {
            wordmark,
            subtitle,
            access_notice,
        } => {
            let artifacts = collect_stream_artifacts(state);
            Some(render_crafting_stage(
                wordmark,
                subtitle,
                access_notice,
                artifacts,
                pal,
                fonts,
                stage_w,
                stage_h,
                live_anim,
                reduce_motion,
            ))
        }
    }
}

/// Renders the active crafting canvas: clean matte cinema surface + rising artifact stream +
/// animated 2D vector SVG centerpiece centered on top.
#[allow(clippy::too_many_arguments)]
fn render_crafting_stage(
    wordmark: StageWordmark,
    latest_subtitle: String,
    access_notice: Option<String>,
    incoming_artifacts: Vec<StreamArtifact>,
    pal: TablePalette,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    live_anim: bool,
    reduce_motion: bool,
) -> Div {
    let fonts = fonts.clone();
    let max_wordmark_w = (stage_w * 0.72).clamp(220.0, 520.0);

    div()
        .size_full()
        .relative()
        .bg(pal.surface)
        .overflow_hidden()
        .child(div().absolute().inset_0().child(breathing_fill(
            "desk-focal-breath".into(),
            live_anim,
            pal.ambient_breath,
            0.0,
            if pal.dark { 0.016 } else { 0.012 },
            1.0 / AMBIENT_BREATH_PERIOD_SECS,
        )))
        .child(spatial_table_motion(
            "desk-rising-crafting",
            live_anim,
            true,
            reduce_motion,
            incoming_artifacts,
            latest_subtitle,
            Some(wordmark),
            move |pose| {
                // Background layer: rising real artifacts drifting bottom -> top.
                let mut stream_layer = div().absolute().inset_0().overflow_hidden();
                for particle in &pose.particles {
                    if let Some(el) =
                        render_floating_particle(particle, &pose, pal, &fonts, stage_w, stage_h)
                    {
                        stream_layer = stream_layer.child(el);
                    }
                }

                // Foreground layer: animated 2D vector SVG centerpiece anchored calmly in the
                // center with zero box, zero pill, and zero corner brackets; live 60fps Metal
                // vector animation runs on `pose.active_secs` with subtle pointer parallax.
                let active_wordmark = pose.wordmark.unwrap_or(wordmark);
                let wordmark_key = active_wordmark.key();
                let wordmark_label = active_wordmark.label().to_string();
                let wordmark_canvas = render_animated_wordmark(
                    active_wordmark,
                    max_wordmark_w,
                    pal.dark,
                    pose.active_secs,
                    pose.px,
                    pose.py,
                    reduce_motion,
                );

                let mut center_inner = div()
                    .relative()
                    .left(px(pose.px * 3.5))
                    .top(px(pose.py * 2.0 + pose.float_a * 2.4))
                    .px(px(20.0))
                    .py(px(12.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0));

                if let Some(wordmark_el) = wordmark_canvas {
                    center_inner = center_inner.child(
                        crate::motion::entrance(
                            SharedString::from(format!("wm-{wordmark_key}")),
                            wordmark_el,
                        )
                        .rise(6.0)
                        .duration(Duration::from_millis(360)),
                    );
                } else {
                    center_inner = center_inner.child(render_headline_fade(
                        "desk-focal-headline",
                        wordmark_label,
                        28.0,
                        true,
                        pal,
                        &fonts,
                    ));
                }

                let (status_line, status_color) = match access_notice.as_deref().map(str::trim) {
                    Some(notice) if !notice.is_empty() => (notice.to_string(), pal.amber),
                    _ => (pose.subtitle.trim().to_string(), pal.dim),
                };
                if !status_line.is_empty() {
                    center_inner = center_inner.child(
                        div()
                            .max_w(px((stage_w * 0.66).clamp(200.0, 480.0)))
                            .text_center()
                            .font_family(fonts.ui_sans.clone())
                            .text_size(px(13.0))
                            .line_height(relative(1.4))
                            .text_color(status_color)
                            .line_clamp(1)
                            .child(crate::motion::key_fade(
                                "desk-crafting-subtitle",
                                status_line,
                                move |prev, next, t| {
                                    let mut box_el = div().w_full().relative();
                                    if let Some(old) = prev.filter(|_| t < 0.999) {
                                        box_el = box_el.child(
                                            div()
                                                .absolute()
                                                .inset_0()
                                                .opacity(1.0 - t)
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .child(old),
                                        );
                                    }
                                    box_el.child(
                                        div()
                                            .opacity(t)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(next),
                                    )
                                },
                            )),
                    );
                }

                let center_layer = div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(center_inner);

                div()
                    .size_full()
                    .relative()
                    .overflow_hidden()
                    .child(stream_layer)
                    .child(center_layer)
            },
        ))
}

/// Quiet centered focal stage for macOS access prompts, pause, plan approval, or idle state.
#[allow(clippy::too_many_arguments)]
fn render_focal_canvas(
    headline: String,
    subtitle: String,
    is_access: bool,
    pal: TablePalette,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    live_anim: bool,
    reduce_motion: bool,
) -> Div {
    let pad = (stage_w * 0.08).clamp(24.0, 72.0);
    let title_size = if stage_h < 220.0 {
        17.0
    } else if headline.chars().count() > 48 {
        20.0
    } else {
        24.0
    };
    let fonts = fonts.clone();

    div()
        .size_full()
        .relative()
        .bg(pal.surface)
        .overflow_hidden()
        .child(div().absolute().inset_0().child(breathing_fill(
            "desk-focal-breath".into(),
            live_anim,
            pal.ambient_breath,
            0.0,
            if pal.dark { 0.014 } else { 0.010 },
            1.0 / AMBIENT_BREATH_PERIOD_SECS,
        )))
        .child(spatial_table_motion(
            "desk-spatial-focal",
            live_anim,
            live_anim,
            reduce_motion,
            Vec::new(),
            subtitle.clone(),
            None,
            move |pose| {
                let mut center = div()
                    .w_full()
                    .max_w(px(520.0))
                    .relative()
                    .left(px(pose.px * 4.0))
                    .top(px(pose.py * 2.5 + pose.float_a * 2.2))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(render_headline_fade(
                        "desk-focal-headline",
                        headline,
                        title_size,
                        true,
                        pal,
                        &fonts,
                    ));

                if !subtitle.is_empty() {
                    center = center.child(
                        div()
                            .w_full()
                            .text_center()
                            .font_family(fonts.ui_sans.clone())
                            .text_size(px(13.5))
                            .line_height(relative(1.42))
                            .text_color(pal.dim)
                            .line_clamp(2)
                            .child(subtitle),
                    );
                }

                if is_access {
                    center = center.child(
                        div()
                            .text_center()
                            .font_family(fonts.ui_sans.clone())
                            .text_size(px(13.0))
                            .text_color(pal.amber)
                            .child("macOS may ask you to allow kino."),
                    );
                }

                div()
                    .size_full()
                    .p(px(pad))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(center)
            },
        ))
}

/// Cross-fading focal headline in bundled `Plus Jakarta Sans` (`fonts.display`).
fn render_headline_fade(
    id: &'static str,
    headline: String,
    title_size: f32,
    centered: bool,
    pal: TablePalette,
    fonts: &BundledFonts,
) -> Div {
    div()
        .w_full()
        .overflow_hidden()
        .when(centered, |el| el.text_center())
        .font_family(fonts.display.clone())
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(title_size))
        .line_height(relative(1.28))
        .text_color(pal.ink)
        .line_clamp(3)
        .child(crate::motion::key_fade(
            id,
            headline,
            move |prev, next, t| {
                let mut box_el = div().w_full().relative();
                if let Some(old) = prev.filter(|_| t < 0.999) {
                    box_el = box_el.child(
                        div()
                            .absolute()
                            .inset_0()
                            .opacity(1.0 - t)
                            .line_clamp(3)
                            .child(old),
                    );
                }
                box_el.child(div().opacity(t).line_clamp(3).child(next))
            },
        ))
}

/// Renders a calm breathing solid-fill overlay using `loop_canvas` (zero idle frames when inactive
/// or under Reduce Motion).
pub(crate) fn breathing_fill(
    id: SharedString,
    active: bool,
    color: Hsla,
    min_alpha: f32,
    span_alpha: f32,
    freq_hz: f32,
) -> Div {
    div().size_full().child(crate::motion::loop_canvas(
        id,
        active,
        move |bounds, age, still, window| {
            let wave = if still || !active {
                0.5
            } else {
                0.5 + 0.5 * (age.unwrap_or(0.0) * std::f32::consts::TAU * freq_hz).sin()
            };
            window.paint_quad(gpui::fill(
                bounds,
                color.opacity((min_alpha + span_alpha * wave).clamp(0.0, 1.0)),
            ));
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::DeskEntry;
    use crate::state::WorkStep;

    #[test]
    fn resolve_stage_mode_keeps_crafting_during_active_access_and_ignores_search_detail_moods() {
        let mut s = AppState::demo_empty_1s();
        s.project.id = "proj-godspeed".into();
        s.voice.working = true;
        s.live_steps = vec![WorkStep {
            summary: "Searching library".into(),
            detail: "Find godspeed assets, song file, and memories".into(),
            done: false,
            ..Default::default()
        }];
        assert!(matches!(
            resolve_stage_mode(&s, true),
            StageModeKind::Crafting {
                access_notice: None,
                ..
            }
        ));
        // Mentioning "song" in a file-search detail must NOT flip mood to Sound.
        assert_eq!(detect_wordmark_mood(&s), WordmarkMood::Cooking);

        // Actual audio/music summary or newly added Sound desk item flips cleanly to Sound.
        s.live_steps.push(WorkStep {
            summary: "Measuring soundtrack beats".into(),
            done: false,
            ..Default::default()
        });
        assert_eq!(detect_wordmark_mood(&s), WordmarkMood::Sound);

        s.live_steps.push(WorkStep {
            summary: "Searching files".into(),
            done: false,
            ..Default::default()
        });
        s.desk.push(DeskEntry {
            key: "snd-1".into(),
            item: DeskItem::Sound {
                name: "Scorned".into(),
                src: "scorned.mp3".into(),
                peaks: vec![0.4, 0.8],
            },
        });
        assert_eq!(detect_wordmark_mood(&s), WordmarkMood::Sound);

        s.live_steps.push(WorkStep {
            summary: "Editing".into(),
            detail: "Cut intro shots on beat".into(),
            done: false,
            ..Default::default()
        });
        assert_eq!(detect_wordmark_mood(&s), WordmarkMood::Editing);

        s.live_steps.push(WorkStep {
            summary: "Looking at frames".into(),
            done: false,
            ..Default::default()
        });
        assert_eq!(detect_wordmark_mood(&s), WordmarkMood::Polishing);

        // Active macOS guarded-folder prompt while working stays in Crafting with an inline
        // amber notice instead of unmounting the rising stream.
        s.desk.push(DeskEntry {
            key: "acc1".into(),
            item: DeskItem::Access {
                places: vec!["Desktop".into(), "Downloads".into()],
                said: "Reading clip".into(),
                running: true,
            },
        });
        assert!(matches!(
            resolve_stage_mode(&s, true),
            StageModeKind::Crafting {
                access_notice: Some(ref notice),
                ..
            } if notice.contains("Looking in") && notice.contains("macOS may ask you to allow kino.")
        ));

        // Standalone Access screen is returned only when not actively working or paused.
        assert!(matches!(
            resolve_stage_mode(&s, false),
            StageModeKind::Access { ref headline, .. } if headline.contains("Looking in")
        ));
        s.held = true;
        assert!(matches!(
            resolve_stage_mode(&s, true),
            StageModeKind::Access { ref headline, .. } if headline.contains("Looking in")
        ));
    }

    #[test]
    fn internal_kino_skill_docs_are_filtered_from_rising_stream() {
        for name in [
            "SKILL.md",
            "moves.md",
            "fields.md",
            "references/sound.md",
            "taste.md",
            "script-layers.md",
            "3d.md",
            "plan.md",
            "building-blocks.md",
            "instructions.md",
            "screens.md",
        ] {
            assert!(
                is_internal_doc_name(name),
                "expected internal doc {name} to be filtered"
            );
        }
        assert!(!is_internal_doc_name("README.md"));
        assert!(!is_internal_doc_name("fly.py"));
    }

    #[test]
    fn wordmark_dwell_hysteresis_holds_phrase_for_twelve_seconds() {
        let mut stream = RisingStreamState::default();
        stream.tick(0.016, true, "Searching", Some(StageWordmark::StudyingCraft));
        assert_eq!(stream.shown_wordmark, Some(StageWordmark::StudyingCraft));

        // Requesting a new phrase before WORDMARK_HOLD_SECS keeps the current phrase steady.
        for _ in 0..100 {
            stream.tick(0.1, true, "Mixing", Some(StageWordmark::LockingBeat));
        }
        assert_eq!(stream.shown_wordmark, Some(StageWordmark::StudyingCraft));

        // Once >= WORDMARK_HOLD_SECS have elapsed, the phrase transitions cleanly.
        for _ in 0..30 {
            stream.tick(0.1, true, "Mixing", Some(StageWordmark::LockingBeat));
        }
        assert_eq!(stream.shown_wordmark, Some(StageWordmark::LockingBeat));
    }

    #[test]
    fn rising_stream_queues_rapid_bursts_and_rises_bottom_to_top_without_lane_collisions() {
        let mut stream = RisingStreamState::default();
        let burst: Vec<StreamArtifact> = (0..10)
            .map(|i| StreamArtifact::FileSlip {
                key: format!("f-{i}"),
                name: format!("file_{i}.rs"),
                lines: vec!["fn main() {}".into()],
            })
            .collect();
        stream.ingest(&burst);
        stream.tick(
            0.016,
            true,
            "Reading files",
            Some(StageWordmark::KinoCooking),
        );

        // Pre-seeded with 4 staggered particles across distinct lanes.
        assert_eq!(stream.particles.len(), 4);
        let initial_p0 = stream.particles[0].progress;

        // Stepping forward advances progress upward and never exceeds MAX_ACTIVE_PARTICLES.
        for _ in 0..120 {
            stream.tick(
                0.05,
                true,
                "Reading files",
                Some(StageWordmark::KinoCooking),
            );
            assert!(stream.particles.len() <= MAX_ACTIVE_PARTICLES);
        }
        assert!(
            stream.particles.iter().any(|p| p.progress != initial_p0),
            "particles should drift upward over time"
        );
    }

    #[test]
    fn spatial_motion_animates_with_stationary_mouse_and_halts_on_idle_and_reduce_motion() {
        let mut st = SpatialMotionState::default();
        let t0 = Instant::now();
        let sample = vec![StreamArtifact::NoteSlip {
            key: "n1".into(),
            title: "Searching library".into(),
            detail: "Scorned - Rawthang".into(),
        }];

        let (_, running_idle) = st.step(false, false, false, &sample, "", None, t0);
        assert!(!running_idle);

        let (_, running1) = st.step(
            true,
            true,
            false,
            &sample,
            "Searching library",
            Some(StageWordmark::KinoCooking),
            t0,
        );
        assert!(running1);
        let (pose2, running2) = st.step(
            true,
            true,
            false,
            &sample,
            "Searching library",
            Some(StageWordmark::KinoCooking),
            t0 + Duration::from_millis(80),
        );
        assert!(running2);
        assert!(pose2.float_a.abs() > 0.0);
        assert!(pose2.active_secs > 0.0);
        assert!(!pose2.particles.is_empty());
        assert_eq!(pose2.wordmark, Some(StageWordmark::KinoCooking));

        let (reduced_pose, reduced_running) = st.step(
            true,
            true,
            true,
            &sample,
            "Searching library",
            Some(StageWordmark::KinoCooking),
            t0 + Duration::from_millis(160),
        );
        assert_eq!(reduced_pose.float_a, 0.0);
        assert_eq!(reduced_pose.active_secs, 0.0);
        assert!(!reduced_running);
    }
}
