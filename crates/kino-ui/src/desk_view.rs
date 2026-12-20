//! Single-focus editorial crafting stage shown before the video has visual layers.
//!
//! Displays strictly one real visual or audio subject at a time in the center of the stage with
//! smooth cross-fades:
//! - Reference strips (`1xN`) and 2D contact sheets (`4x3`, `3x2`, etc.) play as a smooth looping
//!   flipbook (~2.5 fps with a 140ms film dissolve), automatically skipping all-black fade frames
//!   and flat blank trailing cells.
//! - Measured soundtrack waveforms (`!peaks.is_empty()`) render centered with a calm traveling
//!   beat-energy luminance sweep.
//! - Brand assets (like transparent macOS app icons) and crisp full-resolution stills sit
//!   borderless and centered at their natural aspect ratio with soft grounded shadows.
//! - Text/code files (`moves.md`, `metrics.tsv`) and web searches stay in the right-hand activity
//!   feed rather than cluttering or colliding on the video stage.
//!
//! Zero React card boxes, zero tilted ghost copies, zero stretched bottom strips, zero clipped
//! side text, and zero idle CPU when settled, paused, or under Reduce Motion.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, DispatchPhase, Div, Element, ElementId, FontWeight, GlobalElementId,
    Hsla, InspectorElementId, IntoElement, LayoutId, MouseMoveEvent, ObjectFit, Pixels,
    SharedString, Window, div, img, point, prelude::*, px, relative, size,
};

use crate::desk::DeskItem;
use crate::desk_cards::{FlipbookDeck, RotatedCard, flipbook_deck, picture_eligible_for_stage};
use crate::motion::motion_reduced;
use crate::state::AppState;
use crate::theme::{BundledFonts, KinoTheme, ThemeMode, hex};

/// Seconds each flipbook frame holds before advancing (~2.5 fps).
const FLIPBOOK_FRAME_SECS: f32 = 0.40;
/// Duration of the soft dissolve into the next flipbook frame (140ms).
const FLIPBOOK_FADE_SECS: f32 = 0.14;
/// Calm full cycle for the measured waveform beat-energy glide (>= 5s per Rule R7).
const WAVE_GLIDE_PERIOD_SECS: f32 = 5.8;
/// Calm full cycle for primary floating buoyancy (>= 5s per Rule R7).
const FLOAT_A_PERIOD_SECS: f32 = 8.4;
/// Calm full cycle for secondary counter-phase buoyancy (>= 5s per Rule R7).
const FLOAT_B_PERIOD_SECS: f32 = 10.2;
/// Calm full cycle for serene ambient surface breath on the quiet focal stage (>= 5s).
const AMBIENT_BREATH_PERIOD_SECS: f32 = 7.6;
/// Exponential damping rate for pointer parallax (silky ~130ms settle, zero overshoot).
const PARALLAX_DAMP_RATE: f32 = 7.5;
/// Exponential ease rate when starting or pausing ambient motion (~300ms silky transition).
const DRIFT_EASE_RATE: f32 = 3.2;

#[derive(Clone, Copy)]
struct TablePalette {
    dark: bool,
    surface: Hsla,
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
                ink: hex(0xf3f4f6),
                dim: hex(0x94a0b4),
                amber: theme.needs_orange,
                wave_accent: hex(0xff7a4d),
                ambient_breath: hex(0xffffff),
            }
        } else {
            Self {
                dark: false,
                surface: hex(0xeceae4),
                ink: hex(0x12161f),
                dim: hex(0x525b68),
                amber: theme.needs_orange,
                wave_accent: hex(0xd9582e),
                ambient_breath: hex(0x12161f),
            }
        }
    }
}

/// The single subject currently displayed on the crafting stage.
#[derive(Clone, Debug, PartialEq)]
enum StageFocus {
    /// Active macOS guarded-folder permission prompt (always prominent so the user sees it).
    Access { headline: String, subtitle: String },
    /// One real media item (reference strip flipbook, contact-sheet flipbook, icon, or still).
    Media {
        key: String,
        path: String,
        caption: String,
    },
    /// Real measured soundtrack waveform (`!peaks.is_empty()`).
    Sound {
        key: String,
        name: String,
        peaks: Vec<f32>,
    },
    /// Live working beat before visual or audio media lands (updates smoothly with every step).
    Activity { headline: String, subtitle: String },
    /// Quiet centered status when paused, awaiting plan approval, or idle.
    Quiet { headline: String },
}

