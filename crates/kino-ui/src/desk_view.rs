//! Renders the Backend-True Spatial Light Table before the video has visual layers.
//!
//! Only displays real backend data from `AppState`: `DeskItem` entries (`FileText`, `Picture`,
//! `Sound` with real measured peaks or soundtrack `measure.energy`, `Reference`, `Words`,
//! `Access`, `Brief`), `state.studying.saved` (`SavedRefView` strips and `take` notes),
//! `state.plan_progress`, and `state.voice`.
//!
//! Visual grammar (zero React-style bordered card wrappers, zero CSS scanner sweeps):
//! - Media (`Picture`, contact sheets, icons, strips) sits borderless on the `#07090c` obsidian /
//!   `#eceae4` warm stone light table at its true natural aspect ratio with soft grounded shadows.
//!   Transparent PNGs (such as app icons) float directly with silhouette shadows and no matte box.
//! - Active step and saved `take` text sit as bare, unboxed editorial typography in clean open
//!   canvas breathing room (never inside dark bordered toast cards).
//! - Open `.md` and code files (`FileText`) sit as raw, unboxed monospace lines directly on the
//!   table surface, animated by gentle per-line typographic reading focus (letter ink luminance
//!   and a subtle 5px horizontal focus ease) with zero glowing scanner bar.
//!
//! Continuous organic motion runs while the agent is actively working (even with a stationary
//! mouse) and eases cleanly to zero frames on idle, pause/hold, or Reduce Motion.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, DispatchPhase, Div, Element, ElementId, FontWeight, GlobalElementId,
    Hsla, InspectorElementId, IntoElement, LayoutId, MouseMoveEvent, ObjectFit, Pixels,
    SharedString, Window, div, img, point, prelude::*, px, relative, size,
};

use crate::desk::DeskItem;
use crate::desk_cards::{
    ImageFraming, RotatedCard, image_natural_size, rotated_image_card, strip_tile_count,
};
use crate::motion::motion_reduced;
use crate::state::AppState;
use crate::theme::{BundledFonts, KinoTheme, ThemeMode, hex};

/// Shortest stage height that shows the full Spatial Light Table composition.
const SPATIAL_MIN_H: f32 = 240.0;
/// Stagger between spatial planes entering the light table.
const PLANE_STAGGER_MS: u64 = 60;
/// Calm full cycle for panoramic strip horizontal shuttle (>= 5s per Rule R7).
const PAN_PERIOD_SECS: f32 = 12.0;
/// Calm full cycle for per-line typographic reading focus (>= 5s per Rule R7).
const READING_FOCUS_PERIOD_SECS: f32 = 7.2;
/// Calm full cycle for the measured waveform beat-energy glide (>= 5s per Rule R7).
const WAVE_GLIDE_PERIOD_SECS: f32 = 5.8;
/// Calm full cycle for primary floating buoyancy (>= 5s per Rule R7).
const FLOAT_A_PERIOD_SECS: f32 = 8.4;
/// Calm full cycle for secondary counter-phase buoyancy (>= 5s per Rule R7).
const FLOAT_B_PERIOD_SECS: f32 = 10.2;
/// Seconds per reference hero frame when cycling through tiles of a contact strip.
const HERO_TILE_STEP_SECS: f32 = 5.0;
/// Calm full cycle for serene ambient surface breath on the empty focal stage (>= 5s).
const AMBIENT_BREATH_PERIOD_SECS: f32 = 7.6;
/// Exponential damping rate for pointer parallax (silky ~130ms settle, zero overshoot).
const PARALLAX_DAMP_RATE: f32 = 7.5;
/// Exponential ease rate when starting or pausing ambient motion (~300ms silky transition).
const DRIFT_EASE_RATE: f32 = 3.2;
/// Maximum horizontal shuttle travel (in px) for the full-bleed panoramic lower filmstrip.
const STRIP_PAN_TRAVEL_PX: f32 = 26.0;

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

/// Real file preview extracted from `DeskItem::FileText`.
#[derive(Clone, Debug)]
struct FilePreview {
    key: String,
    name: String,
    lines: Vec<String>,
}

/// Real opened image extracted from `DeskItem::Picture`.
#[derive(Clone, Debug)]
struct PicturePreview {
    key: String,
    path: String,
}

/// Real measured audio waveform extracted from `DeskItem::Sound` (only when `!peaks.is_empty()`).
#[derive(Clone, Debug)]
struct SoundPreview {
    name: String,
    peaks: Vec<f32>,
}

/// Real saved reference entry merged from `state.studying.saved` and `DeskItem::Reference`.
#[derive(Clone, Debug)]
struct RefPreview {
    id: String,
    take: String,
    strip_path: Option<String>,
}

/// All real backend data currently resting on the Spatial Light Table.
struct TableContent {
    headline: String,
    subtitle: String,
    is_access: bool,
    file: Option<FilePreview>,
    pictures: Vec<PicturePreview>,
    sound: Option<SoundPreview>,
    refs: Vec<RefPreview>,
}

impl TableContent {
    fn has_visual_media(&self) -> bool {
        !self.pictures.is_empty() || self.refs.iter().any(|r| r.strip_path.is_some())
    }

    fn has_table_material(&self) -> bool {
        self.has_visual_media()
            || self.file.is_some()
            || self.sound.is_some()
            || !self.refs.is_empty()
    }
}

