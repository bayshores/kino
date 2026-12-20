//! Renders the Backend-True Spatial Light Table before the video has visual layers.
//!
//! Only displays real backend data from `AppState`: `DeskItem` entries (`FileText`, `Picture`,
//! `Sound` with real measured peaks, `Reference`, `Words`, `Access`, `Brief`),
//! `state.studying.saved` (`SavedRefView` strips and `take` notes), `state.plan_progress`, and
//! `state.voice`.
//!
//! Visual design follows the approved "Backend-True Spatial Table" mockup in both Dark
//! (`#07090c` obsidian space, `#151923` matte slips) and Light (`#eceae4` warm gallery stone,
//! `#ffffff` matte paper slips): depth through layering, opacity attenuation, and soft cast
//! shadows, with zero 1px background grids, zero underline accent bars, zero dot status
//! indicators, zero glowing title boxes, and zero monospace slug+note captions.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, BoxShadow, DispatchPhase, Div, Element, ElementId, FontWeight,
    GlobalElementId, Hsla, InspectorElementId, IntoElement, LayoutId, MouseMoveEvent, ObjectFit,
    Pixels, RenderImage, SharedString, Window, div, img, point, prelude::*, px, relative, size,
};

use crate::desk::DeskItem;
use crate::motion::motion_reduced;
use crate::state::AppState;
use crate::theme::{BundledFonts, KinoTheme, ThemeMode, hex, hexa};

/// Shortest stage frame height that shows the full Spatial Light Table composition.
const SPATIAL_MIN_H: f32 = 240.0;
/// Stagger between spatial planes entering the light table.
const PLANE_STAGGER_MS: u64 = 60;
/// Calm full cycle for panoramic strip horizontal glide (>= 5s per Rule R7).
const PAN_PERIOD_SECS: f32 = 14.0;
/// Calm full cycle for the FileText reading-band sweep (>= 5s per Rule R7).
const READING_PERIOD_SECS: f32 = 7.2;
/// Calm full cycle for the measured waveform luminance glide (>= 5s per Rule R7).
const WAVE_GLIDE_PERIOD_SECS: f32 = 6.8;
/// Calm full cycle for serene ambient surface breath on the empty focal stage (>= 5s).
const AMBIENT_BREATH_PERIOD_SECS: f32 = 7.6;
/// Exponential damping rate for pointer parallax (silky ~130ms settle, zero overshoot).
const PARALLAX_DAMP_RATE: f32 = 7.5;
/// Exponential ease rate when starting or pausing ambient drift (~300ms silky transition).
const DRIFT_EASE_RATE: f32 = 3.2;
/// Maximum horizontal glide travel (in px) for the inset rounded panoramic lower filmstrip.
const STRIP_PAN_TRAVEL_PX: f32 = 14.0;

#[derive(Clone, Copy)]
struct TablePalette {
    dark: bool,
    surface: Hsla,
    sheet: Hsla,
    ink: Hsla,
    code_ink: Hsla,
    dim: Hsla,
    amber: Hsla,
    reading_band: Hsla,
    reading_edge: Hsla,
    ambient_breath: Hsla,
    sheen_rim: Hsla,
    hero_shadow: Hsla,
    note_shadow: Hsla,
    strip_shadow: Hsla,
    sheet_shadow: Hsla,
}

impl TablePalette {
    fn of(theme: &KinoTheme) -> Self {
        if theme.mode == ThemeMode::Dark {
            Self {
                dark: true,
                surface: hex(0x07090c),
                sheet: hex(0x151923),
                ink: hex(0xf3f4f6),
                code_ink: hex(0x7c8aa2),
                dim: hex(0x94a0b4),
                amber: theme.needs_orange,
                reading_band: hexa(0xffffff0f),
                reading_edge: hexa(0xffffff42),
                ambient_breath: hex(0xffffff),
                sheen_rim: hexa(0xffffff1a),
                hero_shadow: hexa(0x000000dd),
                note_shadow: hexa(0x000000aa),
                strip_shadow: hexa(0x000000aa),
                sheet_shadow: hexa(0x000000aa),
            }
        } else {
            Self {
                dark: false,
                surface: hex(0xeceae4),
                sheet: hex(0xffffff),
                ink: hex(0x12161f),
                code_ink: hex(0x606978),
                dim: hex(0x525b68),
                amber: theme.needs_orange,
                reading_band: hexa(0x12161f0d),
                reading_edge: hexa(0x12161f3d),
                ambient_breath: hex(0x12161f),
                sheen_rim: hexa(0x12161f16),
                hero_shadow: hexa(0x12161f24),
                note_shadow: hexa(0x12161f16),
                strip_shadow: hexa(0x12161f14),
                sheet_shadow: hexa(0x12161f14),
            }
        }
    }