/// Returns true for internal kino reference/doc filenames that should not be named as user media.
fn is_internal_doc_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "moves.md" | "skill.md" | "fields.md" | "metrics.tsv" | "agents.md" | "claude.md"
    )
}

/// Builds a concise, human-readable `(headline, subtitle)` pair from the agent's live work so the
/// stage updates smoothly during the initial research phase before strips or waveforms land.
fn live_activity_copy(state: &AppState) -> (String, String) {
    let found_summary = (!state.studying.found.is_empty()).then(|| {
        let names: Vec<&str> = state
            .studying
            .found
            .iter()
            .map(|f| f.title.trim())
            .filter(|t| !t.is_empty())
            .take(3)
            .collect();
        if names.is_empty() {
            String::new()
        } else {
            format!("Studying: {}", names.join(", "))
        }
    });
    let found_summary = found_summary.filter(|s| !s.is_empty());

    let recent_files: Vec<&str> = state
        .desk
        .iter()
        .rev()
        .filter_map(|e| match &e.item {
            DeskItem::FileText { name, .. }
                if !name.trim().is_empty() && !is_internal_doc_name(name) =>
            {
                Some(name.trim())
            }
            _ => None,
        })
        .take(3)
        .collect();
    let files_summary = (!recent_files.is_empty()).then(|| {
        let mut unique = Vec::new();
        for f in recent_files {
            if !unique.contains(&f) {
                unique.push(f);
            }
        }
        format!("Reading {}", unique.join(", "))
    });

    // 1. Prefer an actively running live step, else the newest completed live step.
    let active_step = state
        .live_steps
        .iter()
        .rev()
        .find(|s| !s.done)
        .or_else(|| state.live_steps.last());
    if let Some(step) = active_step {
        let summary = step.summary.trim();
        let detail = step.detail.trim();
        if !detail.is_empty() {
            let sub = found_summary
                .or_else(|| {
                    (!summary.is_empty() && !summary.eq_ignore_ascii_case(detail))
                        .then(|| summary.to_string())
                })
                .or(files_summary)
                .unwrap_or_default();
            return (detail.to_string(), sub);
        }
        if !summary.is_empty() {
            let sub = found_summary
                .or(files_summary)
                .or_else(|| {
                    let phase = state.voice.work_phase.trim();
                    (!phase.is_empty() && !phase.eq_ignore_ascii_case(summary))
                        .then(|| phase.to_string())
                })
                .unwrap_or_default();
            return (summary.to_string(), sub);
        }
    }

    // 2. Fallback to the newest desk command/search wording.
    if let Some((said, target)) = state.desk.iter().rev().find_map(|e| match &e.item {
        DeskItem::Words { said, target } if !said.trim().is_empty() => {
            Some((said.trim(), target.trim()))
        }
        _ => None,
    }) {
        let sub = found_summary
            .or(files_summary)
            .or_else(|| {
                (!target.is_empty() && !target.eq_ignore_ascii_case(said))
                    .then(|| target.to_string())
            })
            .unwrap_or_default();
        return (said.to_string(), sub);
    }

    // 3. Fallback to non-generic voice headline or clean default.
    let voice_hl = state.voice.headline.trim().trim_end_matches("...").trim();
    if !voice_hl.is_empty()
        && !voice_hl.eq_ignore_ascii_case("Thinking")
        && !voice_hl.eq_ignore_ascii_case("Ready when you are.")
    {
        return (
            voice_hl.to_string(),
            found_summary.or(files_summary).unwrap_or_default(),
        );
    }
    let sub = found_summary.or(files_summary).unwrap_or_default();
    ("Preparing your video".to_string(), sub)
}