/// Collects strictly real backend items from `AppState` for the Spatial Light Table.
fn collect_table(state: &AppState, working: bool, show_file_sheet: bool) -> TableContent {
    let mut file: Option<FilePreview> = None;
    let mut pictures: Vec<PicturePreview> = Vec::new();
    let mut sound: Option<SoundPreview> = None;
    let mut access_headline: Option<(String, String)> = None;
    let mut words_headline: Option<(String, String)> = None;
    let mut brief_text: Option<String> = None;
    let mut desk_refs: Vec<(String, String)> = Vec::new();

    for entry in state.desk.iter().rev() {
        match &entry.item {
            DeskItem::Sound { name, peaks, .. } if sound.is_none() && !peaks.is_empty() => {
                sound = Some(SoundPreview {
                    name: name.clone(),
                    peaks: peaks.clone(),
                });
            }
            DeskItem::Picture { path, .. }
                if pictures.len() < 3 && !pictures.iter().any(|p| p.path == *path) =>
            {
                pictures.push(PicturePreview {
                    key: entry.key.clone(),
                    path: path.clone(),
                });
            }
            DeskItem::FileText { name, lines } if file.is_none() => {
                let preview_lines = compact_preview_lines(lines, 10);
                file = Some(FilePreview {
                    key: entry.key.clone(),
                    name: name.clone(),
                    lines: preview_lines,
                });
            }
            DeskItem::Reference { title, strip } if !strip.trim().is_empty() => {
                desk_refs.push((title.clone(), strip.clone()));
            }
            DeskItem::Access {
                places,
                said,
                running,
            } if access_headline.is_none() && *running => {
                access_headline = Some((
                    format!("Looking in {}", crate::drawer::join_places(places)),
                    said.clone(),
                ));
            }
            DeskItem::Words { said, target } if words_headline.is_none() => {
                let clean_sub = if !target.trim().is_empty()
                    && !target.trim().eq_ignore_ascii_case(said.trim())
                    && !looks_noisy_command(target)
                {
                    target.clone()
                } else {
                    String::new()
                };
                words_headline = Some((said.clone(), clean_sub));
            }
            DeskItem::Brief { text } if brief_text.is_none() && !text.trim().is_empty() => {
                brief_text = Some(text.trim().to_string());
            }
            _ => {}
        }
    }

    let mut refs: Vec<RefPreview> = state
        .studying
        .saved
        .iter()
        .filter(|r| r.strip_path.is_some() || !r.take.trim().is_empty())
        .take(4)
        .map(|r| RefPreview {
            id: if r.id.trim().is_empty() {
                r.title.clone()
            } else {
                r.id.clone()
            },
            take: r.take.trim().to_string(),
            strip_path: r
                .strip_path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_string),
        })
        .collect();

    for (title, strip) in desk_refs {
        let already = refs
            .iter()
            .any(|r| r.strip_path.as_deref() == Some(strip.as_str()));
        if !already && refs.len() < 4 {
            refs.push(RefPreview {
                id: format!("desk-ref-{title}"),
                take: String::new(),
                strip_path: Some(strip),
            });
        }
    }

    let plan_waiting = state
        .plan_progress
        .as_ref()
        .filter(|p| p.total > 0 && p.awaiting_approval);
    let plan_active = state
        .plan_progress
        .as_ref()
        .filter(|p| p.total > 0 && !p.current.trim().is_empty());

    let mut is_access = false;
    let (headline, subtitle) = if let Some((h, s)) = access_headline {
        is_access = true;
        (h, s)
    } else if plan_waiting.is_some() {
        (
            "Review the plan to start building".to_string(),
            String::new(),
        )
    } else if let Some((h, s)) = words_headline {
        (h, s)
    } else if let Some(plan) = plan_active {
        (plan.current.clone(), String::new())
    } else if let Some(ref preview) = file {
        let sub = if show_file_sheet {
            String::new()
        } else {
            preview
                .lines
                .iter()
                .find(|l| !l.trim().is_empty())
                .cloned()
                .unwrap_or_default()
        };
        (format!("Reading {}", preview.name), sub)
    } else if let Some(brief) = brief_text {
        (brief, String::new())
    } else if !state.brief_summary.trim().is_empty() {
        (state.brief_summary.trim().to_string(), String::new())
    } else if !state.voice.headline.trim().is_empty() {
        (state.voice.headline.trim().to_string(), String::new())
    } else if state.held {
        ("Agent paused".to_string(), String::new())
    } else if working {
        ("Preparing your video".to_string(), String::new())
    } else {
        ("Send a note to start".to_string(), String::new())
    };

    TableContent {
        headline,
        subtitle,
        is_access,
        file,
        pictures,
        sound,
        refs,
    }
}

/// Keeps real non-blank lines up to `limit` for crisp unboxed manuscript display.
fn compact_preview_lines(lines: &[String], limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        out.push(line.clone());
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// Filters noisy inline shell commands out of the stage subtitle.
fn looks_noisy_command(s: &str) -> bool {
    let t = s.trim();
    t.starts_with("/usr/")
        || t.starts_with("/opt/")
        || t.starts_with("mkdir ")
        || t.starts_with("ls ")
        || t.starts_with("cd ")
        || t.starts_with("mdfind ")
        || t.starts_with("python")
        || t.starts_with("ffmpeg")
        || t.contains(" && ")
        || t.contains(" | ")
}

/// Smooth pose sampled per frame for multi-plane parallax, continuous stationary-mouse buoyancy,
/// panoramic filmstrip shuttle, per-line typographic reading focus, and strip-tile frame cycling.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SpatialPose {
    /// Normalized pointer offset on X in `[-1.0, 1.0]`.
    px: f32,
    /// Normalized pointer offset on Y in `[-1.0, 1.0]`.
    py: f32,
    /// Calm sinusoidal pan offset in `[-1.0, 1.0]` (`0.0` when idle, held, or Reduce Motion).
    pan_norm: f32,
    /// Primary gentle organic vertical/horizontal buoyancy in `[-1.0, 1.0]`.
    float_a: f32,
    /// Secondary counter-phase organic buoyancy in `[-1.0, 1.0]`.
    float_b: f32,
    /// Normalized smooth reading focus position in `[0.0, 1.0]` across visible file lines.
    read_norm: f32,
    /// Smoothly eased motion amplitude in `[0.0, 1.0]` (`0.0` at rest / Reduce Motion).
    drift_amp: f32,
    /// Elapsed active working seconds (drives slow reference hero tile cycling).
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
    /// Steps the critically damped parallax and continuous stationary-mouse choreography by one
    /// frame. Returns `(pose, needs_next_frame)`. Guarantees zero idle animation frames once
    /// settled and immediate static rest pose under Reduce Motion.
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
        // Start at line 0 and glide smoothly down then back up over READING_FOCUS_PERIOD_SECS.
        let read_wave = 0.5 - 0.5 * (self.active_secs * tau / READING_FOCUS_PERIOD_SECS).cos();
        let pose = SpatialPose {
            px: self.cur_x,
            py: self.cur_y,
            pan_norm: (self.active_secs * tau / PAN_PERIOD_SECS).sin() * self.drift_amp,
            float_a: (self.active_secs * tau / FLOAT_A_PERIOD_SECS).sin() * self.drift_amp,
            float_b: (self.active_secs * tau / FLOAT_B_PERIOD_SECS).cos() * self.drift_amp,
            read_norm: read_wave * self.drift_amp,
            drift_amp: self.drift_amp,
            active_secs: self.active_secs,
        };
        (pose, pointer_moving || drift_moving)
    }
}