    fn shadow(color: Hsla, y: f32, blur: f32) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color,
            offset: point(px(0.0), px(y)),
            blur_radius: px(blur),
            spread_radius: px(0.0),
            inset: false,
        }]
    }

    fn hero_shadows(self) -> Vec<BoxShadow> {
        if self.dark {
            Self::shadow(self.hero_shadow, 24.0, 52.0)
        } else {
            Self::shadow(self.hero_shadow, 16.0, 32.0)
        }
    }

    fn note_shadows(self) -> Vec<BoxShadow> {
        if self.dark {
            Self::shadow(self.note_shadow, 18.0, 38.0)
        } else {
            Self::shadow(self.note_shadow, 10.0, 22.0)
        }
    }

    fn strip_shadows(self) -> Vec<BoxShadow> {
        if self.dark {
            Self::shadow(self.strip_shadow, 16.0, 34.0)
        } else {
            Self::shadow(self.strip_shadow, 10.0, 20.0)
        }
    }

    fn sheet_shadows(self) -> Vec<BoxShadow> {
        if self.dark {
            Self::shadow(self.sheet_shadow, 16.0, 32.0)
        } else {
            Self::shadow(self.sheet_shadow, 10.0, 20.0)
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
    picture: Option<PicturePreview>,
    sound: Option<SoundPreview>,
    refs: Vec<RefPreview>,
}

impl TableContent {
    fn has_visual_media(&self) -> bool {
        self.picture.is_some() || self.refs.iter().any(|r| r.strip_path.is_some())
    }

    fn has_table_material(&self) -> bool {
        self.has_visual_media() || self.file.is_some() || !self.refs.is_empty()
    }
}

/// Collects strictly real backend items from `AppState` for the Spatial Light Table.
fn collect_table(state: &AppState, working: bool, show_file_sheet: bool) -> TableContent {
    let mut file: Option<FilePreview> = None;
    let mut picture: Option<PicturePreview> = None;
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
            DeskItem::Picture { path, .. } if picture.is_none() => {
                picture = Some(PicturePreview {
                    key: entry.key.clone(),
                    path: path.clone(),
                });
            }
            DeskItem::FileText { name, lines } if file.is_none() => {
                let preview_lines = compact_preview_lines(lines, 7);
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
        // Never duplicate lines already rendered inside the FileText preview sheet.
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
        picture,
        sound,
        refs,
    }
}

/// Keeps real non-blank lines up to `limit` for crisp preview.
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

/// Smooth pose sampled per frame for multi-plane pointer parallax and calm panoramic drift.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct SpatialPose {
    /// Normalized pointer offset on X in `[-1.0, 1.0]`.
    px: f32,
    /// Normalized pointer offset on Y in `[-1.0, 1.0]`.
    py: f32,
    /// Calm sinusoidal pan offset in `[-1.0, 1.0]` (`0.0` when idle, held, or Reduce Motion).
    pan_norm: f32,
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
    drift_phase: f32,
    drift_amp: f32,
    last_tick: Option<Instant>,
}

impl Default for SpatialMotionState {
    fn default() -> Self {
        Self {
            goal: Rc::new(RefCell::new(PointerGoal::default())),
            cur_x: 0.0,
            cur_y: 0.0,
            drift_phase: 0.0,
            drift_amp: 0.0,
            last_tick: None,
        }
    }
}

impl SpatialMotionState {
    /// Steps the critically damped parallax and calm panoramic drift by one frame.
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
                self.drift_phase = (self.drift_phase
                    + dt * std::f32::consts::TAU / PAN_PERIOD_SECS)
                    .rem_euclid(std::f32::consts::TAU);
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

        let pose = SpatialPose {
            px: self.cur_x,
            py: self.cur_y,
            pan_norm: self.drift_phase.sin() * self.drift_amp,
        };
        (pose, pointer_moving || drift_moving)
    }
}

/// Self-contained GPUI element driving multi-plane pointer parallax and calm panoramic drift.
/// Requests animation frames strictly while moving or active, and zero frames on idle or Reduce Motion.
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
                g.target_x = 0.0;
                g.target_y = 0.0;
                g.inside = false;
                cx.notify(view);
            }
        });
    }
}