/// Selects strictly one real subject for the single-focus stage from `AppState`.
///
/// Code/markdown walls never collide on the video stage; before visual strips, icons, or measured
/// waveforms arrive, the stage shows a single calm, live cross-fading beat of what the agent is
/// doing right now.
fn collect_stage_focus(state: &AppState, working: bool) -> StageFocus {
    // Priority 0: Active macOS guarded-folder prompt.
    for entry in state.desk.iter().rev() {
        if let DeskItem::Access {
            places,
            said,
            running,
        } = &entry.item
            && *running
        {
            return StageFocus::Access {
                headline: format!("Looking in {}", crate::drawer::join_places(places)),
                subtitle: said.clone(),
            };
        }
    }

    // Priority 1: Newest real visual or audio media item from the desk (reverse chronological).
    for entry in state.desk.iter().rev() {
        match &entry.item {
            DeskItem::Reference { title, strip }
                if !strip.trim().is_empty() && Path::new(strip.trim()).is_file() =>
            {
                return StageFocus::Media {
                    key: format!("ref-{}", entry.key),
                    path: strip.trim().to_string(),
                    caption: title.trim().to_string(),
                };
            }
            DeskItem::Picture { name, path }
                if !path.trim().is_empty() && picture_eligible_for_stage(path.trim()) =>
            {
                return StageFocus::Media {
                    key: format!("pic-{}", entry.key),
                    path: path.trim().to_string(),
                    caption: name.trim().to_string(),
                };
            }
            DeskItem::Sound { name, peaks, .. } if !peaks.is_empty() => {
                return StageFocus::Sound {
                    key: format!("snd-{}", entry.key),
                    name: name.clone(),
                    peaks: peaks.clone(),
                };
            }
            _ => {}
        }
    }

    // Fallback to the newest saved reference with a strip file on disk.
    for saved in state.studying.saved.iter().rev() {
        if let Some(strip) = saved
            .strip_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty() && Path::new(p).is_file())
        {
            let id = if saved.id.trim().is_empty() {
                saved.title.as_str()
            } else {
                saved.id.as_str()
            };
            return StageFocus::Media {
                key: format!("saved-ref-{id}"),
                path: strip.to_string(),
                caption: saved.title.trim().to_string(),
            };
        }
    }

    // Priority 2: Explicit pauses or approval gates always show clear status.
    if state
        .plan_progress
        .as_ref()
        .is_some_and(|p| p.total > 0 && p.awaiting_approval)
    {
        return StageFocus::Quiet {
            headline: "Review the plan to start building".to_string(),
        };
    }
    if state.held {
        return StageFocus::Quiet {
            headline: "Agent paused".to_string(),
        };
    }

    // Priority 3: While actively working before media/sound lands, show the live working beat.
    if working {
        let (headline, subtitle) = live_activity_copy(state);
        return StageFocus::Activity { headline, subtitle };
    }

    StageFocus::Quiet {
        headline: "Send a note to start".to_string(),
    }
}

/// Smooth pose sampled per frame for calm buoyancy, subtle pointer parallax, and flipbook timing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SpatialPose {
    /// Normalized pointer offset on X in `[-1.0, 1.0]`.
    px: f32,
    /// Normalized pointer offset on Y in `[-1.0, 1.0]`.
    py: f32,
    /// Primary gentle organic buoyancy in `[-1.0, 1.0]`.
    float_a: f32,
    /// Secondary counter-phase organic buoyancy in `[-1.0, 1.0]`.
    float_b: f32,
    /// Smoothly eased motion amplitude in `[0.0, 1.0]` (`0.0` at rest / Reduce Motion).
    drift_amp: f32,
    /// Elapsed active working seconds (drives flipbook frame cycling).
    active_secs: f32,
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
        }
    }
}

impl SpatialMotionState {
    /// Steps the critically damped parallax and flipbook clock by one frame.
    /// Returns `(pose, needs_next_frame)`. Guarantees zero idle animation frames once settled
    /// and immediate static rest pose under Reduce Motion.
    fn step(
        &mut self,
        active: bool,
        track_pointer: bool,
        reduce_motion: bool,
        now: Instant,
    ) -> (SpatialPose, bool) {
        if reduce_motion {
            self.cur_x = 0.0;
            self.cur_y = 0.0;
            self.drift_amp = 0.0;
            self.last_tick = None;
            return (SpatialPose::default(), false);
        }

        let dt = self
            .last_tick
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32().min(0.05))
            .unwrap_or(0.0);

        let goal = *self.goal.borrow();
        let (tx, ty) = if track_pointer && goal.inside {
            (goal.target_x, goal.target_y)
        } else {
            (0.0, 0.0)
        };
        let target_amp = if active { 1.0 } else { 0.0 };

        if dt > 0.0 {
            let p_alpha = 1.0 - (-dt * PARALLAX_DAMP_RATE).exp();
            self.cur_x += (tx - self.cur_x) * p_alpha;
            self.cur_y += (ty - self.cur_y) * p_alpha;

            let d_alpha = 1.0 - (-dt * DRIFT_EASE_RATE).exp();
            self.drift_amp += (target_amp - self.drift_amp) * d_alpha;

            if self.drift_amp > 0.002 {
                self.active_secs += dt;
            }
        }

