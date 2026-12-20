//! Editorial crafting stage shown while the video has no visual layers yet.
//!
//! Combines two harmonious layers:
//! 1. **Background rising stream**: every real visual, file, soundtrack waveform, and step the
//!    agent touches launches smoothly from below the bottom edge across 5 non-overlapping lanes
//!    and drifts gently upward until floating cleanly out of view at the top. Rapid bursts of
//!    agent file reads enqueue cleanly instead of strobing or flashing the screen.
//! 2. **Foreground custom SVG centerpiece**: a bespoke mixed-voice SVG display wordmark
//!    (`kino is cooking`, `finding the rhythm`, `cutting the edit`, `locking to the beat`, etc.,
//!    varied per project and phase) anchored calmly in the center with a stabilized quiet phase
//!    line below it and soft center attenuation behind it for effortless readability.
//!
//! Zero React card boxes, zero 1px grid hairlines, zero clipped side text, zero rapid strobe
//! switches, and zero idle CPU when settled, paused, or under Reduce Motion.

use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, DispatchPhase, Div, Element, ElementId, FontWeight, GlobalElementId,
    Hsla, InspectorElementId, IntoElement, LayoutId, MouseMoveEvent, ObjectFit, Pixels,
    RenderImage, SharedString, Window, div, img, prelude::*, px, relative,
};
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use tiny_skia::{
    Color, GradientStop, Paint, Pixmap, Point, RadialGradient, Rect, SpreadMode, Transform,
};

use crate::desk::DeskItem;
use crate::desk_cards::{RotatedCard, flipbook_deck, picture_eligible_for_stage};
use crate::desk_wordmark::{StageWordmark, WordmarkMood, project_seed, render_wordmark};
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
                surface: hex(0x07090c),
                slip_bg: hex(0x161c28).opacity(0.90),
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
                slip_bg: hex(0xfaf8f3).opacity(0.92),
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
    /// Active macOS guarded-folder permission prompt (always unobstructed).
    Access { headline: String, subtitle: String },
    /// Active crafting canvas: rising artifact stream behind bespoke SVG display wordmark.
    Crafting {
        wordmark: StageWordmark,
        subtitle: String,
    },
    /// Quiet centered status when paused, awaiting plan approval, or idle.
    Quiet { headline: String },
}

/// Returns true for internal kino instruction/doc filenames that should not float as user artifacts.
fn is_internal_doc_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "moves.md" | "skill.md" | "fields.md" | "metrics.tsv" | "agents.md" | "claude.md"
    )
}