/// Computed rectangles for the layered visual Spatial Light Table.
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
    fn compute(
        frame_w: f32,
        frame_h: f32,
        has_file: bool,
        has_hero: bool,
        has_strip: bool,
        has_wing_still: bool,
        has_note: bool,
    ) -> Self {
        let w = frame_w.max(240.0);
        let h = frame_h.max(240.0);
        let inset_x = (w * 0.032).clamp(18.0, 28.0);
        let inset_y = (h * 0.045).clamp(16.0, 26.0);
        let inner_w = (w - inset_x * 2.0).max(200.0);

        let show_file = has_file && (!has_hero || w >= 660.0);
        let show_wings = if has_hero {
            w >= 680.0 && h >= 320.0
        } else {
            w >= 460.0 && h >= 250.0
        };
        let show_note = has_note && w >= 420.0;

        // Lower active panoramic filmstrip floats with matching horizontal inset and rounded corners.
        let main_strip_h = if has_hero {
            (h * 0.195).clamp(72.0, 112.0)
        } else {
            // Strips-only mode (no separate Picture): prominent panoramic strip while leaving
            // generous room for the upper reference wings and floating note slip.
            (h * 0.255).clamp(84.0, 128.0)
        };
        let main_strip_y = (h - main_strip_h - inset_y).max(h * 0.58);
        let main_strip_rect = (inset_x, main_strip_y, inner_w, main_strip_h);

        let strip_clearance = if has_strip {
            (h - main_strip_y) + 20.0
        } else {
            inset_y + 12.0
        };
        let usable_h = (h - strip_clearance).max(148.0);

        // Top-left recessed FileText preview sheet sized cleanly so hero never chops code words.
        let file_w = if has_hero && show_note {
            (inner_w * 0.275).clamp(186.0, 246.0)
        } else if has_hero {
            (inner_w * 0.30).clamp(192.0, 272.0)
        } else {
            (inner_w * 0.42).clamp(210.0, 310.0)
        };
        let file_h = (usable_h * 0.60).clamp(146.0, 198.0);
        let file_x = inset_x;
        let file_y = inset_y;

        // Secondary wing still (strip[1]) and tertiary wing strip (strip[2]).
        // In hero mode, wing_still sits top-right and wing_strip tucks behind main_strip on tall stages.
        // In strips-only mode without a FileText card, strip[1] anchors upper-left and strip[2]
        // balances upper-right so all 3 saved references compose cleanly even at 1280x800.
        let (wing_still_rect, show_wing_strip, wing_strip_rect) = if !has_hero && !show_file {
            let w1 = (inner_w * 0.45).clamp(176.0, 300.0);
            let h1 = (usable_h * 0.62).clamp(86.0, 148.0);
            let x1 = inset_x;
            let y1 = inset_y + 4.0;

            let show_third = has_strip && w >= 480.0 && h >= 260.0;
            let w2 = (inner_w * 0.34).clamp(136.0, 232.0);
            let h2 = (usable_h * 0.46).clamp(68.0, 114.0);
            let x2 = (w - inset_x - w2).max(x1 + w1 * 0.65);
            let y2 = inset_y;
            ((x1, y1, w1, h1), show_third, (x2, y2, w2, h2))
        } else {
            let wing_w = (inner_w * 0.24).clamp(150.0, 214.0);
            let wing_h = (wing_w * 9.0 / 16.0).min(usable_h * 0.40);
            let wing_x = (w - inset_x - wing_w).max(w * 0.52);
            let wing_y = inset_y;

            let show_third = has_strip && h >= 470.0 && w >= 720.0;
            let ws_w = (inner_w * 0.88).max(200.0);
            let ws_h = (main_strip_h * 0.72).clamp(54.0, 82.0);
            let ws_x = (w - ws_w) * 0.5;
            let ws_y = (main_strip_y - ws_h * 0.62).max(h * 0.50);
            (
                (wing_x, wing_y, wing_w, wing_h),
                show_third,
                (ws_x, ws_y, ws_w, ws_h),
            )
        };
        let (wing_x, wing_y, wing_w, wing_h) = wing_still_rect;

        // Note slip dimensions (balanced to lightly kiss or sit beside hero without covering hero UI).
        let note_w = if w >= 660.0 {
            (inner_w * 0.285).clamp(204.0, 256.0)
        } else {
            (inner_w * 0.38).clamp(176.0, 236.0)
        };
        let note_h = (usable_h * 0.46).clamp(92.0, 134.0);

        // Front-and-center borderless 16:9 hero frame.
        let (hero_x, hero_y, hero_w, hero_h) = if show_note {
            // Reserve left clearance for FileText's readable code lines and right clearance for note slip.
            let left_anchor = if has_file && w >= 660.0 {
                // Kiss only the 12px right padding of FileText so zero code characters are occluded.
                file_x + file_w - 12.0
            } else {
                inset_x
            };
            let kiss_px = if w >= 660.0 { 16.0 } else { 10.0 };
            let avail_for_hero = (w - inset_x - note_w + kiss_px - left_anchor).max(180.0);
            let max_h = (usable_h * 0.78).clamp(124.0, 290.0);
            let mut hw = avail_for_hero.min(480.0);
            let mut hh = hw * 9.0 / 16.0;
            if hh > max_h {
                hh = max_h;
                hw = hh * 16.0 / 9.0;
            }
            // Center the (hero + note) composition inside the remaining space cleanly.
            let pair_w = hw + note_w - kiss_px;
            let free_w = (w - inset_x - left_anchor - pair_w).max(0.0);
            let hx = (left_anchor + free_w * 0.45).clamp(inset_x, (w - inset_x - hw).max(inset_x));
            let hy = (inset_y + (usable_h - hh) * 0.56)
                .clamp(inset_y + 8.0, (usable_h - hh + inset_y * 0.3).max(inset_y));
            (hx, hy, hw, hh)
        } else {
            let left_anchor = if has_file && w >= 660.0 {
                file_x + file_w * 0.72
            } else {
                inset_x
            };
            let max_w = (w - inset_x - left_anchor).clamp(200.0, 560.0);
            let max_h = (usable_h * 0.80).clamp(130.0, 340.0);
            let mut hw = max_w;
            let mut hh = hw * 9.0 / 16.0;
            if hh > max_h {
                hh = max_h;
                hw = hh * 16.0 / 9.0;
            }
            let hx = (left_anchor + (w - inset_x - left_anchor - hw).max(0.0) * 0.5)
                .clamp(inset_x, (w - inset_x - hw).max(inset_x));
            let hy =
                (inset_y + (usable_h - hh) * 0.52).clamp(inset_y, (h - hh - inset_y).max(inset_y));
            (hx, hy, hw, hh)
        };

        // Place floating matte `take` note slip cleanly beside hero (or balanced with wings in strips-only mode).
        let (note_x, note_y) = if has_hero {
            let kiss_px = if w >= 660.0 { 16.0 } else { 10.0 };
            let nx = (hero_x + hero_w - kiss_px)
                .min(w - inset_x - note_w)
                .max(inset_x);
            let min_ny = if show_wings {
                wing_y + wing_h + 14.0
            } else {
                inset_y + 12.0
            };
            let desired_ny = hero_y + hero_h * 0.36;
            let max_ny = (main_strip_y - note_h - 14.0).max(inset_y);
            let ny = desired_ny.max(min_ny).min(max_ny).clamp(inset_y, max_ny);
            (nx, ny)
        } else if show_file {
            let nx = (file_x + file_w + 22.0)
                .min(w - inset_x - note_w)
                .max(inset_x);
            let ny = (inset_y + (usable_h - note_h) * 0.48)
                .clamp(inset_y, (main_strip_y - note_h - 16.0).max(inset_y));
            (nx, ny)
        } else if show_wings && has_wing_still {
            // Strips-only mode with upper wings: anchor note slip to the right-lower side of
            // strip[1], bridging cleanly below recessed strip[2] and above the lower panoramic strip.
            let nx = (wing_x + wing_w - 16.0)
                .min(w - inset_x - note_w)
                .max(inset_x);
            let max_ny = (main_strip_y - note_h - 16.0).max(inset_y);
            let ny = (inset_y + (usable_h - note_h) * 0.84).clamp(inset_y + 24.0, max_ny);
            (nx, ny)
        } else {
            let nx = ((w - note_w) * 0.5).max(inset_x);
            let ny = (inset_y + (usable_h - note_h) * 0.48)
                .clamp(inset_y, (main_strip_y - note_h - 16.0).max(inset_y));
            (nx, ny)
        };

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

/// Renders the Backend-True Spatial Light Table while the video has no visual layer yet.
/// Returns `None` once the video has a real rendered frame to show.
pub(crate) fn render_desk(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    frame_w: f32,
    frame_h: f32,
) -> Option<Div> {
    if !state.stage_awaiting_visuals() {
        return None;
    }

    let pal = TablePalette::of(theme);
    let working = state.voice.working || state.crew.iter().any(|c| c.working);
    let reduce_motion = state.settings.reduce_motion;
    let live_anim = working && !state.held && !reduce_motion;
    let can_show_table = frame_h >= SPATIAL_MIN_H;
    let content = collect_table(state, working, can_show_table);

    // Active macOS guarded-folder permission prompts always stay visible so the person never
    // misses a system prompt behind reference strips.
    if can_show_table
        && !content.is_access
        && content.has_visual_media()
        && let Some(table) = render_visual_spatial_table(
            &content,
            pal,
            fonts,
            frame_w,
            frame_h,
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
            frame_w,
            frame_h,
            live_anim,
            reduce_motion,
        ));
    }

    Some(render_focal_canvas(
        content,
        pal,
        fonts,
        frame_w,
        frame_h,
        live_anim,
        reduce_motion,
    ))
}