        let pointer_moving = (tx - self.cur_x).abs() > 0.002 || (ty - self.cur_y).abs() > 0.002;
        let drift_moving = active || self.drift_amp > 0.002;

        if pointer_moving || drift_moving {
            self.last_tick = Some(now);
        } else {
            self.cur_x = tx;
            self.cur_y = ty;
            self.drift_amp = target_amp;
            self.last_tick = None;
        }

        let tau = std::f32::consts::TAU;
        let pose = SpatialPose {
            px: self.cur_x,
            py: self.cur_y,
            float_a: (self.active_secs * tau / FLOAT_A_PERIOD_SECS).sin() * self.drift_amp,
            float_b: (self.active_secs * tau / FLOAT_B_PERIOD_SECS).cos() * self.drift_amp,
            drift_amp: self.drift_amp,
            active_secs: self.active_secs,
        };
        (pose, pointer_moving || drift_moving)
    }
}

/// Self-contained GPUI element driving subtle buoyancy, pointer parallax, and flipbook timing.
/// Requests animation frames strictly while moving or active, and zero on idle.
struct SpatialTableMotion {
    id: ElementId,
    active: bool,
    track_pointer: bool,
    reduce_motion: bool,
    build: Option<Box<dyn FnOnce(SpatialPose) -> AnyElement>>,
}