/// Self-contained GPUI element driving multi-plane parallax and continuous stationary-mouse
/// choreography. Requests animation frames strictly while moving or active, and zero on idle.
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

/// Editorial, non-overlapping gallery geometry for the Spatial Light Table:
/// - Left open column: raw unboxed `.md`/code manuscript lines (no card, no border).
/// - Center stage: borderless hero artwork sized to its exact natural aspect ratio.
/// - Right open column: bare editorial typography for the active step or saved `take` note,
///   with an optional tilted `+4.5 deg` reference frame floating above when there is vertical space.
/// - Lower band: edge-to-edge shuttling panoramic filmstrip (with recessed `-1.6 deg` back strip)
///   OR full-width real measured soundtrack waveform.
#[derive(Clone, Copy, Debug)]
struct VisualTableLayout {
    file_rect: (f32, f32, f32, f32),
    wing_still_rect: (f32, f32, f32, f32),
    wing_strip_rect: (f32, f32, f32, f32),
    main_strip_rect: (f32, f32, f32, f32),
    hero_rect: (f32, f32, f32, f32),
    note_rect: (f32, f32, f32, f32),
    show_file: bool,
    show_wings: bool,
    show_wing_strip: bool,
    show_note: bool,
}

impl VisualTableLayout {
    #[allow(clippy::too_many_arguments)]
    fn compute(
        stage_w: f32,
        stage_h: f32,
        hero_aspect: f32,
        has_file: bool,
        has_hero: bool,
        has_primary_strip: bool,
        has_wing_still: bool,
        has_note: bool,
        has_lower_sound: bool,
    ) -> Self {
        let w = stage_w.max(320.0);
        let h = stage_h.max(240.0);
        let aspect = hero_aspect.clamp(0.55, 2.2);

        // Full-bleed panoramic lower filmstrip (`x: -4%`, `w: 108%`, `y: ~77%`, `h: ~18%`).
        let strip_h = (h * 0.182).clamp(70.0, 124.0);
        let strip_y = (h - strip_h - (h * 0.052).clamp(12.0, 34.0)).max(h * 0.62);
        let main_strip_rect = (-w * 0.04, strip_y, w * 1.08, strip_h);

        // Recessed `-1.6 deg` back panoramic strip peeking above the foreground strip.
        let back_strip_h = (strip_h * 0.94).clamp(64.0, 114.0);
        let back_strip_y = (strip_y - back_strip_h * 0.44).max(h * 0.52);
        let wing_strip_rect = (w * 0.042, back_strip_y, w * 0.916, back_strip_h);

        // Clean vertical floor above either the foreground strip or the lower measured waveform.
        let lower_floor = if has_primary_strip {
            strip_y - 20.0
        } else if has_lower_sound {
            (h - 112.0).max(h * 0.56)
        } else {
            h - 26.0
        };

        let top_pad = (h * 0.075).clamp(18.0, 44.0);
        let upper_h = (lower_floor - top_pad).max(150.0);
        let side_margin = (w * 0.042).clamp(20.0, 42.0);
        let col_gap = (w * 0.032).clamp(20.0, 34.0);

        // Decide which editorial columns fit without crowding or overlapping text over artwork.
        let show_note = has_note && w >= 440.0;
        let show_file = has_file && (w >= 640.0 || (!show_note && w >= 520.0));

        let file_w = if show_file {
            (w * 0.235).clamp(168.0, 236.0)
        } else {
            0.0
        };
        let note_w = if show_note {
            if show_file {
                (w * 0.255).clamp(188.0, 276.0)
            } else {
                (w * 0.30).clamp(204.0, 300.0)
            }
        } else {
            0.0
        };

        // Available horizontal band for the natural-aspect hero artwork.
        let left_bound = if show_file {
            side_margin + file_w + col_gap
        } else {
            side_margin
        };
        let right_bound = if show_note {
            (w - side_margin - note_w - col_gap).max(left_bound + 140.0)
        } else {
            w - side_margin
        };
        let hero_band_w = (right_bound - left_bound).max(140.0);
        let hero_max_w = hero_band_w.min(w * 0.52).min(520.0);
        let hero_max_h = (upper_h * 0.88).clamp(136.0, 320.0);

        // Size hero to its exact natural aspect ratio inside `(hero_max_w, hero_max_h)`.
        let (hero_w, hero_h) = if hero_max_w / hero_max_h > aspect {
            let hh = hero_max_h;
            let hw = (hh * aspect).min(hero_max_w);
            (hw, hh)
        } else {
            let hw = hero_max_w;
            let hh = (hw / aspect).min(hero_max_h);
            (hw, hh)
        };

        // Center hero horizontally inside its clean band (or slightly left-weighted if no file).
        let hero_x = if has_hero {
            if show_file && show_note {
                left_bound + (hero_band_w - hero_w) * 0.5
            } else if show_note {
                // Pull hero + bare editorial text together as one balanced editorial pair.
                let pair_w = hero_w + col_gap + note_w;
                ((w - pair_w) * 0.5).max(side_margin)
            } else if show_file {
                left_bound + (hero_band_w - hero_w) * 0.45
            } else {
                (w - hero_w) * 0.5
            }
        } else {
            left_bound
        };
        let hero_y = (top_pad + (upper_h - hero_h) * 0.48).clamp(top_pad, lower_floor - hero_h);

        // Left unboxed `.md` / code manuscript aligned cleanly to the hero's upper band.
        let file_h = (upper_h * 0.86).clamp(144.0, 248.0);
        let file_x = side_margin;
        let file_y = (top_pad + (upper_h - file_h) * 0.42).clamp(top_pad, lower_floor - file_h);

        // Top-right tilted `+4.5 deg` wing frame (only shown if it clears the bare editorial text).
        let wing_w = (note_w.max(176.0) * 0.86).clamp(144.0, 214.0);
        let wing_h = (wing_w * (9.0 / 16.0)).clamp(80.0, 120.0);
        let wing_x = (w - side_margin - wing_w).max(hero_x + hero_w + 18.0);
        let wing_y = top_pad.max(16.0);
        let note_h = 112.0_f32.min(upper_h * 0.55);
        let show_wings = has_wing_still
            && w >= 620.0
            && (!show_note || (wing_y + wing_h + 22.0 + note_h <= lower_floor));

        // Bare editorial text positioned in open space to the right of the hero (zero overlap).
        let note_x = if has_hero {
            (hero_x + hero_w + col_gap).min((w - side_margin - note_w).max(side_margin))
        } else {
            ((w - note_w) * 0.5).max(side_margin)
        };
        let note_y = if show_wings {
            (wing_y + wing_h + 24.0).min((lower_floor - note_h).max(top_pad))
        } else {
            (hero_y + (hero_h - note_h) * 0.5).clamp(top_pad, (lower_floor - note_h).max(top_pad))
        };

        let show_wing_strip = has_primary_strip && w >= 500.0 && h >= 280.0;

        Self {
            file_rect: (file_x, file_y, file_w, file_h),
            wing_still_rect: (wing_x, wing_y, wing_w, wing_h),
            wing_strip_rect,
            main_strip_rect,
            hero_rect: (hero_x, hero_y, hero_w, hero_h),
            note_rect: (note_x, note_y, note_w, note_h),
            show_file,
            show_wings,
            show_wing_strip,
            show_note,
        }
    }
}