/// Mode 1: Full layered Backend-True Spatial Light Table with real stills/strips, recessed
/// FileText sheet, panoramic lower filmstrip glide, borderless hero frame, and matte note slip.
/// Returns `None` if none of the referenced image paths can be decoded from disk.
fn render_visual_spatial_table(
    content: &TableContent,
    pal: TablePalette,
    fonts: &BundledFonts,
    frame_w: f32,
    frame_h: f32,
    live_anim: bool,
    reduce_motion: bool,
) -> Option<Div> {
    let loaded_strips: Vec<(String, Arc<RenderImage>)> = content
        .refs
        .iter()
        .filter_map(|r| {
            let path = r.strip_path.as_deref()?;
            let image = crate::drawer::strip_picture(path)?;
            Some((r.id.clone(), image))
        })
        .collect();

    let loaded_picture: Option<(String, Arc<RenderImage>)> =
        content.picture.as_ref().and_then(|pic| {
            crate::drawer::strip_picture(&pic.path).map(|image| (format!("pic-{}", pic.key), image))
        });

    // Every visual plane uses a distinct asset:
    // - Hero 16:9 frame strictly renders a real 16:9 `DeskItem::Picture` (never zooms a 10:1
    //   contact strip 6x into a blurry duplicate of the panoramic ribbon below).
    // - Primary panoramic strip uses strip[0].
    // - Top-right wing still uses distinct strip[1].
    // - Recessed lower wing strip uses distinct strip[2] only when 3+ saved strips exist.
    let hero: Option<(String, Arc<RenderImage>)> = loaded_picture;
    let primary_strip: Option<(String, Arc<RenderImage>)> = loaded_strips
        .first()
        .map(|(id, image)| (format!("strip-main-{id}"), Arc::clone(image)));

    if hero.is_none() && primary_strip.is_none() {
        return None;
    }

    let wing_still: Option<(String, Arc<RenderImage>)> = loaded_strips
        .get(1)
        .map(|(id, image)| (format!("wing-still-{id}"), Arc::clone(image)));
    let wing_strip: Option<(String, Arc<RenderImage>)> = loaded_strips
        .get(2)
        .map(|(id, image)| (format!("wing-strip-{id}"), Arc::clone(image)));

    let take_note: Option<(String, String)> = content
        .refs
        .iter()
        .find(|r| !r.take.trim().is_empty())
        .map(|r| (r.id.clone(), r.take.clone()));

    let layout = VisualTableLayout::compute(
        frame_w,
        frame_h,
        content.file.is_some(),
        hero.is_some(),
        primary_strip.is_some(),
        wing_still.is_some(),
        take_note.is_some(),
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

                    // Plane 1 (Back-left): Recessed matte FileText preview sheet (hidden on narrow
                    // hero stages so the hero never slices across its title or lines).
                    if layout.show_file
                        && let Some(ref f) = file
                    {
                        let (fx, fy, fw, fh) = layout.file_rect;
                        let recessed_op = if hero.is_some() {
                            if pal.dark { 0.76 } else { 0.94 }
                        } else {
                            1.0
                        };
                        let sheet = render_file_sheet(
                            f,
                            pal,
                            &fonts,
                            fw,
                            Some(fh),
                            live_anim,
                            recessed_op,
                            pal.sheet_shadows(),
                        );
                        canvas = canvas.child(
                            div()
                                .absolute()
                                .left(px(fx - pose.px * 4.5))
                                .top(px(fy - pose.py * 3.0))
                                .child(
                                    crate::motion::entrance(
                                        SharedString::from(format!("desk-file-{}", f.key)),
                                        sheet,
                                    )
                                    .rise(8.0)
                                    .duration(Duration::from_millis(320)),
                                ),
                        );
                    }

                    // Plane 2 (Secondary wing): Distinct 2nd reference strip tucked softly in depth.
                    if layout.show_wings
                        && let Some((ref wid, ref wimg)) = wing_still
                    {
                        let (wx, wy, ww, wh) = layout.wing_still_rect;
                        let wing_op = if hero.is_some() {
                            if pal.dark { 0.52 } else { 0.86 }
                        } else if pal.dark {
                            0.84
                        } else {
                            0.94
                        };
                        let wing_card = div()
                            .w(px(ww))
                            .h(px(wh))
                            .rounded(px(10.0))
                            .overflow_hidden()
                            .opacity(wing_op)
                            .shadow(pal.sheet_shadows())
                            .child(
                                img(Arc::clone(wimg))
                                    .size_full()
                                    .rounded(px(10.0))
                                    .object_fit(ObjectFit::Cover),
                            );
                        canvas = canvas.child(
                            div()
                                .absolute()
                                .left(px(wx - pose.px * 3.5))
                                .top(px(wy - pose.py * 2.5))
                                .child(
                                    crate::motion::entrance(
                                        SharedString::from(wid.clone()),
                                        wing_card,
                                    )
                                    .rise(7.0)
                                    .delay(Duration::from_millis(PLANE_STAGGER_MS)),
                                ),
                        );
                    }

                    // Plane 3 (Tertiary wing): Distinct 3rd saved strip when 3+ exist.
                    if layout.show_wing_strip
                        && let Some((ref wsid, ref wsimg)) = wing_strip
                    {
                        let (sx, sy, sw, sh) = layout.wing_strip_rect;
                        let upper_wing_card = hero.is_none() && !layout.show_file;
                        let back_strip = if upper_wing_card {
                            let op = if pal.dark { 0.54 } else { 0.84 };
                            div()
                                .w(px(sw))
                                .h(px(sh))
                                .rounded(px(10.0))
                                .overflow_hidden()
                                .opacity(op)
                                .shadow(pal.sheet_shadows())
                                .child(
                                    img(Arc::clone(wsimg))
                                        .size_full()
                                        .rounded(px(10.0))
                                        .object_fit(ObjectFit::Cover),
                                )
                        } else {
                            div()
                                .w(px(sw))
                                .h(px(sh))
                                .rounded(px(8.0))
                                .overflow_hidden()
                                .opacity(0.46)
                                .child(
                                    img(Arc::clone(wsimg))
                                        .size_full()
                                        .rounded(px(8.0))
                                        .object_fit(ObjectFit::Cover),
                                )
                        };
                        let drift = if upper_wing_card {
                            -pose.px * 2.5
                        } else {
                            -pose.pan_norm * 10.0 - pose.px * 3.0
                        };
                        canvas = canvas.child(
                            div()
                                .absolute()
                                .left(px(sx + drift))
                                .top(px(sy - pose.py * 1.5))
                                .child(
                                    crate::motion::entrance(
                                        SharedString::from(wsid.clone()),
                                        back_strip,
                                    )
                                    .rise(6.0)
                                    .delay(Duration::from_millis(PLANE_STAGGER_MS * 2)),
                                ),
                        );
                    }

                    // Plane 4 (Lower active plane): Inset rounded panoramic filmstrip gliding calmly.
                    // Rounding the `img` directly keeps all 4 corners crisp at 10px in GPUI.
                    if let Some((ref sid, ref simg)) = primary_strip {
                        let (sx, sy, sw, sh) = layout.main_strip_rect;
                        let pan_x = pose.pan_norm * STRIP_PAN_TRAVEL_PX + pose.px * 4.0;
                        let strip_op = if hero.is_some() {
                            if pal.dark { 0.90 } else { 0.98 }
                        } else {
                            1.0
                        };
                        let strip_band = div()
                            .w(px(sw))
                            .h(px(sh))
                            .rounded(px(10.0))
                            .overflow_hidden()
                            .opacity(strip_op)
                            .shadow(pal.strip_shadows())
                            .child(
                                img(Arc::clone(simg))
                                    .size_full()
                                    .rounded(px(10.0))
                                    .object_fit(ObjectFit::Cover),
                            );
                        canvas = canvas.child(
                            div()
                                .absolute()
                                .left(px(sx + pan_x))
                                .top(px(sy + pose.py * 2.0))
                                .child(
                                    crate::motion::entrance(
                                        SharedString::from(sid.clone()),
                                        strip_band,
                                    )
                                    .rise(10.0)
                                    .delay(Duration::from_millis(PLANE_STAGGER_MS * 2)),
                                ),
                        );
                    } else if let Some(ref snd) = sound {
                        // When only a Picture + real Sound peaks exist (no strip yet), rest the
                        // measured waveform cleanly along the lower plane.
                        let pad_x = (frame_w * 0.05).clamp(20.0, 48.0);
                        canvas = canvas.child(
                            div()
                                .absolute()
                                .left(px(pad_x))
                                .right(px(pad_x))
                                .bottom(px(18.0))
                                .child(render_sound_band(snd, pal, &fonts, 40.0, live_anim)),
                        );
                    }

                    // Plane 5 (Front-and-center): Borderless crisp 16:9 hero frame.
                    if let Some((ref hid, ref himg)) = hero {
                        let (hx, hy, hw, hh) = layout.hero_rect;
                        let hero_card = div()
                            .w(px(hw))
                            .h(px(hh))
                            .relative()
                            .rounded(px(10.0))
                            .overflow_hidden()
                            .shadow(pal.hero_shadows())
                            .child(
                                img(Arc::clone(himg))
                                    .size_full()
                                    .rounded(px(10.0))
                                    .object_fit(ObjectFit::Cover),
                            )
                            .child(subtle_hover_rim("desk-hero-sheen", 10.0, pal.sheen_rim));
                        canvas = canvas.child(
                            div()
                                .absolute()
                                .left(px(hx + pose.px * 6.5))
                                .top(px(hy + pose.py * 4.0))
                                .child(
                                    crate::motion::entrance(
                                        SharedString::from(hid.clone()),
                                        hero_card,
                                    )
                                    .rise(9.0)
                                    .duration(Duration::from_millis(340)),
                                ),
                        );
                    }

                    // Plane 6 (Foreground right-mid): Floating matte `take` note slip.
                    if layout.show_note
                        && let Some((ref nid, ref ntext)) = take_note
                    {
                        let (nx, ny, nw, _nh) = layout.note_rect;
                        let slip = render_take_slip(nid, ntext, pal, &fonts, Some(nw), 5);
                        canvas = canvas.child(
                            div()
                                .absolute()
                                .left(px(nx + pose.px * 9.0))
                                .top(px(ny + pose.py * 5.5))
                                .child(
                                    crate::motion::entrance(
                                        SharedString::from(format!("desk-note-{nid}")),
                                        slip,
                                    )
                                    .rise(8.0)
                                    .delay(Duration::from_millis(PLANE_STAGGER_MS * 3)),
                                ),
                        );
                    }

                    canvas
                },
            )),
    )
}