fn spatial_table_motion<E: IntoElement>(
    id: impl Into<ElementId>,
    active: bool,
    track_pointer: bool,
    reduce_motion: bool,
    build: impl FnOnce(SpatialPose) -> E + 'static,
) -> SpatialTableMotion {
    SpatialTableMotion {
        id: id.into(),
        active,
        track_pointer,
        reduce_motion,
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
        let (pose, goal, running) = match global_id {
            Some(gid) => window.with_element_state(gid, |state: Option<SpatialMotionState>, _| {
                let mut st = state.unwrap_or_default();
                let (pose, running) = st.step(active, track_pointer, reduce_motion, Instant::now());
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

/// Computes `(current_index, next_index, next_opacity)` for smooth flipbook cross-fade playback.
fn sample_flipbook_frame(
    frame_count: usize,
    best_index: usize,
    active_secs: f32,
    live_anim: bool,
) -> (usize, Option<(usize, f32)>) {
    if frame_count <= 1 || !live_anim {
        return (best_index.min(frame_count.saturating_sub(1)), None);
    }
    let cycle = active_secs.max(0.0) / FLIPBOOK_FRAME_SECS;
    let curr = (cycle.floor() as usize) % frame_count;
    let next = (curr + 1) % frame_count;
    let frac = cycle.fract();
    let fade_start = 1.0 - (FLIPBOOK_FADE_SECS / FLIPBOOK_FRAME_SECS);
    if frac > fade_start {
        let raw = ((frac - fade_start) / (1.0 - fade_start)).clamp(0.0, 1.0);
        // Smoothstep dissolve curve (`3t^2 - 2t^3`).
        let blend = raw * raw * (3.0 - 2.0 * raw);
        (curr, Some((next, blend)))
    } else {
        (curr, None)
    }
}

fn place_centered_card(card: RotatedCard, x: f32, y: f32, opacity: f32) -> Div {
    div()
        .absolute()
        .left(px(x - card.pad_x))
        .top(px(y - card.pad_y))
        .w(px(card.width))
        .h(px(card.height))
        .opacity(opacity)
        .child(img(card.image).size_full().object_fit(ObjectFit::Fill))
}

/// Renders the Single-Focus Editorial Crafting Stage across `(stage_w x stage_h)` while the video
/// has no visual layer yet. Returns `None` once the video has a visual layer.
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
    let focus = collect_stage_focus(state, working);

    match focus {
        StageFocus::Media { key, path, caption } => {
            let max_w = (stage_w * 0.80).clamp(160.0, 760.0);
            let max_h = (stage_h * 0.72).clamp(120.0, 420.0);
            if let Some(deck) = flipbook_deck(&path, max_w, max_h, 10.0, pal.dark, 1.0) {
                return Some(render_media_focus(
                    key,
                    deck,
                    caption,
                    pal,
                    fonts,
                    stage_w,
                    stage_h,
                    live_anim,
                    reduce_motion,
                ));
            }
            let (headline, subtitle) = if working {
                live_activity_copy(state)
            } else {
                ("Send a note to start".to_string(), String::new())
            };
            Some(render_focal_canvas(
                headline,
                subtitle,
                false,
                working,
                pal,
                fonts,
                stage_w,
                stage_h,
                live_anim,
                reduce_motion,
            ))
        }
        StageFocus::Sound { key, name, peaks } => Some(render_sound_focus(
            key,
            name,
            peaks,
            pal,
            fonts,
            stage_w,
            stage_h,
            live_anim,
            reduce_motion,
        )),
        StageFocus::Access { headline, subtitle } => Some(render_focal_canvas(
            headline,
            subtitle,
            true,
            false,
            pal,
            fonts,
            stage_w,
            stage_h,
            live_anim,
            reduce_motion,
        )),
        StageFocus::Activity { headline, subtitle } => Some(render_focal_canvas(
            headline,
            subtitle,
            false,
            true,
            pal,
            fonts,
            stage_w,
            stage_h,
            live_anim,
            reduce_motion,
        )),
        StageFocus::Quiet { headline } => Some(render_focal_canvas(
            headline,
            String::new(),
            false,
            false,
            pal,
            fonts,
            stage_w,
            stage_h,
            live_anim,
            reduce_motion,
        )),
    }
}

/// Renders one centered borderless visual (looping flipbook, transparent icon, or clean still).
#[allow(clippy::too_many_arguments)]
fn render_media_focus(
    subject_key: String,
    deck: FlipbookDeck,
    caption: String,
    pal: TablePalette,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    live_anim: bool,
    reduce_motion: bool,
) -> Div {
    let caption_room = if caption.is_empty() { 0.0 } else { 28.0 };
    let base_x = ((stage_w - deck.frame_w) * 0.5).max(16.0);
    let base_y = ((stage_h - deck.frame_h - caption_room) * 0.5).max(16.0);
    let caption_y = base_y + deck.frame_h + 14.0;
    let fonts = fonts.clone();

    div()
        .size_full()
        .bg(pal.surface)
        .overflow_hidden()
        .child(spatial_table_motion(
            "desk-single-media",
            live_anim,
            true,
            reduce_motion,
            move |pose| {
                let dx = pose.px * 5.0 + pose.float_a * 2.2;
                let dy = pose.py * 3.2 + pose.float_b * 2.4;
                let x = base_x + dx;
                let y = base_y + dy;

                let (curr_idx, dissolve) = sample_flipbook_frame(
                    deck.frames.len(),
                    deck.best_index,
                    pose.active_secs,
                    live_anim,
                );

                // Keep base frame at full opacity while dissolving the next frame smoothly on top
                // so there is zero dark transparency dip between flipbook frames.
                let mut stack = div().size_full().relative().child(place_centered_card(
                    deck.frames[curr_idx].clone(),
                    x,
                    y,
                    1.0,
                ));

                if let Some((next_idx, blend)) = dissolve
                    && blend > 0.005
                {
                    stack = stack.child(place_centered_card(
                        deck.frames[next_idx].clone(),
                        x,
                        y,
                        blend,
                    ));
                }

                if !caption.is_empty() {
                    stack = stack.child(
                        div()
                            .absolute()
                            .left(px(24.0))
                            .right(px(24.0))
                            .top(px(caption_y + dy * 0.4))
                            .text_center()
                            .font_family(fonts.ui_sans.clone())
                            .text_size(px(13.0))
                            .text_color(pal.dim)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(caption.clone()),
                    );
                }

                div().size_full().relative().overflow_hidden().child(
                    crate::motion::entrance(SharedString::from(subject_key), stack)
                        .rise(8.0)
                        .duration(Duration::from_millis(320)),
                )
            },
        ))
}

/// Renders a single centered live animated soundtrack waveform.
#[allow(clippy::too_many_arguments)]
fn render_sound_focus(
    subject_key: String,
    name: String,
    peaks: Vec<f32>,
    pal: TablePalette,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    live_anim: bool,
    reduce_motion: bool,
) -> Div {
    let band_w = (stage_w * 0.78).clamp(220.0, 680.0);
    let wave_h = (stage_h * 0.24).clamp(64.0, 128.0);
    let fonts = fonts.clone();

    div()
        .size_full()
        .bg(pal.surface)
        .overflow_hidden()
        .child(spatial_table_motion(
            "desk-single-sound",
            live_anim,
            live_anim,
            reduce_motion,
            move |pose| {
                let band = div()
                    .w(px(band_w))
                    .relative()
                    .left(px(pose.px * 4.0))
                    .top(px(pose.py * 2.5 + pose.float_a * 2.2))
                    .child(render_sound_band(
                        &name, &peaks, pal, &fonts, wave_h, live_anim,
                    ));

                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        crate::motion::entrance(SharedString::from(subject_key), band)
                            .rise(8.0)
                            .duration(Duration::from_millis(300)),
                    )
            },
        ))
}

/// Quiet centered focal stage before visual or audio media arrives (or for macOS access prompts).
#[allow(clippy::too_many_arguments)]
fn render_focal_canvas(
    headline: String,
    subtitle: String,
    is_access: bool,
    show_cadence: bool,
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
            if pal.dark { 0.018 } else { 0.014 },
            1.0 / AMBIENT_BREATH_PERIOD_SECS,
        )))
        .child(spatial_table_motion(
            "desk-spatial-focal",
            live_anim,
            live_anim,
            reduce_motion,
            move |pose| {
                let mut center = div()
                    .w_full()
                    .max_w(px(540.0))
                    .relative()
                    .left(px(pose.px * 4.0))
                    .top(px(pose.py * 2.5 + pose.float_a * 2.2))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0));

                if show_cadence {
                    center = center.child(render_studio_cadence(pal, live_anim));
                }

                center = center.child(render_headline_fade(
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
                            .child(crate::motion::key_fade(
                                "desk-focal-subtitle",
                                subtitle,
                                move |prev, next, t| {
                                    let mut box_el = div().w_full().relative();
                                    if let Some(old) = prev.filter(|_| t < 0.999) {
                                        box_el = box_el.child(
                                            div()
                                                .absolute()
                                                .inset_0()
                                                .opacity(1.0 - t)
                                                .line_clamp(2)
                                                .child(old),
                                        );
                                    }
                                    box_el.child(div().opacity(t).line_clamp(2).child(next))
                                },
                            )),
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

/// Calm 7-bar studio cadence meter painted with solid rounded vertical bars (`loop_canvas`).
/// Gives unmistakable live visual feedback while the agent researches before strips/peaks land,
/// with calm >= 5s wave motion (Rule R7) and zero idle frames when paused or under Reduce Motion.
fn render_studio_cadence(pal: TablePalette, live_anim: bool) -> Div {
    let ink = pal.ink;
    let accent = pal.wave_accent;
    div()
        .w(px(62.0))
        .h(px(26.0))
        .child(crate::motion::loop_canvas(
            "desk-studio-cadence",
            live_anim,
            move |bounds, age, still, window| {
                const N: usize = 7;
                const WEIGHTS: [f32; N] = [0.42, 0.72, 0.96, 1.0, 0.92, 0.68, 0.44];
                let w = f32::from(bounds.size.width);
                let h = f32::from(bounds.size.height);
                let step = w / N as f32;
                let bar_w = 3.0_f32;
                let mid = h * 0.5;
                let phase = if !still && live_anim {
                    age.unwrap_or(0.0) * std::f32::consts::TAU / WAVE_GLIDE_PERIOD_SECS
                } else {
                    0.9
                };

                for (i, base) in WEIGHTS.iter().enumerate() {
                    let wave = 0.5 + 0.5 * (phase + i as f32 * 0.68).sin();
                    let amp = (0.28 + 0.72 * base * (0.45 + 0.55 * wave)).clamp(0.22, 1.0);
                    let bar_h = (h * amp).max(4.0);
                    let x = f32::from(bounds.origin.x) + i as f32 * step + (step - bar_w) * 0.5;
                    let y = f32::from(bounds.origin.y) + mid - bar_h * 0.5;
                    let color = if i == 3 && live_anim && !still {
                        accent.opacity(0.65 + 0.25 * wave)
                    } else {
                        ink.opacity(0.32 + 0.42 * wave)
                    };
                    window.paint_quad(
                        gpui::fill(
                            Bounds {
                                origin: point(px(x), px(y)),
                                size: size(px(bar_w), px(bar_h)),
                            },
                            color,
                        )
                        .corner_radii(px(bar_w * 0.5)),
                    );
                }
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

/// Real measured audio waveform band rendered with solid rounded vertical quads only.
/// Sweeps a warm studio beat-energy luminance wave across the real measured peaks while working.
fn render_sound_band(
    name: &str,
    peaks: &[f32],
    pal: TablePalette,
    fonts: &BundledFonts,
    height: f32,
    live_anim: bool,
) -> Div {
    let bars = crate::desk::wave_bars(peaks, 72);
    let ink = pal.ink;
    let accent = pal.wave_accent;

    div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(14.0))
        .child(
            div()
                .w_full()
                .h(px(height))
                .child(crate::motion::loop_canvas(
                    "desk-sound-wave",
                    live_anim,
                    move |bounds, age, still, window| {
                        if bars.is_empty() {
                            return;
                        }
                        let w = f32::from(bounds.size.width);
                        let h = f32::from(bounds.size.height);
                        let count = bars.len() as f32;
                        let step = w / count;
                        let bar_w = (step * 0.50).clamp(2.0, 4.5);
                        let mid = h * 0.5;
                        // Smooth traveling beat-energy wave (>= 5s period per Rule R7).
                        let focus = if !still && live_anim {
                            age.map(|secs| {
                                0.5 + 0.5
                                    * (secs * std::f32::consts::TAU / WAVE_GLIDE_PERIOD_SECS).sin()
                            })
                        } else {
                            None
                        };

                        for (i, amp) in bars.iter().enumerate() {
                            let norm = amp.clamp(0.08, 1.0);
                            let energy_bump = focus.map_or(0.0, |center| {
                                let pos = i as f32 / count.max(1.0);
                                let dist = (pos - center) * 5.2;
                                (-dist * dist).exp()
                            });
                            let elastic = 1.0 + 0.24 * energy_bump;
                            let bar_h = (norm * h * 0.84 * elastic).clamp(3.0, h);
                            let base_alpha = 0.22 + 0.48 * norm;
                            let color = if energy_bump > 0.35 {
                                accent.opacity((0.55 + 0.42 * energy_bump).min(0.96))
                            } else {
                                ink.opacity((base_alpha + 0.28 * energy_bump).min(0.95))
                            };
                            window.paint_quad(
                                gpui::fill(
                                    Bounds::new(
                                        point(
                                            bounds.origin.x + px(i as f32 * step),
                                            bounds.origin.y + px(mid - bar_h * 0.5),
                                        ),
                                        size(px(bar_w), px(bar_h)),
                                    ),
                                    color,
                                )
                                .corner_radii(px(bar_w * 0.5)),
                            );
                        }
                    },
                )),
        )
        .child(
            div()
                .w_full()
                .text_center()
                .font_family(fonts.ui_sans.clone())
                .text_size(px(13.0))
                .text_color(pal.dim)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(name.to_string()),
        )
}

/// Renders a calm breathing solid-fill overlay using `loop_canvas` (zero gradients, zero idle
/// frames when inactive or under Reduce Motion).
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
    use crate::state::SavedRefView;

    #[test]
    fn stage_focus_shows_live_working_beat_before_media_and_upgrades_to_real_media() {
        let mut s = AppState::demo_empty_1s();
        s.voice.working = true;
        s.desk = vec![
            DeskEntry {
                key: "f1".into(),
                item: DeskItem::FileText {
                    name: "moves.md".into(),
                    lines: vec!["# Moves".into()],
                },
            },
            DeskEntry {
                key: "w1".into(),
                item: DeskItem::Words {
                    said: "Searching the web".into(),
                    target: "best SaaS launch trailers".into(),
                },
            },
        ];
        // While working before visual/audio media arrives, the stage shows the live working beat
        // (never a dead static "Preparing your video" screen) and skips internal docs like moves.md.
        assert_eq!(
            collect_stage_focus(&s, true),
            StageFocus::Activity {
                headline: "Searching the web".into(),
                subtitle: "best SaaS launch trailers".into(),
            }
        );

        // An active live step with detail promotes its detail to headline and summary to subtitle.
        s.live_steps.push(crate::state::WorkStep {
            summary: "Searching library".into(),
            detail: "Find the requested song Scorned by Rawthang".into(),
            done: false,
            ..Default::default()
        });
        assert_eq!(
            collect_stage_focus(&s, true),
            StageFocus::Activity {
                headline: "Find the requested song Scorned by Rawthang".into(),
                subtitle: "Searching library".into(),
            }
        );

        // Once a measured soundtrack arrives with real peaks, the stage focuses on its waveform.
        s.desk.push(DeskEntry {
            key: "snd1".into(),
            item: DeskItem::Sound {
                name: "Scorned.mp3".into(),
                src: "/api/media/s1".into(),
                peaks: vec![0.2, 0.8, 0.5],
            },
        });
        assert!(matches!(
            collect_stage_focus(&s, true),
            StageFocus::Sound { ref name, .. } if name == "Scorned.mp3"
        ));

        // Empty sound peaks are never rendered as fake waveforms.
        s.desk = vec![DeskEntry {
            key: "silent".into(),
            item: DeskItem::Sound {
                name: "empty.wav".into(),
                src: String::new(),
                peaks: Vec::new(),
            },
        }];
        s.live_steps.clear();
        assert_eq!(
            collect_stage_focus(&s, false),
            StageFocus::Quiet {
                headline: "Send a note to start".into()
            }
        );
    }

    #[test]
    fn stage_focus_falls_back_to_newest_saved_reference_strip_and_prioritizes_access_prompt() {
        let tmp = std::env::temp_dir().join("kino-desk-focus-strip.png");
        let strip = image::RgbaImage::from_pixel(480, 90, image::Rgba([140, 180, 220, 255]));
        strip.save(&tmp).expect("write temp strip");

        let mut s = AppState::demo_empty_1s();
        s.studying.saved = vec![SavedRefView {
            id: "r1".into(),
            title: "17-run-ai-ship-2024.mp4".into(),
            take: "High-contrast monochrome typography".into(),
            strip_path: Some(tmp.to_string_lossy().into_owned()),
            studied: true,
        }];
        assert!(matches!(
            collect_stage_focus(&s, true),
            StageFocus::Media { ref path, .. } if path == &tmp.to_string_lossy()
        ));

        // Active macOS guarded-folder prompt always takes priority over media.
        s.desk.push(DeskEntry {
            key: "acc1".into(),
            item: DeskItem::Access {
                places: vec!["Desktop".into()],
                said: "Reading clip".into(),
                running: true,
            },
        });
        assert!(matches!(
            collect_stage_focus(&s, true),
            StageFocus::Access { ref headline, .. } if headline == "Looking in Desktop"
        ));

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn flipbook_sampler_dissolves_smoothly_when_active_and_holds_best_frame_when_idle() {
        // Idle / Reduce Motion always rests statically on best_index with zero dissolve.
        assert_eq!(sample_flipbook_frame(6, 3, 1.25, false), (3, None));

        // Active playback advances at FLIPBOOK_FRAME_SECS (0.40s) with dissolve in the last 0.14s.
        assert_eq!(sample_flipbook_frame(4, 2, 0.10, true), (0, None));
        let (curr, dissolve) = sample_flipbook_frame(4, 2, 0.35, true);
        assert_eq!(curr, 0);
        let (next, blend) = dissolve.expect("dissolve active near frame end");
        assert_eq!(next, 1);
        assert!(blend > 0.1 && blend < 0.99);

        // Loops cleanly from last frame back to 0.
        let (curr_wrap, dissolve_wrap) = sample_flipbook_frame(4, 2, 1.55, true);
        assert_eq!(curr_wrap, 3);
        assert_eq!(dissolve_wrap.expect("wrap dissolve").0, 0);
    }

    #[test]
    fn spatial_motion_animates_with_stationary_mouse_and_halts_on_idle_and_reduce_motion() {
        let mut st = SpatialMotionState::default();
        let t0 = Instant::now();

        *st.goal.borrow_mut() = PointerGoal {
            target_x: 0.7,
            target_y: -0.4,
            inside: true,
        };
        let (pose, running) = st.step(false, false, false, t0);
        assert_eq!(pose, SpatialPose::default());
        assert!(!running);

        *st.goal.borrow_mut() = PointerGoal::default();
        let (_, running1) = st.step(true, true, false, t0);
        assert!(running1);
        let (pose2, running2) = st.step(true, true, false, t0 + Duration::from_millis(80));
        assert!(running2);
        assert!(pose2.float_a.abs() > 0.0);
        assert!(pose2.float_b.abs() > 0.0);
        assert!(pose2.active_secs > 0.0);

        let (reduced_pose, reduced_running) =
            st.step(true, true, true, t0 + Duration::from_millis(160));
        assert_eq!(reduced_pose, SpatialPose::default());
        assert!(!reduced_running);
    }
}