/// Renders the Backend-True Spatial Light Table across the full left stage (`stage_w x stage_h`)
/// while the video has no visual layer yet. Returns `None` once the video has a visual layer.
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
    let can_show_table = stage_h >= SPATIAL_MIN_H;
    let content = collect_table(state, working, can_show_table);

    // Active macOS guarded-folder permission prompts always stay prominent so the user never
    // misses a system prompt behind reference strips.
    if can_show_table
        && !content.is_access
        && content.has_visual_media()
        && let Some(table) = render_visual_spatial_table(
            &content,
            pal,
            fonts,
            stage_w,
            stage_h,
            live_anim,
            reduce_motion,
        )
    {
        return Some(table);
    }

    if can_show_table && content.has_table_material() {
        return Some(render_desk_material_table(
            content,
            pal,
            fonts,
            stage_w,
            stage_h,
            live_anim,
            reduce_motion,
        ));
    }

    Some(render_focal_canvas(
        content,
        pal,
        fonts,
        stage_w,
        stage_h,
        live_anim,
        reduce_motion,
    ))
}

/// Helper to place a cached `RotatedCard` cleanly at logical unrotated `(x, y)` (shifting by its
/// rotation + shadow padding automatically).
fn place_rotated_card(card: RotatedCard, x: f32, y: f32, opacity: f32) -> Div {
    div()
        .absolute()
        .left(px(x - card.pad_x))
        .top(px(y - card.pad_y))
        .w(px(card.width))
        .h(px(card.height))
        .opacity(opacity)
        .child(img(card.image).size_full().object_fit(ObjectFit::Fill))
}

/// Renders an open `.md` or code file (`DeskItem::FileText`) directly on the table surface with
/// zero card container, zero border, and zero CSS line sweep.
///
/// While active, a calm typographic focus spotlight glides smoothly from line to line: the line
/// currently being read brightens cleanly into crisp ink and eases subtly `5px` forward, while
/// distant lines rest quietly and bottom lines dissolve softly into the table background.
#[allow(clippy::too_many_arguments)]
fn render_file_manuscript(
    file: &FilePreview,
    width: f32,
    max_lines: usize,
    prominent: bool,
    pose: SpatialPose,
    live_anim: bool,
    pal: TablePalette,
    fonts: &BundledFonts,
) -> Div {
    let shown: Vec<&String> = file.lines.iter().take(max_lines.max(1)).collect();
    let count = shown.len();
    let focus_idx = if live_anim && count > 1 && pose.drift_amp > 0.01 {
        Some(pose.read_norm * (count - 1) as f32)
    } else {
        None
    };

    let title_alpha = if prominent {
        if pal.dark { 0.84 } else { 0.88 }
    } else if pal.dark {
        0.64
    } else {
        0.74
    };
    let (base_alpha, peak_alpha) = if prominent {
        if pal.dark { (0.34, 0.94) } else { (0.40, 0.96) }
    } else if pal.dark {
        (0.24, 0.78)
    } else {
        (0.32, 0.86)
    };

    let mut col = div().w(px(width)).flex().flex_col().gap(px(4.0)).child(
        div()
            .pb(px(4.0))
            .font_family(fonts.ui_sans.clone())
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(12.5))
            .text_color(pal.ink.opacity(title_alpha))
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .child(file.name.clone()),
    );

    for (i, line) in shown.iter().enumerate() {
        // Gentle per-line typographic focus: pure ink luminance + 5px horizontal focus ease.
        let focus = focus_idx.map_or(0.0, |fi| {
            let d = i as f32 - fi;
            (-d * d * 1.15).exp()
        });
        // Soft natural fade on the trailing bottom lines so text dissolves into the table.
        let edge_fade = if count >= 5 && i == count - 1 {
            0.42
        } else if count >= 6 && i == count - 2 {
            0.72
        } else {
            1.0
        };
        let static_alpha = if prominent {
            if pal.dark { 0.56 } else { 0.64 }
        } else if pal.dark {
            0.42
        } else {
            0.52
        };
        let alpha = if focus_idx.is_some() {
            (base_alpha + (peak_alpha - base_alpha) * focus) * edge_fade
        } else {
            static_alpha * edge_fade
        };
        let nudge_x = focus * 5.0;

        col = col.child(
            div()
                .pl(px(nudge_x))
                .font_family(fonts.mono.clone())
                .text_size(px(11.5))
                .line_height(px(19.0))
                .text_color(pal.ink.opacity(alpha.clamp(0.10, 0.98)))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child((*line).clone()),
        );
    }

    col
}

/// Renders bare, unboxed editorial typography directly on the table canvas (zero card box,
/// zero border, zero toast background).
fn render_editorial_note(
    id: &'static str,
    body: String,
    subtitle: String,
    width: f32,
    pal: TablePalette,
    fonts: &BundledFonts,
) -> Div {
    let text_size = if body.chars().count() > 54 {
        16.0
    } else {
        18.0
    };
    let mut col = div()
        .w(px(width))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(render_headline_fade(id, body, text_size, false, pal, fonts));

    if !subtitle.trim().is_empty() {
        col = col.child(
            div()
                .w_full()
                .font_family(fonts.ui_sans.clone())
                .text_size(px(13.0))
                .line_height(relative(1.42))
                .text_color(pal.dim)
                .line_clamp(2)
                .child(subtitle),
        );
    }

    col
}