/// Mode 2: Tactile Spatial Light Table for real `FileText`, plain-English `take` note slips,
/// real `Sound` waveforms, and current agent focus before reference strips or pictures arrive
/// (or while an active macOS permission prompt needs the user's attention).
fn render_desk_material_table(
    content: TableContent,
    pal: TablePalette,
    fonts: &BundledFonts,
    frame_w: f32,
    frame_h: f32,
    live_anim: bool,
    reduce_motion: bool,
) -> Div {
    let compact_h = frame_h < 420.0;
    let pad_x = (frame_w * 0.055).clamp(24.0, 56.0);
    let pad_y = (frame_h * 0.055).clamp(18.0, 36.0);
    let side_by_side = content.file.is_some() && frame_w >= 580.0;
    let file_w = (frame_w * 0.36).clamp(224.0, 322.0);
    let sound_h = if compact_h { 34.0 } else { 42.0 };
    let sound_reserved = if content.sound.is_some() {
        sound_h + 48.0
    } else {
        0.0
    };
    let available_main_h = (frame_h - pad_y * 2.0 - sound_reserved).max(160.0);
    let extra_header_lines =
        usize::from(!content.subtitle.is_empty()) + usize::from(content.is_access);
    let max_notes = if available_main_h < 275.0 && extra_header_lines > 0 {
        1
    } else {
        2
    };
    let notes: Vec<(String, String)> = content
        .refs
        .iter()
        .filter(|r| !r.take.trim().is_empty())
        .take(max_notes)
        .map(|r| (r.id.clone(), r.take.clone()))
        .collect();
    let top_aligned_columns =
        !notes.is_empty() || !content.subtitle.is_empty() || content.is_access;
    let title_size = match content.headline.chars().count() {
        0..=38 => 22.0,
        39..=78 => {
            if compact_h {
                18.0
            } else {
                19.0
            }
        }
        _ => 17.0,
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
                let mut focal_col = div()
                    .flex()
                    .flex_col()
                    .gap(px(if compact_h { 8.0 } else { 11.0 }))
                    .when(side_by_side, |el| el.flex_1().min_w_0())
                    .when(!side_by_side, |el| el.w_full().max_w(px(540.0)))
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

                if !notes.is_empty() {
                    let mut slips = div().w_full().pt(px(2.0)).flex().flex_col().gap(px(8.0));
                    for (step, (nid, ntext)) in notes.iter().enumerate() {
                        let slip = render_take_slip(nid, ntext, pal, &fonts, None, 2);
                        slips = slips.child(
                            crate::motion::entrance(
                                SharedString::from(format!("desk-take-slip-{nid}")),
                                slip,
                            )
                            .rise(6.0)
                            .delay(Duration::from_millis(PLANE_STAGGER_MS * (step as u64 + 1))),
                        );
                    }
                    focal_col = focal_col.child(slips);
                }

                let main_stage = if side_by_side {
                    let sheet_el = file.as_ref().map(|f| {
                        let sheet = render_file_sheet(
                            f,
                            pal,
                            &fonts,
                            file_w,
                            None,
                            live_anim,
                            1.0,
                            pal.sheet_shadows(),
                        );
                        div()
                            .flex_shrink_0()
                            .relative()
                            .left(px(-pose.px * 4.5))
                            .top(px(-pose.py * 3.0))
                            .child(
                                crate::motion::entrance(
                                    SharedString::from(format!("desk-sheet-{}", f.key)),
                                    sheet,
                                )
                                .rise(8.0)
                                .duration(Duration::from_millis(320)),
                            )
                    });

                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w_full()
                                .max_w(px(860.0))
                                .flex()
                                .flex_row()
                                .when(top_aligned_columns, |el| el.items_start())
                                .when(!top_aligned_columns, |el| el.items_center())
                                .gap(px(34.0))
                                .children(sheet_el)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .relative()
                                        .left(px(pose.px * 5.0))
                                        .top(px(pose.py * 3.0))
                                        .child(focal_col),
                                ),
                        )
                } else {
                    let mut stack = div()
                        .w_full()
                        .max_w(px(540.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(14.0))
                        .child(focal_col);
                    if notes.is_empty()
                        && let Some(ref f) = file
                    {
                        let compact_w = (frame_w - pad_x * 2.0).clamp(220.0, 360.0);
                        let sheet = render_file_sheet(
                            f,
                            pal,
                            &fonts,
                            compact_w,
                            None,
                            live_anim,
                            1.0,
                            pal.sheet_shadows(),
                        );
                        stack = stack.child(
                            crate::motion::entrance(
                                SharedString::from(format!("desk-sheet-narrow-{}", f.key)),
                                sheet,
                            )
                            .rise(6.0),
                        );
                    }
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(stack)
                };

                let mut root = div()
                    .size_full()
                    .px(px(pad_x))
                    .py(px(pad_y))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .gap(px(if compact_h { 20.0 } else { 24.0 }))
                    .child(main_stage);

                if let Some(ref snd) = sound {
                    root = root.child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .child(render_sound_band(snd, pal, &fonts, sound_h, live_anim)),
                    );
                }

                root
            },
        ))
}