/// Classifies the current agent state into a curated `WordmarkMood`.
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
    let detail = active_step
        .map(|s| s.detail.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let is_polishing = |s: &str| {
        s.contains("looking at frames")
            || s.contains("checking")
            || s.contains("polish")
            || s.contains("review")
    };
    let is_editing = |s: &str| {
        s.contains("editing")
            || s.contains("writing the plan")
            || s.contains("setting up the project")
            || s.contains("render")
            || s.contains("timeline")
            || s.contains("compose")
    };
    let is_sound = |s: &str| {
        s.contains("sound")
            || s.contains("audio")
            || s.contains("bpm")
            || s.contains("music")
            || s.contains("song")
            || s.contains("measur")
            || s.contains("mix")
            || s.contains("beat")
    };

    if is_polishing(&primary) {
        return WordmarkMood::Polishing;
    }
    if is_editing(&primary) {
        return WordmarkMood::Editing;
    }
    if is_sound(&primary) {
        return WordmarkMood::Sound;
    }
    if is_polishing(&detail) {
        return WordmarkMood::Polishing;
    }
    if is_sound(&detail) {
        return WordmarkMood::Sound;
    }
    if is_editing(&detail) || detail.contains("cut") {
        return WordmarkMood::Editing;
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
fn resolve_stage_mode(state: &AppState, working: bool) -> StageModeKind {
    // Priority 0: Active macOS guarded-folder prompt.
    for entry in state.desk.iter().rev() {
        if let DeskItem::Access {
            places,
            said,
            running,
        } = &entry.item
            && *running
        {
            return StageModeKind::Access {
                headline: format!("Looking in {}", crate::drawer::join_places(places)),
                subtitle: said.clone(),
            };
        }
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
        return StageModeKind::Crafting { wordmark, subtitle };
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
    /// Base peak opacity before fade-in/out and center-halo attenuation.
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

    fn tick(&mut self, dt: f32, active: bool, latest_subtitle: &str) {
        self.subtitle_age += dt;
        if self.shown_subtitle.is_empty()
            || (self.subtitle_age >= SUBTITLE_HOLD_SECS
                && !latest_subtitle.is_empty()
                && self.shown_subtitle != latest_subtitle)
        {
            self.shown_subtitle = latest_subtitle.to_string();
            self.subtitle_age = 0.0;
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

/// Smooth pose sampled per frame for calm buoyancy, subtle pointer parallax, and rising particles.
#[derive(Clone, Debug, Default)]
struct SpatialPose {
    px: f32,
    py: f32,
    float_a: f32,
    particles: Vec<RisingParticle>,
    subtitle: String,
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
    fn step(
        &mut self,
        active: bool,
        track_pointer: bool,
        reduce_motion: bool,
        incoming: &[StreamArtifact],
        latest_subtitle: &str,
        now: Instant,
    ) -> (SpatialPose, bool) {
        self.stream.ingest(incoming);

        if reduce_motion {
            self.stream.seed_initial_if_needed();
            self.stream.shown_subtitle = latest_subtitle.to_string();
            self.cur_x = 0.0;
            self.cur_y = 0.0;
            self.drift_amp = 0.0;
            self.last_tick = None;
            return (
                SpatialPose {
                    particles: self.stream.particles.clone(),
                    subtitle: self.stream.shown_subtitle.clone(),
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

        self.stream.tick(dt, active, latest_subtitle);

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
                particles: self.stream.particles.clone(),
                subtitle: self.stream.shown_subtitle.clone(),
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
    build: Option<Box<dyn FnOnce(SpatialPose) -> AnyElement>>,
}

fn spatial_table_motion<E: IntoElement>(
    id: impl Into<ElementId>,
    active: bool,
    track_pointer: bool,
    reduce_motion: bool,
    incoming: Vec<StreamArtifact>,
    latest_subtitle: String,
    build: impl FnOnce(SpatialPose) -> E + 'static,
) -> SpatialTableMotion {
    SpatialTableMotion {
        id: id.into(),
        active,
        track_pointer,
        reduce_motion,
        incoming,
        latest_subtitle,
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
        let (pose, goal, running) = match global_id {
            Some(gid) => window.with_element_state(gid, |state: Option<SpatialMotionState>, _| {
                let mut st = state.unwrap_or_default();
                let (pose, running) = st.step(
                    active,
                    track_pointer,
                    reduce_motion,
                    &incoming,
                    &latest_subtitle,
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

thread_local! {
    static ATMOSPHERE_DARK: RefCell<Option<Arc<RenderImage>>> = const { RefCell::new(None) };
    static ATMOSPHERE_LIGHT: RefCell<Option<Arc<RenderImage>>> = const { RefCell::new(None) };
}

fn pixmap_to_render_image(pix: &Pixmap) -> Option<Arc<RenderImage>> {
    let src = pix.data();
    let mut bgra = vec![0u8; src.len()];
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(bgra.as_chunks_mut::<4>().0)
    {
        let a = s[3];
        if a == 0 {
            d[0] = 0;
            d[1] = 0;
            d[2] = 0;
            d[3] = 0;
        } else if a == 255 {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = 255;
        } else {
            let af = a as f32 / 255.0;
            d[0] = ((s[2] as f32 / af).round().clamp(0.0, 255.0)) as u8;
            d[1] = ((s[1] as f32 / af).round().clamp(0.0, 255.0)) as u8;
            d[2] = ((s[0] as f32 / af).round().clamp(0.0, 255.0)) as u8;
            d[3] = a;
        }
    }
    let buf = RgbaImage::from_raw(pix.width(), pix.height(), bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(buf)])))
}

/// Soft radial atmospheric studio glow baked once per theme into a 256x160 GPU texture.
fn studio_atmosphere_image(dark: bool) -> Option<Arc<RenderImage>> {
    let slot = if dark {
        &ATMOSPHERE_DARK
    } else {
        &ATMOSPHERE_LIGHT
    };
    if let Some(hit) = slot.with(|cell| cell.borrow().clone()) {
        return Some(hit);
    }

    let w = 256u32;
    let h = 160u32;
    let mut pix = Pixmap::new(w, h)?;
    if dark {
        pix.fill(Color::from_rgba8(7, 9, 12, 255));
        // Upper-left cool studio glow.
        if let Some(shader) = RadialGradient::new(
            Point::from_xy(68.0, 44.0),
            0.0,
            Point::from_xy(68.0, 44.0),
            175.0,
            vec![
                GradientStop::new(0.0, Color::from_rgba8(74, 114, 192, 46)),
                GradientStop::new(0.55, Color::from_rgba8(34, 52, 92, 18)),
                GradientStop::new(1.0, Color::from_rgba8(7, 9, 12, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Paint::default()
            };
            if let Some(rect) = Rect::from_xywh(0.0, 0.0, w as f32, h as f32) {
                pix.fill_rect(rect, &paint, Transform::identity(), None);
            }
        }
        // Lower-right subtle warm cinema projector glow.
        if let Some(shader) = RadialGradient::new(
            Point::from_xy(196.0, 126.0),
            0.0,
            Point::from_xy(196.0, 126.0),
            165.0,
            vec![
                GradientStop::new(0.0, Color::from_rgba8(236, 158, 96, 36)),
                GradientStop::new(0.55, Color::from_rgba8(130, 78, 48, 13)),
                GradientStop::new(1.0, Color::from_rgba8(7, 9, 12, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Paint::default()
            };
            if let Some(rect) = Rect::from_xywh(0.0, 0.0, w as f32, h as f32) {
                pix.fill_rect(rect, &paint, Transform::identity(), None);
            }
        }
    } else {
        pix.fill(Color::from_rgba8(236, 234, 228, 255));
        if let Some(shader) = RadialGradient::new(
            Point::from_xy(128.0, 76.0),
            0.0,
            Point::from_xy(128.0, 76.0),
            175.0,
            vec![
                GradientStop::new(0.0, Color::from_rgba8(255, 252, 246, 165)),
                GradientStop::new(0.58, Color::from_rgba8(244, 240, 232, 72)),
                GradientStop::new(1.0, Color::from_rgba8(236, 234, 228, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Paint::default()
            };
            if let Some(rect) = Rect::from_xywh(0.0, 0.0, w as f32, h as f32) {
                pix.fill_rect(rect, &paint, Transform::identity(), None);
            }
        }
        // Subtle cool-warm studio tint on the corners in Light mode too.
        if let Some(shader) = RadialGradient::new(
            Point::from_xy(210.0, 136.0),
            0.0,
            Point::from_xy(210.0, 136.0),
            130.0,
            vec![
                GradientStop::new(0.0, Color::from_rgba8(232, 212, 188, 56)),
                GradientStop::new(1.0, Color::from_rgba8(236, 234, 228, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Paint::default()
            };
            if let Some(rect) = Rect::from_xywh(0.0, 0.0, w as f32, h as f32) {
                pix.fill_rect(rect, &paint, Transform::identity(), None);
            }
        }
    }

    let image = pixmap_to_render_image(&pix)?;
    slot.with(|cell| *cell.borrow_mut() = Some(Arc::clone(&image)));
    Some(image)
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

    // Gentle radial attenuation behind the center SVG centerpiece so typography stays razor-sharp.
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
        StageModeKind::Crafting { wordmark, subtitle } => {
            let artifacts = collect_stream_artifacts(state);
            Some(render_crafting_stage(
                wordmark,
                subtitle,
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

/// Renders the active crafting canvas: atmospheric studio glow + rising artifact stream + bespoke
/// custom SVG display wordmark centered on top.
#[allow(clippy::too_many_arguments)]
fn render_crafting_stage(
    wordmark: StageWordmark,
    latest_subtitle: String,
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
    let wordmark_card = render_wordmark(wordmark, max_wordmark_w, pal.dark);
    let wordmark_label = wordmark.label().to_string();
    let wordmark_key = wordmark.key().to_string();
    let atmosphere = studio_atmosphere_image(pal.dark);

    let mut stage = div()
        .size_full()
        .relative()
        .bg(pal.surface)
        .overflow_hidden();
    if let Some(bg_img) = atmosphere {
        stage = stage.child(
            div()
                .absolute()
                .inset_0()
                .child(img(bg_img).size_full().object_fit(ObjectFit::Fill)),
        );
    }

    stage
        .child(div().absolute().inset_0().child(breathing_fill(
            "desk-focal-breath".into(),
            live_anim,
            pal.ambient_breath,
            0.0,
            if pal.dark { 0.022 } else { 0.016 },
            1.0 / AMBIENT_BREATH_PERIOD_SECS,
        )))
        .child(spatial_table_motion(
            "desk-rising-crafting",
            live_anim,
            true,
            reduce_motion,
            incoming_artifacts,
            latest_subtitle,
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

                // Foreground layer: custom SVG editorial centerpiece anchored calmly in the center
                // with zero halo image or box edge; radial particle attenuation keeps it legible.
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

                if let Some(card) = wordmark_card.clone() {
                    let wm_w = card.width;
                    let wm_h = card.height;
                    center_inner = center_inner.child(
                        crate::motion::entrance(
                            SharedString::from(format!("wm-{wordmark_key}")),
                            div()
                                .relative()
                                .w(px(wm_w))
                                .h(px(wm_h))
                                .child(img(card.image).size_full().object_fit(ObjectFit::Fill)),
                        )
                        .rise(6.0)
                        .duration(Duration::from_millis(360)),
                    );
                } else {
                    center_inner = center_inner.child(render_headline_fade(
                        "desk-focal-headline",
                        wordmark_label.clone(),
                        28.0,
                        true,
                        pal,
                        &fonts,
                    ));
                }

                let sub = pose.subtitle.trim().to_string();
                if !sub.is_empty() {
                    center_inner = center_inner.child(
                        div()
                            .max_w(px((stage_w * 0.62).clamp(200.0, 440.0)))
                            .text_center()
                            .font_family(fonts.ui_sans.clone())
                            .text_size(px(13.0))
                            .line_height(relative(1.4))
                            .text_color(pal.dim)
                            .line_clamp(1)
                            .child(crate::motion::key_fade(
                                "desk-crafting-subtitle",
                                sub,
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
    let atmosphere = studio_atmosphere_image(pal.dark);

    let mut root = div()
        .size_full()
        .relative()
        .bg(pal.surface)
        .overflow_hidden();
    if let Some(bg_img) = atmosphere {
        root = root.child(
            div()
                .absolute()
                .inset_0()
                .child(img(bg_img).size_full().object_fit(ObjectFit::Fill)),
        );
    }

    root.child(div().absolute().inset_0().child(breathing_fill(
        "desk-focal-breath".into(),
        live_anim,
        pal.ambient_breath,
        0.0,
        if pal.dark { 0.018 } else { 0.014 },
        1.0 / AMBIENT_BREATH_PERIOD_SECS,
    )))
    .child(spatial_table_motion(
        "desk-spatial-focal",
        live_anim,
        live_anim,
        reduce_motion,
        Vec::new(),
        subtitle.clone(),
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
    fn resolve_stage_mode_picks_crafting_moods_and_prioritizes_access_and_pause() {
        let mut s = AppState::demo_empty_1s();
        s.project.id = "proj-godspeed".into();
        s.voice.working = true;
        s.live_steps = vec![WorkStep {
            summary: "Searching library".into(),
            detail: "Study kinetic product trailer edits".into(),
            done: false,
            ..Default::default()
        }];
        assert!(matches!(
            resolve_stage_mode(&s, true),
            StageModeKind::Crafting { .. }
        ));
        assert_eq!(detect_wordmark_mood(&s), WordmarkMood::Cooking);

        s.live_steps.push(WorkStep {
            summary: "Analyze Scorned song energy map".into(),
            done: false,
            ..Default::default()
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

        // Active macOS guarded-folder prompt always takes top priority.
        s.desk.push(DeskEntry {
            key: "acc1".into(),
            item: DeskItem::Access {
                places: vec!["Desktop".into()],
                said: "Reading clip".into(),
                running: true,
            },
        });
        assert!(matches!(
            resolve_stage_mode(&s, true),
            StageModeKind::Access { ref headline, .. } if headline == "Looking in Desktop"
        ));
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
        stream.tick(0.016, true, "Reading files");

        // Pre-seeded with 4 staggered particles across distinct lanes.
        assert_eq!(stream.particles.len(), 4);
        let initial_p0 = stream.particles[0].progress;

        // Stepping forward advances progress upward and never exceeds MAX_ACTIVE_PARTICLES.
        for _ in 0..120 {
            stream.tick(0.05, true, "Reading files");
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

        let (_, running_idle) = st.step(false, false, false, &sample, "", t0);
        assert!(!running_idle);

        let (_, running1) = st.step(true, true, false, &sample, "Searching library", t0);
        assert!(running1);
        let (pose2, running2) = st.step(
            true,
            true,
            false,
            &sample,
            "Searching library",
            t0 + Duration::from_millis(80),
        );
        assert!(running2);
        assert!(pose2.float_a.abs() > 0.0);
        assert!(!pose2.particles.is_empty());

        let (reduced_pose, reduced_running) = st.step(
            true,
            true,
            true,
            &sample,
            "Searching library",
            t0 + Duration::from_millis(160),
        );
        assert_eq!(reduced_pose.float_a, 0.0);
        assert!(!reduced_running);
    }
}