/// Mode 1: Unboxed full-bleed Spatial Light Table with natural-aspect borderless hero artwork,
/// raw unboxed `.md`/code manuscript lines with per-line typographic reading focus, bare
/// editorial step/note typography in clean open space, tilted `+4.5 deg` wing reference frame,
/// and edge-to-edge shuttling panoramic filmstrip (or live measured waveform).
fn render_visual_spatial_table(
    content: &TableContent,
    pal: TablePalette,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    live_anim: bool,
    reduce_motion: bool,
) -> Option<Div> {
    let strip_paths: Vec<(String, String)> = content
        .refs
        .iter()
        .filter_map(|r| {
            let p = r.strip_path.as_deref()?;
            if std::path::Path::new(p).is_file() {
                Some((r.id.clone(), p.to_string()))
            } else {
                None
            }
        })
        .collect();

    let pic_paths: Vec<(String, String)> = content
        .pictures
        .iter()
        .filter(|p| std::path::Path::new(&p.path).is_file())
        .map(|p| (p.key.clone(), p.path.clone()))
        .collect();

    if pic_paths.is_empty() && strip_paths.is_empty() {
        return None;
    }

    let hero_is_picture = !pic_paths.is_empty();
    let hero_src: Option<(String, String)> = if let Some((k, p)) = pic_paths.first() {
        Some((format!("hero-pic-{k}"), p.clone()))
    } else {
        strip_paths
            .first()
            .map(|(id, p)| (format!("hero-strip-{id}"), p.clone()))
    };

    // Match the hero frame directly to the artwork's true aspect ratio (no matte wrapper card).
    let hero_aspect = if hero_is_picture {
        hero_src
            .as_ref()
            .and_then(|(_, p)| image_natural_size(p))
            .map(|(sw, sh)| sw as f32 / sh.max(1) as f32)
            .unwrap_or(16.0 / 9.0)
    } else {
        16.0 / 9.0
    };

    let primary_strip_src = strip_paths.first().cloned();
    let wing_still_src: Option<(String, String)> = if let Some((k, p)) = pic_paths.get(1) {
        Some((format!("wing-pic-{k}"), p.clone()))
    } else {
        strip_paths
            .get(1)
            .map(|(id, p)| (format!("wing-still-{id}"), p.clone()))
    };
    let back_strip_src: Option<(String, String)> = strip_paths
        .get(2)
        .or_else(|| strip_paths.get(1))
        .map(|(id, p)| (format!("back-strip-{id}"), p.clone()));

    let note_payload: Option<(String, String)> = content
        .refs
        .iter()
        .find(|r| !r.take.trim().is_empty())
        .map(|r| (r.take.clone(), String::new()))
        .or_else(|| {
            let h = content.headline.trim();
            if h.is_empty() || h == "Send a note to start" {
                None
            } else {
                Some((h.to_string(), content.subtitle.clone()))
            }
        });

    let layout = VisualTableLayout::compute(
        stage_w,
        stage_h,
        hero_aspect,
        content.file.is_some(),
        hero_src.is_some(),
        primary_strip_src.is_some(),
        wing_still_src.is_some(),
        note_payload.is_some(),
        content.sound.is_some(),
    );

    let fonts = fonts.clone();
    let file = content.file.clone();
    let sound = content.sound.clone();

    Some(
        div()
            .size_full()
            .bg(pal.surface)
            .overflow_hidden()
            .child(spatial_table_motion(
                "desk-spatial-visual",
                live_anim,
                true,
                reduce_motion,
                move |pose| {
                    let mut canvas = div().size_full().relative().overflow_hidden();

                    // Plane 1 (Left open column): Unboxed raw `.md`/code manuscript with gentle
                    // per-line typographic reading focus (zero card box, zero CSS scanner bar).
                    if layout.show_file
                        && let Some(ref f) = file
                    {
                        let (fx, fy, fw, fh) = layout.file_rect;
                        let dx = -pose.px * 4.0 + pose.float_b * 2.0;
                        let dy = -pose.py * 2.5 + pose.float_a * 2.8;
                        let max_lines = (((fh - 28.0) / 23.0).floor() as usize).clamp(4, 9);
                        let manuscript = render_file_manuscript(
                            f, fw, max_lines, false, pose, live_anim, pal, &fonts,
                        );
                        canvas = canvas.child(
                            div().absolute().left(px(fx + dx)).top(px(fy + dy)).child(
                                crate::motion::entrance(
                                    SharedString::from(format!("desk-file-{}", f.key)),
                                    manuscript,
                                )
                                .rise(6.0)
                                .duration(Duration::from_millis(300)),
                            ),
                        );
                    }

                    // Plane 2 (Top-right, `+4.5 deg`): Borderless secondary reference or picture.
                    if layout.show_wings
                        && let Some((ref wid, ref wpath)) = wing_still_src
                    {
                        let (wx, wy, ww, wh) = layout.wing_still_rect;
                        let op = if pal.dark { 0.56 } else { 0.90 };
                        let dx = -pose.px * 3.5 - pose.float_a * 2.4;
                        let dy = -pose.py * 2.2 + pose.float_b * 2.6;
                        if let Some(card) = rotated_image_card(
                            wpath,
                            ww,
                            wh,
                            4.5,
                            8.0,
                            ImageFraming::StripTile { tile_index: 1 },
                            pal.dark,
                            0.75,
                        ) {
                            let placed = place_rotated_card(card, wx + dx, wy + dy, op);
                            canvas = canvas.child(
                                crate::motion::entrance(SharedString::from(wid.clone()), placed)
                                    .rise(7.0)
                                    .delay(Duration::from_millis(PLANE_STAGGER_MS)),
                            );
                        }
                    }

                    // Plane 3 (Lower-back, `-1.6 deg`): Recessed panoramic reference strip
                    // gliding gently in counter-parallax behind the foreground strip.
                    if layout.show_wing_strip
                        && let Some((ref bsid, ref bspath)) = back_strip_src
                    {
                        let (sx, sy, sw, sh) = layout.wing_strip_rect;
                        let op = if pal.dark { 0.44 } else { 0.80 };
                        let dx = -pose.pan_norm * (STRIP_PAN_TRAVEL_PX * 0.45) - pose.px * 3.0;
                        let dy = -pose.py * 1.5;
                        if let Some(card) = rotated_image_card(
                            bspath,
                            sw,
                            sh,
                            -1.6,
                            6.0,
                            ImageFraming::Cover,
                            pal.dark,
                            0.55,
                        ) {
                            let placed = place_rotated_card(card, sx + dx, sy + dy, op);
                            canvas = canvas.child(
                                crate::motion::entrance(SharedString::from(bsid.clone()), placed)
                                    .rise(6.0)
                                    .delay(Duration::from_millis(PLANE_STAGGER_MS * 2)),
                            );
                        }
                    }

                    // Plane 4 (Full-bleed lower strip OR real measured soundtrack waveform).
                    if let Some((ref sid, ref spath)) = primary_strip_src {
                        let (sx, sy, sw, sh) = layout.main_strip_rect;
                        let op = if pal.dark { 0.88 } else { 0.98 };
                        let dx = pose.pan_norm * STRIP_PAN_TRAVEL_PX + pose.px * 4.5;
                        let dy = pose.py * 2.0;
                        if let Some(card) = rotated_image_card(
                            spath,
                            sw,
                            sh,
                            0.0,
                            5.0,
                            ImageFraming::Cover,
                            pal.dark,
                            0.85,
                        ) {
                            let placed = place_rotated_card(card, sx + dx, sy + dy, op);
                            canvas = canvas.child(
                                crate::motion::entrance(
                                    SharedString::from(format!("strip-main-{sid}")),
                                    placed,
                                )
                                .rise(10.0)
                                .delay(Duration::from_millis(PLANE_STAGGER_MS * 2)),
                            );
                        }
                    } else if let Some(ref snd) = sound {
                        let pad_x = (stage_w * 0.045).clamp(20.0, 48.0);
                        canvas = canvas.child(
                            div()
                                .absolute()
                                .left(px(pad_x))
                                .right(px(pad_x))
                                .bottom(px(18.0))
                                .child(render_sound_band(snd, pal, &fonts, 56.0, live_anim)),
                        );
                    }

                    // Plane 5 (Center): Borderless hero artwork at its true natural aspect ratio
                    // (zero wrapper matte card, zero gray outline stroke).
                    if let Some((ref hid, ref hpath)) = hero_src {
                        let (hx, hy, hw, hh) = layout.hero_rect;
                        let dx = pose.px * 6.0 + pose.float_a * 2.4;
                        let dy = pose.py * 3.8 + pose.float_b * 2.8;
                        let framing = if hero_is_picture {
                            ImageFraming::Natural
                        } else {
                            let count = strip_tile_count(hpath).max(1);
                            let tile_index = if live_anim {
                                ((pose.active_secs / HERO_TILE_STEP_SECS).floor() as usize) % count
                            } else {
                                0
                            };
                            ImageFraming::StripTile { tile_index }
                        };
                        if let Some(card) =
                            rotated_image_card(hpath, hw, hh, 0.0, 8.0, framing, pal.dark, 1.0)
                        {
                            let placed = place_rotated_card(card, hx + dx, hy + dy, 1.0);
                            canvas = canvas.child(
                                crate::motion::entrance(SharedString::from(hid.clone()), placed)
                                    .rise(9.0)
                                    .duration(Duration::from_millis(340)),
                            );
                        }
                    }

                    // Plane 6 (Right open column): Bare unboxed editorial typography for the
                    // active agent step or saved `take` note (zero React card box).
                    if layout.show_note
                        && let Some((ref nbody, ref nsub)) = note_payload
                    {
                        let (nx, ny, nw, _) = layout.note_rect;
                        let dx = pose.px * 7.5 - pose.float_b * 2.0;
                        let dy = pose.py * 4.5 + pose.float_a * 3.0;
                        canvas = canvas.child(
                            div().absolute().left(px(nx + dx)).top(px(ny + dy)).child(
                                render_editorial_note(
                                    "desk-visual-note",
                                    nbody.clone(),
                                    nsub.clone(),
                                    nw,
                                    pal,
                                    &fonts,
                                ),
                            ),
                        );
                    }

                    canvas
                },
            )),
    )
}