/// Mode 3: Serene open-space focal typography when no files, strips, or pictures exist yet.
/// Idle/paused states skip mouse-move tracking so passing the pointer over an idle window
/// triggers zero redraw frames.
fn render_focal_canvas(
    content: TableContent,
    pal: TablePalette,
    fonts: &BundledFonts,
    frame_w: f32,
    frame_h: f32,
    live_anim: bool,
    reduce_motion: bool,
) -> Div {
    let pad = (frame_w * 0.045).clamp(22.0, 48.0);
    let title_size = match content.headline.chars().count() {
        0..=44 => 24.0,
        45..=90 => 20.0,
        _ => 17.0,
    };
    let fonts = fonts.clone();
    let headline = content.headline;
    let subtitle = content.subtitle;
    let is_access = content.is_access;
    let sound = content.sound;
    let compact_h = frame_h < 200.0;

    div()
        .size_full()
        .relative()
        .bg(pal.surface)
        .overflow_hidden()
        .child(
            // Subtle calm tonal breath across the open canvas strictly while working (0 idle CPU).
            div().absolute().inset_0().child(breathing_fill(
                SharedString::from("desk-ambient-breath"),
                live_anim,
                pal.ambient_breath,
                0.0,
                0.022,
                1.0 / AMBIENT_BREATH_PERIOD_SECS,
            )),
        )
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
                    .left(px(pose.px * 4.5))
                    .top(px(pose.py * 3.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(if compact_h { 8.0 } else { 12.0 }))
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
                            .pt(px(8.0))
                            .child(render_sound_band(snd, pal, &fonts, 42.0, live_anim)),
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
        .line_height(relative(1.25))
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

/// Matte `FileText` preview sheet with real filename, real lines in `JetBrains Mono` (`12px`),
/// and a calm translucent reading-band highlight sweeping smoothly down real lines while working.
#[allow(clippy::too_many_arguments)]
fn render_file_sheet(
    file: &FilePreview,
    pal: TablePalette,
    fonts: &BundledFonts,
    width: f32,
    fixed_height: Option<f32>,
    live_anim: bool,
    opacity: f32,
    shadow: Vec<BoxShadow>,
) -> Div {
    let max_lines =
        fixed_height.map_or(6, |fh| (((fh - 62.0) / 22.0).floor() as usize).clamp(3, 6));
    let visible_lines: Vec<String> = file.lines.iter().take(max_lines).cloned().collect();
    let line_count = visible_lines.len().max(1);
    let reading_active = live_anim && !visible_lines.is_empty();
    let band_color = pal.reading_band;
    let edge_color = pal.reading_edge;
    let band_id = SharedString::from(format!("desk-reading-band-{}", file.key));

    // Horizontal padding inside `code_lines` keeps the painted reading-band and its 2px left edge
    // strictly within `bounds` so `.overflow_hidden()` never clips the edge or rounded corners.
    let mut code_lines = div()
        .w_full()
        .min_h_0()
        .overflow_hidden()
        .relative()
        .pl(px(8.0))
        .pr(px(6.0))
        .py(px(2.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(div().absolute().inset_0().child(crate::motion::loop_canvas(
            band_id,
            reading_active,
            move |bounds, age, still, window| {
                if still || !reading_active {
                    return;
                }
                let Some(secs) = age else { return };
                let total_h = f32::from(bounds.size.height);
                let total_w = f32::from(bounds.size.width);
                if total_h <= 4.0 || total_w <= 6.0 {
                    return;
                }
                let row_h = ((total_h - 2.0) / line_count as f32).clamp(14.0, 22.0);
                let travel = (total_h - row_h).max(0.0);
                // Smooth sinusoidal ease down and back across the real lines (>= 5s period).
                let phase = (secs * std::f32::consts::TAU / READING_PERIOD_SECS).sin() * 0.5 + 0.5;
                let y = (travel * phase).clamp(0.0, travel);
                let band_bounds = Bounds::new(
                    point(bounds.origin.x, bounds.origin.y + px(y)),
                    size(px(total_w), px(row_h)),
                );
                window.paint_quad(gpui::fill(band_bounds, band_color).corner_radii(px(4.0)));
                let edge_bounds = Bounds::new(
                    point(bounds.origin.x, bounds.origin.y + px(y + 2.0)),
                    size(px(2.0), px((row_h - 4.0).max(4.0))),
                );
                window.paint_quad(gpui::fill(edge_bounds, edge_color).corner_radii(px(1.0)));
            },
        )));

    for line in visible_lines {
        code_lines = code_lines.child(
            div()
                .w_full()
                .font_family(fonts.code_mono.clone())
                .text_size(px(12.0))
                .line_height(relative(1.42))
                .text_color(pal.code_ink)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(line),
        );
    }

    let mut sheet = div()
        .w(px(width))
        .when_some(fixed_height, |el, fh| el.h(px(fh)))
        .rounded(px(12.0))
        .bg(pal.sheet)
        .p(px(18.0))
        .opacity(opacity)
        .overflow_hidden()
        .shadow(shadow)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .flex_shrink_0()
                .font_family(fonts.display.clone())
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(13.0))
                .line_height(relative(1.3))
                .text_color(pal.ink)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(file.name.clone()),
        );

    if !file.lines.is_empty() {
        sheet = sheet.child(code_lines);
    }

    sheet
}

/// Floating matte `take` note slip in `Inter` (`14px`, `FontWeight::MEDIUM`), clean spacing,
/// zero monospace filename/slug captions.
fn render_take_slip(
    id: &str,
    take: &str,
    pal: TablePalette,
    fonts: &BundledFonts,
    fixed_width: Option<f32>,
    clamp_lines: usize,
) -> Div {
    let text = take.trim().to_string();
    let fade_id = SharedString::from(format!("desk-take-fade-{id}"));
    let sheen_id = SharedString::from(format!("desk-take-sheen-{id}"));

    div()
        .when_some(fixed_width, |el, w| el.w(px(w)))
        .when(fixed_width.is_none(), |el| el.w_full())
        .relative()
        .rounded(px(12.0))
        .bg(pal.sheet)
        .px(px(18.0))
        .py(px(if fixed_width.is_some() { 18.0 } else { 12.0 }))
        .shadow(pal.note_shadows())
        .child(subtle_hover_rim(sheen_id, 12.0, pal.sheen_rim))
        .child(
            div()
                .w_full()
                .font_family(fonts.ui_sans.clone())
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(14.0))
                .line_height(relative(1.42))
                .text_color(pal.ink)
                .line_clamp(clamp_lines)
                .child(crate::motion::key_fade(
                    fade_id,
                    text,
                    move |prev, next, t| {
                        let mut box_el = div().w_full().relative();
                        if let Some(old) = prev.filter(|_| t < 0.999) {
                            box_el = box_el.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .opacity(1.0 - t)
                                    .line_clamp(clamp_lines)
                                    .child(old),
                            );
                        }
                        box_el.child(div().opacity(t).line_clamp(clamp_lines).child(next))
                    },
                )),
        )
}