/// Mode 2: Unboxed Spatial Light Table before pictures or strips arrive (or while an active
/// macOS guarded-folder prompt needs attention). Raw `.md`/code manuscript lines on the left
/// with smooth per-line typographic reading focus, bare editorial headline and notes on the
/// right, and full-width live measured waveform below.
fn render_desk_material_table(
    content: TableContent,
    pal: TablePalette,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    live_anim: bool,
    reduce_motion: bool,
) -> Div {
    let w = stage_w.max(320.0);
    let h = stage_h.max(240.0);
    let compact_h = h < 420.0;
    let has_sound = content.sound.is_some();
    let sound_zone_h = if has_sound { 108.0 } else { 0.0 };
    let usable_h = (h - sound_zone_h).max(160.0);
    let side_by_side = content.file.is_some() && w >= 540.0;

    let file_w = (w * 0.36).clamp(216.0, 340.0);
    let file_x = (w * 0.065).clamp(22.0, 68.0);
    let file_max_lines = (((usable_h - 64.0) / 23.0).floor() as usize).clamp(5, 10);
    let approx_file_h = 28.0 + file_max_lines as f32 * 23.0;
    let file_y = ((usable_h - approx_file_h) * 0.44).clamp(20.0, usable_h * 0.24);

    let extra_header_h = if content.is_access { 44.0 } else { 0.0 }
        + if !content.subtitle.is_empty() {
            26.0
        } else {
            0.0
        };
    let avail_for_notes = usable_h - file_y - 76.0 - extra_header_h;
    let max_notes = if avail_for_notes >= 130.0 {
        2
    } else if avail_for_notes >= 62.0 {
        1
    } else {
        0
    };
    let notes: Vec<(String, String)> = content
        .refs
        .iter()
        .filter(|r| !r.take.trim().is_empty())
        .take(max_notes)
        .map(|r| (r.id.clone(), r.take.clone()))
        .collect();

    let title_size = match content.headline.chars().count() {
        0..=38 => 22.0,
        39..=78 => {
            if compact_h {
                18.0
            } else {
                19.5
            }
        }
        _ => 17.5,
    };

    let fonts = fonts.clone();
    let file = content.file;
    let sound = content.sound;
    let headline = content.headline;
    let subtitle = content.subtitle;
    let is_access = content.is_access;

    div()
        .size_full()
        .bg(pal.surface)
        .overflow_hidden()
        .child(spatial_table_motion(
            "desk-spatial-material",
            live_anim,
            true,
            reduce_motion,
            move |pose| {
                let mut canvas = div().size_full().relative().overflow_hidden();

                // Left: raw unboxed `.md`/code manuscript with per-line typographic focus.
                if side_by_side && let Some(ref f) = file {
                    let dx = -pose.px * 4.0 + pose.float_b * 2.2;
                    let dy = -pose.py * 2.5 + pose.float_a * 3.0;
                    let manuscript = render_file_manuscript(
                        f,
                        file_w,
                        file_max_lines,
                        true,
                        pose,
                        live_anim,
                        pal,
                        &fonts,
                    );
                    canvas = canvas.child(
                        div()
                            .absolute()
                            .left(px(file_x + dx))
                            .top(px(file_y + dy))
                            .child(
                                crate::motion::entrance(
                                    SharedString::from(format!("desk-sheet-{}", f.key)),
                                    manuscript,
                                )
                                .rise(6.0)
                                .duration(Duration::from_millis(300)),
                            ),
                    );
                }

                // Right: bare editorial headline, subtitle, and unboxed saved `take` lines.
                let right_left = if side_by_side {
                    file_x + file_w + (w * 0.055).clamp(28.0, 56.0)
                } else {
                    (w * 0.08).clamp(24.0, 72.0)
                };
                let right_w = if side_by_side {
                    (w - right_left - (w * 0.06).clamp(24.0, 56.0)).max(220.0)
                } else {
                    (w - right_left * 2.0).min(560.0)
                };

                let mut focal_col = div()
                    .w(px(right_w))
                    .flex()
                    .flex_col()
                    .gap(px(if compact_h { 10.0 } else { 13.0 }))
                    .child(render_headline_fade(
                        "desk-material-headline",
                        headline,
                        title_size,
                        !side_by_side,
                        pal,
                        &fonts,
                    ));

                if !subtitle.is_empty() {
                    focal_col = focal_col.child(
                        div()
                            .w_full()
                            .when(!side_by_side, |el| el.text_center())
                            .font_family(fonts.ui_sans.clone())
                            .text_size(px(13.5))
                            .line_height(relative(1.42))
                            .text_color(pal.dim)
                            .line_clamp(2)
                            .child(subtitle),
                    );
                }

                if is_access {
                    focal_col = focal_col.child(
                        div()
                            .when(!side_by_side, |el| el.text_center())
                            .font_family(fonts.ui_sans.clone())
                            .text_size(px(13.0))
                            .text_color(pal.amber)
                            .child("macOS may ask you to allow kino."),
                    );
                }

                for (idx, (nid, ntext)) in notes.iter().enumerate() {
                    let note_el = div()
                        .w_full()
                        .pt(px(if idx == 0 { 6.0 } else { 2.0 }))
                        .when(!side_by_side, |el| el.text_center())
                        .font_family(fonts.ui_sans.clone())
                        .text_size(px(14.0))
                        .line_height(relative(1.45))
                        .text_color(pal.ink.opacity(if idx == 0 { 0.78 } else { 0.56 }))
                        .line_clamp(2)
                        .child(ntext.clone());
                    focal_col = focal_col.child(
                        crate::motion::entrance(
                            SharedString::from(format!("desk-take-line-{nid}")),
                            note_el,
                        )
                        .rise(5.0)
                        .delay(Duration::from_millis(PLANE_STAGGER_MS * (idx as u64 + 1))),
                    );
                }

                let focal_x = if side_by_side {
                    right_left + pose.px * 5.0 - pose.float_b * 2.0
                } else {
                    ((w - right_w) * 0.5).max(16.0) + pose.px * 4.0
                };
                let focal_y = if side_by_side {
                    (file_y + 6.0 + pose.py * 3.0 + pose.float_b * 2.8).max(20.0)
                } else {
                    (usable_h * 0.28 + pose.py * 3.0 + pose.float_a * 2.8).max(24.0)
                };

                canvas = canvas.child(
                    div()
                        .absolute()
                        .left(px(focal_x))
                        .top(px(focal_y))
                        .child(focal_col),
                );

                // Full-width real measured soundtrack waveform anchored cleanly at the lower edge.
                if let Some(ref snd) = sound {
                    let pad_x = (w * 0.055).clamp(24.0, 56.0);
                    canvas = canvas.child(
                        div()
                            .absolute()
                            .left(px(pad_x))
                            .right(px(pad_x))
                            .bottom(px(20.0))
                            .child(render_sound_band(snd, pal, &fonts, 52.0, live_anim)),
                    );
                }

                canvas
            },
        ))
}

/// Mode 3: Serene spatial focal stage for brand-new empty startup or idle rest.
/// Zero cards, zero chrome, zero idle mouse-move redraws (`0.000` RMS idle).
fn render_focal_canvas(
    content: TableContent,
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
    } else if content.headline.chars().count() > 48 {
        20.0
    } else {
        24.0
    };
    let fonts = fonts.clone();
    let headline = content.headline;
    let subtitle = content.subtitle;
    let is_access = content.is_access;
    let sound = content.sound;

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
                    .max_w(px(560.0))
                    .relative()
                    .left(px(pose.px * 4.0))
                    .top(px(pose.py * 2.5 + pose.float_a * 2.5))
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

                if let Some(ref snd) = sound {
                    center = center.child(
                        div()
                            .w_full()
                            .pt(px(12.0))
                            .child(render_sound_band(snd, pal, &fonts, 48.0, live_anim)),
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
        .when(centered, |el| el.text_center())
        .font_family(fonts.display.clone())
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(title_size))
        .line_height(relative(1.28))
        .text_color(pal.ink)
        .line_clamp(4)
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
                            .line_clamp(4)
                            .child(old),
                    );
                }
                box_el.child(div().opacity(t).line_clamp(4).child(next))
            },
        ))
}

/// Real measured audio waveform band rendered with solid rounded vertical quads only.
/// Sweeps a warm studio beat-energy luminance wave across the real measured peaks while working,
/// visibly alive even with a stationary mouse. Never called when `peaks` is empty.
fn render_sound_band(
    sound: &SoundPreview,
    pal: TablePalette,
    fonts: &BundledFonts,
    height: f32,
    live_anim: bool,
) -> Div {
    let bars = crate::desk::wave_bars(&sound.peaks, 72);
    let ink = pal.ink;
    let accent = pal.wave_accent;

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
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
                        let bar_w = (step * 0.50).clamp(1.8, 4.2);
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
                .font_family(fonts.ui_sans.clone())
                .text_size(px(12.5))
                .text_color(pal.dim)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(sound.name.clone()),
        )
}