/// Subtle optical rim sheen responding smoothly to pointer hover via `motion::pointer_canvas`,
/// with zero layout movement.
fn subtle_hover_rim(id: impl Into<ElementId>, radius: f32, rim: Hsla) -> Div {
    div()
        .absolute()
        .inset_0()
        .child(crate::motion::pointer_canvas(
            id,
            move |bounds, hover_t, _press_t, window| {
                if hover_t <= 0.005 {
                    return;
                }
                window.paint_quad(
                    gpui::outline(bounds, rim.opacity(hover_t), gpui::BorderStyle::Solid)
                        .corner_radii(px(radius)),
                );
            },
        ))
}

/// Real measured audio waveform band rendered with solid rounded vertical quads only.
/// Never called when `peaks` is empty.
fn render_sound_band(
    sound: &SoundPreview,
    pal: TablePalette,
    fonts: &BundledFonts,
    height: f32,
    live_anim: bool,
) -> Div {
    let bars = crate::desk::wave_bars(&sound.peaks, 72);
    let ink = pal.ink;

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
                        let bar_w = (step * 0.52).clamp(1.5, 4.0);
                        let mid = h * 0.5;
                        // Serene traveling luminance window while actively working (>= 5s period).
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
                            let bar_h = (norm * h).max(2.5);
                            let base_alpha = 0.24 + 0.52 * norm;
                            let lift = focus.map_or(0.0, |center| {
                                let pos = i as f32 / count.max(1.0);
                                let dist = (pos - center) * 4.5;
                                0.22 * (-dist * dist).exp()
                            });
                            window.paint_quad(
                                gpui::fill(
                                    Bounds::new(
                                        point(
                                            bounds.origin.x + px(i as f32 * step),
                                            bounds.origin.y + px(mid - bar_h * 0.5),
                                        ),
                                        size(px(bar_w), px(bar_h)),
                                    ),
                                    ink.opacity((base_alpha + lift).min(0.95)),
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
                .text_size(px(12.0))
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
        assert!(
            table.subtitle.is_empty(),
            "file lines must not duplicate into subtitle when the FileText sheet is visible"
        );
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
    fn spatial_motion_pauses_cleanly_on_idle_and_reduce_motion() {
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

        // Active working advances phase calmly.
        let (_, running1) = st.step(true, true, false, t0);
        assert!(running1);
        let (pose2, running2) = st.step(true, true, false, t0 + Duration::from_millis(50));
        assert!(running2);
        assert!(pose2.pan_norm.abs() > 0.0);

        // Reduce motion snaps straight to rest and requests zero frames.
        let (reduced_pose, reduced_running) =
            st.step(true, true, true, t0 + Duration::from_millis(100));
        assert_eq!(reduced_pose, SpatialPose::default());
        assert!(!reduced_running);
    }

    #[test]
    fn visual_table_layout_keeps_file_text_readable_and_stays_in_bounds() {
        for (w, h) in [
            (1000.0, 652.0),
            (850.0, 460.0),
            (600.0, 360.0),
            (520.0, 320.0),
            (420.0, 260.0),
        ] {
            let layout = VisualTableLayout::compute(w, h, true, true, true, true, true);
            let (fx, _fy, fw, _fh) = layout.file_rect;
            let (hx, hy, hw, hh) = layout.hero_rect;
            let (nx, ny, nw, nh) = layout.note_rect;
            let (sx, sy, sw, sh) = layout.main_strip_rect;
            assert!(hw > 0.0 && hh > 0.0);
            assert!(
                hx >= 0.0 && hx + hw <= w + 1.0,
                "hero x out of bounds on {w}x{h}"
            );
            assert!(
                hy >= 0.0 && hy + hh <= h + 1.0,
                "hero y out of bounds on {w}x{h}"
            );
            assert!(sx > 0.0 && sx + sw < w, "panoramic strip inset on {w}x{h}");
            assert!(
                sy >= 0.0 && sy + sh <= h + 1.0,
                "strip y out of bounds on {w}x{h}"
            );
            assert!(layout.show_note, "note slip must remain visible on {w}x{h}");
            assert!(
                nx >= 0.0 && nx + nw <= w + 1.0,
                "note x out of bounds on {w}x{h}"
            );
            assert!(
                ny >= 0.0 && ny + nh <= h + 1.0,
                "note y out of bounds on {w}x{h}"
            );
            if w >= 660.0 {
                // Hero must never cover the readable code lines inside FileText (18px right padding).
                assert!(
                    hx >= fx + fw - 14.0,
                    "hero ({hx}) occludes FileText text right edge ({}) on {w}x{h}",
                    fx + fw - 18.0
                );
            }
        }
    }

    #[test]
    fn strips_only_layout_shows_all_three_refs_on_standard_1280x800_stage() {
        for (w, h) in [(645.0, 365.0), (620.0, 350.0), (560.0, 315.0)] {
            let layout = VisualTableLayout::compute(w, h, false, false, true, true, true);
            assert!(layout.show_wings, "2nd saved strip must show on {w}x{h}");
            assert!(
                layout.show_wing_strip,
                "3rd saved strip must show on {w}x{h}"
            );
            assert!(layout.show_note, "take note slip must show on {w}x{h}");
            let (wx, wy, ww, wh) = layout.wing_still_rect;
            let (tx, ty, tw, th) = layout.wing_strip_rect;
            let (nx, ny, nw, nh) = layout.note_rect;
            let (sx, sy, sw, sh) = layout.main_strip_rect;
            assert!(wx >= 0.0 && wx + ww <= w + 1.0 && wy >= 0.0 && wy + wh <= sy);
            assert!(tx >= 0.0 && tx + tw <= w + 1.0 && ty >= 0.0 && ty + th <= sy);
            assert!(nx >= 0.0 && nx + nw <= w + 1.0 && ny >= 0.0 && ny + nh <= sy);
            assert!(sx > 0.0 && sx + sw < w && sy + sh <= h + 1.0);
        }
    }
}