/// Renders a calm breathing solid-fill overlay using `loop_canvas` (zero gradients, zero idle
/// frames when inactive or under Reduce Motion). Used by `timeline.rs` and `desk_view.rs`.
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
    fn looks_noisy_command_filters_shell_invocations() {
        assert!(looks_noisy_command("/usr/bin/python3 -c 'print(1)'"));
        assert!(looks_noisy_command("mkdir -p /tmp/clipcheck && ls"));
        assert!(looks_noisy_command("ls ~/Code/learnharness/app/screens"));
        assert!(!looks_noisy_command("godspeed_intro.mp4"));
    }

    #[test]
    fn collect_table_uses_real_backend_data_without_duplicate_file_subtitles() {
        let mut s = AppState::demo_agent_working(false);
        s.desk
            .retain(|e| !matches!(e.item, DeskItem::Words { .. } | DeskItem::Access { .. }));
        let table = collect_table(&s, true, true);
        assert!(table.file.is_some());
        assert_eq!(table.headline, "Reading README.md");
        assert!(table.subtitle.is_empty());
        assert!(table.sound.is_some());
        assert!(!table.sound.as_ref().unwrap().peaks.is_empty());

        // Empty sound peaks are never rendered as fake waveforms.
        s.desk = vec![DeskEntry {
            key: "silent".into(),
            item: DeskItem::Sound {
                name: "empty.wav".into(),
                src: String::new(),
                peaks: Vec::new(),
            },
        }];
        let silent = collect_table(&s, false, true);
        assert!(silent.sound.is_none());
    }

    #[test]
    fn collect_table_merges_saved_refs_and_desk_references() {
        let mut s = AppState::demo_empty_1s();
        s.studying.saved = vec![SavedRefView {
            id: "r1".into(),
            title: "05-raycast-new.mp4".into(),
            take: "Extreme close-up dark glass UI, slow push per shot.".into(),
            strip_path: Some("/tmp/raycast_strip.jpg".into()),
            studied: true,
        }];
        s.desk.push(DeskEntry {
            key: "dref".into(),
            item: DeskItem::Reference {
                title: "Figma".into(),
                strip: "/tmp/figma_strip.jpg".into(),
            },
        });
        let table = collect_table(&s, true, true);
        assert!(table.has_visual_media());
        assert_eq!(table.refs.len(), 2);
        assert_eq!(
            table.refs[0].strip_path.as_deref(),
            Some("/tmp/raycast_strip.jpg")
        );
        assert_eq!(
            table.refs[1].strip_path.as_deref(),
            Some("/tmp/figma_strip.jpg")
        );
    }

    #[test]
    fn spatial_motion_animates_with_stationary_mouse_and_halts_on_idle_and_reduce_motion() {
        let mut st = SpatialMotionState::default();
        let t0 = Instant::now();

        // Idle at rest: zero frames requested, even if pointer goal moved when tracking is off.
        *st.goal.borrow_mut() = PointerGoal {
            target_x: 0.7,
            target_y: -0.4,
            inside: true,
        };
        let (pose, running) = st.step(false, false, false, t0);
        assert_eq!(pose, SpatialPose::default());
        assert!(!running);

        // Active working with stationary mouse (`inside: false`): pan, buoyancy, and reading focus
        // visibly move.
        *st.goal.borrow_mut() = PointerGoal::default();
        let (_, running1) = st.step(true, true, false, t0);
        assert!(running1);
        let (pose2, running2) = st.step(true, true, false, t0 + Duration::from_millis(80));
        assert!(running2);
        assert!(pose2.pan_norm.abs() > 0.0);
        assert!(pose2.float_a.abs() > 0.0);
        assert!(pose2.float_b.abs() > 0.0);
        assert!(pose2.read_norm > 0.0);

        // Reduce motion snaps straight to rest and requests zero frames.
        let (reduced_pose, reduced_running) =
            st.step(true, true, true, t0 + Duration::from_millis(160));
        assert_eq!(reduced_pose, SpatialPose::default());
        assert!(!reduced_running);
    }

    #[test]
    fn visual_table_layout_keeps_natural_aspect_hero_and_non_overlapping_editorial_columns() {
        for (w, h, aspect) in [
            (1000.0, 652.0, 16.0 / 9.0),
            (900.0, 520.0, 1.0),
            (680.0, 400.0, 1.0),
            (520.0, 320.0, 16.0 / 9.0),
        ] {
            let layout =
                VisualTableLayout::compute(w, h, aspect, true, true, true, true, true, false);
            let (fx, _, fw, _) = layout.file_rect;
            let (hx, hy, hw, hh) = layout.hero_rect;
            let (nx, _, nw, _) = layout.note_rect;
            let (sx, sy, sw, sh) = layout.main_strip_rect;
            assert!(hw > 0.0 && hh > 0.0);
            assert!(((hw / hh) - aspect).abs() < 0.05);
            assert!(hx >= 0.0 && hx + hw <= w + 1.0);
            assert!(hy >= 0.0 && hy + hh <= h + 1.0);
            if layout.show_file {
                assert!(fx + fw <= hx + 1.0);
            }
            if layout.show_note {
                assert!(hx + hw <= nx + 1.0);
                assert!(nx + nw <= w + 1.0);
            }
            // Foreground panoramic strip bleeds edge-to-edge past both sides.
            assert!(sx < 0.0 && sx + sw > w);
            assert!(sy >= 0.0 && sy + sh <= h + 1.0);
        }
    }
}
