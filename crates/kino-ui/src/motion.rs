//! Godspeed-inspired smooth motion engine for kino's native GPUI workspace.
//!
//! Enforces three core rules:
//! 1. Crisp cubic-bezier curves (`EASE_OUT = (0.2, 0.0, 0.0, 1.0)` for arrivals and glides,
//!    `EASE_IN = (0.4, 0.0, 1.0, 1.0)` for departures) with zero cheap bounce or overshoot.
//! 2. Zero idle CPU: `window.request_animation_frame()` is requested strictly while a motion
//!    is in flight; once settled, zero frames are scheduled.
//! 3. Reduced motion: spatial offsets and size glides snap immediately (`MotionTravel::Place`),
//!    while opacity transitions still cross-fade softly in at most `100ms` (`MotionTravel::Tone`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AvailableSpace, BorderStyle, Bounds, CursorStyle, DispatchPhase, Edges,
    Element, ElementId, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId,
    IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    Point, Position, Size, Style, Window,
};

thread_local! {
    /// The time a drive script says it is, while one runs on this thread.
    static SCRIPT_TIME: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// The one clock of every animation in the window. It is the real time, except while a drive
/// script runs: then it moves only by the script's own steps, so a photographed strip shows
/// exact moments however long the pictures take. Use it instead of `Instant::now()`.
pub fn now() -> Instant {
    SCRIPT_TIME.get().unwrap_or_else(Instant::now)
}

/// How long ago `then` was, on the same clock as `now`.
pub fn since(then: Instant) -> Duration {
    now().saturating_duration_since(then)
}

/// Holds the clock on this thread for a drive script until the returned guard is dropped.
pub(crate) fn hold_clock() -> HeldClock {
    SCRIPT_TIME.set(Some(now()));
    HeldClock(())
}

/// A clock that stands still between `advance` calls.
pub(crate) struct HeldClock(());

impl HeldClock {
    pub(crate) fn advance(&self, by: Duration) {
        SCRIPT_TIME.set(Some(now() + by));
    }
}

impl Drop for HeldClock {
    fn drop(&mut self) {
        SCRIPT_TIME.set(None);
    }
}

/// Standard ease-out curve (`cubic-bezier(0.2, 0.0, 0.0, 1.0)`): swift start, silky settle.
pub const EASE_OUT: CubicBezier = CubicBezier::new(0.2, 0.0, 0.0, 1.0);

/// Standard ease-in curve (`cubic-bezier(0.4, 0.0, 1.0, 1.0)`): crisp, clean exit.
pub const EASE_IN: CubicBezier = CubicBezier::new(0.4, 0.0, 1.0, 1.0);

/// Travel curve (`cubic-bezier(0.45, 0.0, 0.1, 1.0)`): a long soft start and a gentle landing, for
/// anything that crosses the window (`MotionSpec::TRAVEL`).
pub const EASE_TRAVEL: CubicBezier = CubicBezier::new(0.45, 0.0, 0.1, 1.0);

/// Light curve (`cubic-bezier(0.4, 0.0, 0.3, 1.0)`): even and slow, for the color of the window
/// changing (`MotionSpec::LIGHT`).
pub const EASE_LIGHT: CubicBezier = CubicBezier::new(0.4, 0.0, 0.3, 1.0);

/// Maximum opacity fade duration when Reduce Motion is enabled.
pub const REDUCED_FADE: Duration = Duration::from_millis(100);

/// Shared motion durations matching Godspeed's tactile rhythm.
pub struct MotionSpec;

impl MotionSpec {
    /// A picture or a page crossing the window (`EASE_TRAVEL`).
    pub const TRAVEL: Duration = Duration::from_millis(900);
    /// The window's light changing color (`EASE_LIGHT`).
    pub const LIGHT: Duration = Duration::from_millis(1400);
    /// Words, panels and overlays arriving.
    pub const REVEAL: Duration = Duration::from_millis(550);
    /// The light in a button coming up under the pointer.
    pub const HOVER: Duration = Duration::from_millis(350);
    /// Anything going away.
    pub const LEAVE: Duration = Duration::from_millis(400);
    /// The wait between one item of a group and the next.
    pub const STAGGER: Duration = Duration::from_millis(35);

    /// Page / screen swap arrival (`260ms` ease-out, `10px` rise).
    pub const PAGE_ENTER: Duration = Duration::from_millis(260);
    pub const SCREEN_FADE: Duration = Self::PAGE_ENTER;
    pub const PAGE_RISE_PX: f32 = 10.0;

    /// Sub-view / tab / section switch arrival (`220ms` ease-out, `7px` rise).
    pub const TAB_ENTER: Duration = Duration::from_millis(220);
    pub const TAB_RISE_PX: f32 = 7.0;

    /// Drawer width and Timeline height smooth glide (ease-out).
    pub const PANEL_GLIDE: Duration = Self::REVEAL;

    /// Popover (`Share`, `ProjectSwitcher`, `RenderMenu`, `NewVideoPopover`) enter/leave.
    pub const POP_ENTER: Duration = Duration::from_millis(210);
    pub const POP_LEAVE: Duration = Duration::from_millis(130);
    pub const POPOVER_ENTER: Duration = Self::POP_ENTER;
    pub const POPOVER_EXIT: Duration = Self::POP_LEAVE;
    pub const POP_TRAVEL_PX: f32 = 10.0;

    /// Centered modal dialog (`Palette`, `Shortcuts`, `Confirm`, `DropTarget`) enter/leave.
    pub const DIALOG_ENTER: Duration = Duration::from_millis(220);
    pub const DIALOG_DIM: Duration = Duration::from_millis(160);
    pub const DIALOG_LEAVE: Duration = Duration::from_millis(110);
    pub const DIALOG_RISE_PX: f32 = 10.0;

    /// The videos page growing out of the Home pill and folding back into it (`EASE_TRAVEL`).
    pub const VAULT_ENTER: Duration = Self::TRAVEL;
    pub const VAULT_EXIT: Duration = Duration::from_millis(650);

    /// A settings panel opening over the page and closing again.
    pub const OVERLAY_ENTER: Duration = Self::REVEAL;
    pub const OVERLAY_LEAVE: Duration = Self::LEAVE;

    /// Morphing hover button expansion (`170ms` ease-out) and optical switch thumb slide (`150ms`).
    pub const HOVER_MORPH: Duration = Duration::from_millis(170);
    pub const SWITCH_SLIDE: Duration = Duration::from_millis(150);
}

/// Whether a motion moves a position/size or fades an opacity/tone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionTravel {
    /// Spatial offset, width, or height: jumps straight to target under Reduce Motion.
    Place,
    /// Opacity or color tint: fades gently (<= 100ms linear) under Reduce Motion.
    Tone,
}

/// Analytic 1D cubic-bezier curve matching CSS `cubic-bezier(x1, y1, x2, y2)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubicBezier {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
}

impl CubicBezier {
    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    /// Evaluates `y(t)` at normalized time `x in [0.0, 1.0]` via Newton-Raphson + bisection.
    pub fn sample(self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }

        let mut t = x;
        for _ in 0..6 {
            let err = sample_axis(self.x1, self.x2, t) - x;
            if err.abs() < 1e-5 {
                return sample_axis(self.y1, self.y2, t).clamp(0.0, 1.0);
            }
            let slope = sample_slope(self.x1, self.x2, t);
            if slope.abs() < 1e-6 {
                break;
            }
            t = (t - err / slope).clamp(0.0, 1.0);
        }

        let mut lo = 0.0_f32;
        let mut hi = 1.0_f32;
        for _ in 0..10 {
            let mid = 0.5 * (lo + hi);
            let val = sample_axis(self.x1, self.x2, mid);
            if (val - x).abs() < 1e-5 {
                t = mid;
                break;
            }
            if val < x {
                lo = mid;
            } else {
                hi = mid;
            }
            t = mid;
        }

        sample_axis(self.y1, self.y2, t).clamp(0.0, 1.0)
    }
}

#[inline]
fn sample_axis(p1: f32, p2: f32, t: f32) -> f32 {
    let inv = 1.0 - t;
    3.0 * inv * inv * t * p1 + 3.0 * inv * t * t * p2 + t * t * t
}

#[inline]
fn sample_slope(p1: f32, p2: f32, t: f32) -> f32 {
    let inv = 1.0 - t;
    3.0 * inv * inv * p1 + 6.0 * inv * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
}

/// Evaluates normalized progress `[0.0, 1.0]` for an elapsed duration and curve.
pub fn sample_progress(
    elapsed: Duration,
    duration: Duration,
    curve: CubicBezier,
    travel: MotionTravel,
    reduce_motion: bool,
) -> (f32, bool) {
    if reduce_motion {
        match travel {
            MotionTravel::Place => return (1.0, false),
            MotionTravel::Tone => {
                let capped = duration.min(REDUCED_FADE);
                if capped.is_zero() || elapsed >= capped {
                    return (1.0, false);
                }
                let raw = (elapsed.as_secs_f32() / capped.as_secs_f32()).clamp(0.0, 1.0);
                return (raw, true);
            }
        }
    }

    if duration.is_zero() || elapsed >= duration {
        return (1.0, false);
    }

    let raw = (elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0);
    (curve.sample(raw), true)
}

/// Interruptible animated scalar for smooth panel width/height glides and open/close states.
/// Starts settled so initial mount and headless snapshots render at their exact rest state.
#[derive(Clone, Copy, Debug)]
pub struct AnimatedFloat {
    from: f32,
    to: f32,
    started_at: Option<Instant>,
    duration: Duration,
    curve: CubicBezier,
}

impl AnimatedFloat {
    pub fn settled(value: f32, duration: Duration) -> Self {
        Self {
            from: value,
            to: value,
            started_at: None,
            duration,
            curve: EASE_OUT,
        }
    }

    /// Snaps immediately without animating (used on initial viewport sizing).
    pub fn snap(&mut self, value: f32) {
        self.from = value;
        self.to = value;
        self.started_at = None;
    }

    /// Returns the current target scalar.
    pub fn target(&self) -> f32 {
        self.to
    }

    /// Returns `true` when an animation is currently in flight.
    pub fn is_running(&self) -> bool {
        self.started_at.is_some()
    }

    /// How long the animation in flight has run, if one is.
    pub fn elapsed(&self, now: Instant) -> Option<Duration> {
        self.started_at
            .map(|start| now.saturating_duration_since(start))
    }

    /// Retargets smoothly from the current in-flight value without jumping.
    pub fn animate_to(&mut self, target: f32, now: Instant, reduce_motion: bool) {
        self.animate_to_with_curve(target, self.duration, EASE_OUT, now, reduce_motion);
    }

    /// Retargets smoothly using a custom duration (`EASE_OUT`).
    pub fn animate_to_with_duration(
        &mut self,
        target: f32,
        duration: Duration,
        now: Instant,
        reduce_motion: bool,
    ) {
        self.animate_to_with_curve(target, duration, EASE_OUT, now, reduce_motion);
    }

    /// Retargets smoothly using an explicit duration and cubic-bezier curve.
    pub fn animate_to_with_curve(
        &mut self,
        target: f32,
        duration: Duration,
        curve: CubicBezier,
        now: Instant,
        reduce_motion: bool,
    ) {
        if (self.to - target).abs() < 0.01 {
            return;
        }
        self.duration = duration;
        self.curve = curve;
        if reduce_motion {
            self.snap(target);
            return;
        }
        let current = self.value_at(now, false).0;
        self.from = current;
        self.to = target;
        self.started_at = Some(now);
    }

    /// Animates a binary open/closed state with asymmetric enter (`EASE_OUT`) and exit (`EASE_IN`)
    /// durations.
    pub fn animate_toggle(
        &mut self,
        open: bool,
        enter_duration: Duration,
        exit_duration: Duration,
        now: Instant,
        reduce_motion: bool,
    ) {
        if open {
            self.animate_to_with_curve(1.0, enter_duration, EASE_OUT, now, reduce_motion);
        } else {
            self.animate_to_with_curve(0.0, exit_duration, EASE_IN, now, reduce_motion);
        }
    }

    /// Animates the videos page growing out of the Home pill (`VAULT_ENTER`) and folding back
    /// into it (`VAULT_EXIT`), both on the travel curve.
    pub fn animate_vault(&mut self, open: bool, now: Instant, reduce_motion: bool) {
        let (target, duration) = if open {
            (1.0, MotionSpec::VAULT_ENTER)
        } else {
            (0.0, MotionSpec::VAULT_EXIT)
        };
        self.animate_to_with_curve(target, duration, EASE_TRAVEL, now, reduce_motion);
    }

    /// Animates an anchored popover using `POPOVER_ENTER` (`160ms`) and `POPOVER_EXIT` (`110ms`).
    pub fn animate_popover(&mut self, open: bool, now: Instant, reduce_motion: bool) {
        self.animate_toggle(
            open,
            MotionSpec::POPOVER_ENTER,
            MotionSpec::POPOVER_EXIT,
            now,
            reduce_motion,
        );
    }

    pub fn value_at(&self, now: Instant, reduce_motion: bool) -> (f32, bool) {
        let Some(start) = self.started_at else {
            return (self.to, false);
        };
        let elapsed = now.saturating_duration_since(start);
        let (t, running) = sample_progress(
            elapsed,
            self.duration,
            self.curve,
            MotionTravel::Place,
            reduce_motion,
        );
        let val = self.from + (self.to - self.from) * t;
        (val, running)
    }

    /// Samples the current value and requests the next GPUI frame strictly while in flight.
    pub fn sample(&mut self, window: &mut Window, reduce_motion: bool) -> f32 {
        let now = now();
        let (val, running) = self.value_at(now, reduce_motion);
        if running {
            window.request_animation_frame();
        } else if self.started_at.is_some() {
            self.from = self.to;
            self.started_at = None;
        }
        val
    }
}

/// Arrival reveal for a page, sub-tab, or section (`opacity` fade + gentle `y` rise).
/// Starts settled (`started_at: None`) so initial views and snapshots draw at full opacity.
#[derive(Clone, Copy, Debug)]
pub struct SurfaceReveal {
    started_at: Option<Instant>,
    /// Set by `trigger`: the clock starts on the frame after the first one. A new screen's first
    /// frame can take longer than the whole reveal (fonts, images, layout), and counting that
    /// time would end the reveal before anyone saw it.
    armed: bool,
    first_frame: bool,
    duration: Duration,
    rise_px: f32,
}

impl SurfaceReveal {
    pub const fn settled(duration: Duration, rise_px: f32) -> Self {
        Self {
            started_at: None,
            armed: false,
            first_frame: false,
            duration,
            rise_px,
        }
    }

    /// Convenience constructor for screen-level cross-fade + subtle rise (`SCREEN_FADE`).
    pub const fn screen_fade() -> Self {
        Self::settled(MotionSpec::SCREEN_FADE, MotionSpec::PAGE_RISE_PX)
    }

    /// Convenience constructor for drawer/settings tab switch reveals (`TAB_ENTER`).
    pub const fn tab_switch() -> Self {
        Self::settled(MotionSpec::TAB_ENTER, MotionSpec::TAB_RISE_PX)
    }

    /// Triggers a fresh entrance reveal from now.
    pub fn trigger(&mut self) {
        self.started_at = None;
        self.armed = true;
    }

    /// Samples `(opacity, offset_y_px)` and schedules the next frame only while animating.
    pub fn sample(&mut self, window: &mut Window, reduce_motion: bool) -> (f32, f32) {
        if self.armed {
            self.armed = false;
            if !reduce_motion {
                // First frame: draw the starting pose and start the clock when the next frame
                // begins.
                self.started_at = None;
                self.first_frame = true;
                window.request_animation_frame();
                return (0.12, self.rise_px);
            }
        }
        if self.first_frame {
            self.first_frame = false;
            self.started_at = Some(now());
        }
        let Some(start) = self.started_at else {
            return (1.0, 0.0);
        };
        let elapsed = now().saturating_duration_since(start);
        let (alpha, alpha_running) = sample_progress(
            elapsed,
            self.duration,
            EASE_OUT,
            MotionTravel::Tone,
            reduce_motion,
        );
        let (place, place_running) = sample_progress(
            elapsed,
            self.duration,
            EASE_OUT,
            MotionTravel::Place,
            reduce_motion,
        );
        if alpha_running || place_running {
            window.request_animation_frame();
        } else {
            self.started_at = None;
        }
        // Keep floor opacity above 0.12 so screens never flash blank black between pages.
        let opacity = (0.12 + 0.88 * alpha).clamp(0.0, 1.0);
        let offset_y = self.rise_px * (1.0 - place);
        (opacity, offset_y)
    }
}

/// Overlay / popover open + close motion state (supports smooth `110ms` exit fade before unmounting).
#[derive(Clone, Copy, Debug)]
pub struct OverlayMotion {
    pub backdrop_alpha: f32,
    pub surface_alpha: f32,
    pub offset_y: f32,
}

impl Default for OverlayMotion {
    fn default() -> Self {
        Self {
            backdrop_alpha: 1.0,
            surface_alpha: 1.0,
            offset_y: 0.0,
        }
    }
}

/// Samples enter or exit motion for a popover (`is_dialog = false`) or centered modal (`is_dialog = true`).
/// Returns `(OverlayMotion, finished)` where `finished = true` when an exit animation completes.
pub fn sample_overlay_motion(
    started_at: Option<Instant>,
    closing: bool,
    is_dialog: bool,
    window: &mut Window,
    reduce_motion: bool,
) -> (OverlayMotion, bool) {
    let Some(start) = started_at else {
        return (OverlayMotion::default(), false);
    };
    let elapsed = now().saturating_duration_since(start);

    if closing {
        let leave = if is_dialog {
            MotionSpec::DIALOG_LEAVE
        } else {
            MotionSpec::POP_LEAVE
        };
        let travel_px = if is_dialog {
            MotionSpec::DIALOG_RISE_PX * 0.6
        } else {
            MotionSpec::POP_TRAVEL_PX * 0.6
        };
        let (t_tone, tone_run) =
            sample_progress(elapsed, leave, EASE_IN, MotionTravel::Tone, reduce_motion);
        let (t_place, place_run) =
            sample_progress(elapsed, leave, EASE_IN, MotionTravel::Place, reduce_motion);
        if tone_run || place_run {
            window.request_animation_frame();
        }
        let inv = (1.0 - t_tone).clamp(0.0, 1.0);
        return (
            OverlayMotion {
                backdrop_alpha: inv,
                surface_alpha: inv,
                offset_y: if is_dialog {
                    travel_px * t_place
                } else {
                    -travel_px * t_place
                },
            },
            !(tone_run || place_run),
        );
    }

    let (enter_dur, dim_dur, travel_px) = if is_dialog {
        (
            MotionSpec::DIALOG_ENTER,
            MotionSpec::DIALOG_DIM,
            MotionSpec::DIALOG_RISE_PX,
        )
    } else {
        (
            MotionSpec::POP_ENTER,
            MotionSpec::POP_ENTER,
            MotionSpec::POP_TRAVEL_PX,
        )
    };
    let (dim_t, dim_run) = sample_progress(
        elapsed,
        dim_dur,
        EASE_OUT,
        MotionTravel::Tone,
        reduce_motion,
    );
    let (surf_t, surf_run) = sample_progress(
        elapsed,
        enter_dur,
        EASE_OUT,
        MotionTravel::Tone,
        reduce_motion,
    );
    let (place_t, place_run) = sample_progress(
        elapsed,
        enter_dur,
        EASE_OUT,
        MotionTravel::Place,
        reduce_motion,
    );
    if dim_run || surf_run || place_run {
        window.request_animation_frame();
    }
    let offset_y = if is_dialog {
        travel_px * (1.0 - place_t)
    } else {
        -travel_px * (1.0 - place_t)
    };
    (
        OverlayMotion {
            backdrop_alpha: dim_t,
            surface_alpha: surf_t,
            offset_y,
        },
        false,
    )
}

/// Collection of named interruptible `AnimatedFloat` channels (used for morphing hover
/// controls, optical switch thumbs, and vault/popover progress with zero idle CPU).
#[derive(Clone, Debug)]
pub struct AnimatedChannelMap {
    channels: HashMap<String, AnimatedFloat>,
    default_duration: Duration,
    default_start: f32,
}

impl AnimatedChannelMap {
    pub fn new(default_duration: Duration) -> Self {
        Self {
            channels: HashMap::new(),
            default_duration,
            default_start: 0.0,
        }
    }

    /// Creates a channel map whose unseen keys start at `default_start` before animating.
    pub fn with_default_start(default_duration: Duration, default_start: f32) -> Self {
        Self {
            channels: HashMap::new(),
            default_duration,
            default_start,
        }
    }

    /// Retargets a named channel smoothly toward `target` (e.g., `0.0` or `1.0`).
    /// Unseen keys start from `self.default_start` (`0.0` by default) so the very first hover
    /// or open animates smoothly instead of snapping straight to `target`.
    pub fn set_target(&mut self, key: impl Into<String>, target: f32, reduce_motion: bool) {
        self.set_target_from(key, self.default_start, target, reduce_motion);
    }

    /// Retargets a named channel, seeding unseen keys at `default_start` before animating to `target`.
    pub fn set_target_from(
        &mut self,
        key: impl Into<String>,
        default_start: f32,
        target: f32,
        reduce_motion: bool,
    ) {
        let key = key.into();
        let dur = self.default_duration;
        let now = now();
        let entry = self
            .channels
            .entry(key)
            .or_insert_with(|| AnimatedFloat::settled(default_start, dur));
        entry.animate_to(target, now, reduce_motion);
    }

    /// Retargets a named channel with an explicit duration (seeding unseen keys at `default_start`).
    pub fn set_target_with_duration(
        &mut self,
        key: impl Into<String>,
        target: f32,
        duration: Duration,
        reduce_motion: bool,
    ) {
        let key = key.into();
        let start = self.default_start;
        let now = now();
        let entry = self
            .channels
            .entry(key)
            .or_insert_with(|| AnimatedFloat::settled(start, duration));
        entry.animate_to_with_duration(target, duration, now, reduce_motion);
    }

    /// Animates a named open/close channel with asymmetric enter/exit durations.
    pub fn set_toggle(
        &mut self,
        key: impl Into<String>,
        open: bool,
        enter_duration: Duration,
        exit_duration: Duration,
        reduce_motion: bool,
    ) {
        let key = key.into();
        let start = self.default_start;
        let now = now();
        let entry = self
            .channels
            .entry(key)
            .or_insert_with(|| AnimatedFloat::settled(start, enter_duration));
        entry.animate_toggle(open, enter_duration, exit_duration, now, reduce_motion);
    }

    /// Ensures a channel exists with an initial settled value, then smoothly retargets to `target`.
    pub fn sync_target(&mut self, key: impl Into<String>, target: f32, reduce_motion: bool) {
        let key = key.into();
        let dur = self.default_duration;
        if let Some(entry) = self.channels.get_mut(&key) {
            entry.animate_to(target, now(), reduce_motion);
        } else {
            self.channels
                .insert(key, AnimatedFloat::settled(target, dur));
        }
    }

    /// Samples the channel for `key` at the current frame, scheduling `request_animation_frame`
    /// only while this channel is still in flight.
    pub fn sample(
        &mut self,
        key: &str,
        fallback: f32,
        window: &mut Window,
        reduce_motion: bool,
    ) -> f32 {
        let Some(entry) = self.channels.get_mut(key) else {
            return fallback;
        };
        entry.sample(window, reduce_motion)
    }

    /// Deterministic time-based read for unit tests (no `Window` required).
    pub fn value_at(
        &self,
        key: &str,
        fallback: f32,
        now: Instant,
        reduce_motion: bool,
    ) -> (f32, bool) {
        let Some(entry) = self.channels.get(key) else {
            return (fallback, false);
        };
        entry.value_at(now, reduce_motion)
    }
}

/// How a control answers the pointer: the fill that fades in under it, and the dip on press.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WashTone {
    /// Fill at full hover (top of the control; the bottom gets 40% of it).
    pub hover: Hsla,
    /// Hairline rim at full hover.
    pub rim: Hsla,
    /// Fill added while the mouse button is held.
    pub press: Hsla,
}

impl WashTone {
    /// Neutral wash for glass and plain controls: lighter on dark, darker on light.
    pub fn neutral(dark: bool) -> Self {
        if dark {
            Self {
                hover: gpui::hsla(0.0, 0.0, 1.0, 0.13),
                rim: gpui::hsla(0.0, 0.0, 1.0, 0.26),
                press: gpui::hsla(0.0, 0.0, 0.0, 0.34),
            }
        } else {
            Self {
                hover: gpui::hsla(0.61, 0.25, 0.10, 0.08),
                rim: gpui::hsla(0.61, 0.25, 0.10, 0.20),
                press: gpui::hsla(0.61, 0.25, 0.10, 0.16),
            }
        }
    }

    /// Brighter wash for filled (sapphire, sea glass, amber) controls in either theme.
    pub fn tinted() -> Self {
        if crate::theme::matte_look() {
            // Filled controls are light in the matte look, so they darken under the pointer.
            return Self {
                hover: gpui::hsla(0.0, 0.0, 0.0, 0.14),
                rim: gpui::transparent_black(),
                press: gpui::hsla(0.0, 0.0, 0.0, 0.24),
            };
        }
        Self {
            hover: gpui::hsla(0.0, 0.0, 1.0, 0.22),
            rim: gpui::hsla(0.0, 0.0, 1.0, 0.44),
            press: gpui::hsla(0.0, 0.0, 0.0, 0.26),
        }
    }

    /// Quiet wash for large surfaces (cards, list rows), where a full wash would flash.
    pub fn surface(dark: bool) -> Self {
        let base = Self::neutral(dark);
        Self {
            hover: base.hover.opacity(0.55),
            rim: base.rim.opacity(0.9),
            press: base.press.opacity(0.5),
        }
    }
}

/// Pointer feedback for one control: fades a wash in on hover (`HOVER_IN`), out on leave
/// (`HOVER_OUT`), dips on press and releases softly. It fills its parent, so add it as a child
/// of the clickable element. It keeps its own state, asks for frames only while it moves, and
/// snaps under Reduce Motion.
pub struct HoverWash {
    id: ElementId,
    radius: f32,
    tone: WashTone,
    pointer: bool,
    square_bottom: bool,
}

/// Builds the pointer feedback layer for a control with the given corner radius.
pub fn hover_wash(id: impl Into<ElementId>, radius: f32, tone: WashTone) -> HoverWash {
    HoverWash {
        id: id.into(),
        radius,
        tone,
        pointer: true,
        square_bottom: false,
    }
}

impl HoverWash {
    /// Keeps the arrow cursor (for rows and cards where a hand would be noise).
    pub fn arrow_cursor(mut self) -> Self {
        self.pointer = false;
        self
    }

    /// Rounds only the top corners (for a poster that sits on top of a card body).
    pub fn square_bottom(mut self) -> Self {
        self.square_bottom = true;
        self
    }
}

/// Hover and press progress of one control, kept between frames.
#[derive(Clone, Copy, Default)]
struct WashCell {
    hover: Option<AnimatedFloat>,
    press: Option<AnimatedFloat>,
    down: bool,
}

/// Controls built in a loop can share one element id, so each keeps its own cell under its
/// on-screen position. The map is emptied when it passes `WASH_CELLS_MAX` entries.
type WashState = RefCell<HashMap<(i32, i32), WashCell>>;
const WASH_CELLS_MAX: usize = 96;

impl MotionSpec {
    /// Pointer feedback: quick in, slower out, sharp press, soft release.
    /// A selection pill sliding from one option to the next.
    pub const SELECT_SLIDE: Duration = Self::HOVER;
    pub const HOVER_IN: Duration = Duration::from_millis(110);
    pub const HOVER_OUT: Duration = Duration::from_millis(240);
    pub const PRESS_IN: Duration = Duration::from_millis(60);
    pub const PRESS_OUT: Duration = Duration::from_millis(220);
}

impl Element for HoverWash {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (window.request_layout(fill_parent_style(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(id) = id else { return };
        let (hover_t, press_t) = track_pointer(id, bounds, hitbox, window, cx);

        let wash_h = f32::from(bounds.size.height);
        let wash_r = self.radius.min(wash_h * 0.5);
        // Matte look: every control, icon buttons included, hovers as a soft-cornered block.
        let wash_r = if crate::theme::matte_look() {
            crate::theme::matte_radius(wash_r, wash_h)
        } else {
            wash_r
        };
        let radius = gpui::px(wash_r);
        let radius = if self.square_bottom {
            gpui::Corners {
                top_left: radius,
                top_right: radius,
                bottom_right: gpui::px(0.0),
                bottom_left: gpui::px(0.0),
            }
        } else {
            gpui::Corners::all(radius)
        };
        if hover_t > 0.004 && crate::theme::matte_look() {
            // Matte look: a flat fill shows the control's shape, with no rim or gradient.
            window.paint_quad(gpui::quad(
                bounds,
                radius,
                self.tone.hover.opacity(hover_t * 0.8),
                gpui::px(0.0),
                gpui::transparent_black(),
                BorderStyle::default(),
            ));
        } else if hover_t > 0.004 {
            let top = self.tone.hover.opacity(hover_t);
            let bottom = self.tone.hover.opacity(hover_t * 0.4);
            window.paint_quad(gpui::quad(
                bounds,
                radius,
                gpui::linear_gradient(
                    180.0,
                    gpui::linear_color_stop(top, 0.0),
                    gpui::linear_color_stop(bottom, 1.0),
                ),
                gpui::px(1.0),
                self.tone.rim.opacity(hover_t),
                BorderStyle::default(),
            ));
        }
        if press_t > 0.004 {
            window.paint_quad(gpui::quad(
                bounds,
                radius,
                self.tone.press.opacity(press_t),
                gpui::px(0.0),
                gpui::transparent_black(),
                BorderStyle::default(),
            ));
        }
        if self.pointer {
            window.set_cursor_style(CursorStyle::PointingHand, hitbox);
        }
    }
}

/// Hover and press progress (0 to 1) of the control under `hitbox`, eased with the pointer
/// timings, kept between frames under `id`. It asks for a frame only while either moves and
/// redraws the view when the pointer enters, leaves, presses or lets go.
fn track_pointer(
    id: &GlobalElementId,
    bounds: Bounds<Pixels>,
    hitbox: &Hitbox,
    window: &mut Window,
    cx: &mut App,
) -> (f32, f32) {
    let state = window.with_element_state(id, |state: Option<Rc<WashState>>, _| {
        let state = state.unwrap_or_default();
        (state.clone(), state)
    });

    let key = (
        f32::from(bounds.origin.x).round() as i32,
        f32::from(bounds.origin.y).round() as i32,
    );
    let mut cell = state.borrow().get(&key).copied().unwrap_or_default();

    let hovered = hitbox.is_hovered(window);
    if !hovered {
        cell.down = false;
    }
    let pressed = hovered && cell.down;
    let now = now();
    let reduce_motion = motion_reduced(cx);

    let glide = |slot: &mut Option<AnimatedFloat>, on: bool, enter: Duration, exit: Duration| {
        let mut anim = slot.unwrap_or_else(|| AnimatedFloat::settled(0.0, enter));
        let (target, duration) = if on { (1.0, enter) } else { (0.0, exit) };
        anim.animate_to_with_duration(target, duration, now, reduce_motion);
        let (value, running) = anim.value_at(now, reduce_motion);
        if !running {
            anim.snap(target);
        }
        *slot = Some(anim);
        (value, running)
    };
    let (hover_t, hover_running) = glide(
        &mut cell.hover,
        hovered,
        MotionSpec::HOVER_IN,
        MotionSpec::HOVER_OUT,
    );
    let (press_t, press_running) = glide(
        &mut cell.press,
        pressed,
        MotionSpec::PRESS_IN,
        MotionSpec::PRESS_OUT,
    );
    if hover_running || press_running {
        window.request_animation_frame();
    }
    {
        let mut cells = state.borrow_mut();
        if cells.len() >= WASH_CELLS_MAX && !cells.contains_key(&key) {
            cells.clear();
        }
        cells.insert(key, cell);
    }
    let view = window.current_view();
    window.on_mouse_event({
        let hitbox = hitbox.clone();
        move |_: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture && hitbox.is_hovered(window) != hovered {
                cx.notify(view);
            }
        }
    });
    window.on_mouse_event({
        let hitbox = hitbox.clone();
        let state = state.clone();
        move |event: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && event.button == MouseButton::Left
                && hitbox.is_hovered(window)
            {
                state.borrow_mut().entry(key).or_default().down = true;
                cx.notify(view);
            }
        }
    });
    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Capture {
            let mut cells = state.borrow_mut();
            if let Some(cell) = cells.get_mut(&key)
                && cell.down
            {
                cell.down = false;
                cx.notify(view);
            }
        }
    });
    (hover_t, press_t)
}

/// A drawing that follows the pointer: `draw` gets the eased hover and press progress
/// (0 to 1) of the area it fills, for a mark that leans in on hover and on press. It fills its
/// parent, so add it as a child of the clickable element. It keeps the cursor as it is, asks
/// for frames only while it moves, and snaps under Reduce Motion.
pub struct PointerCanvas {
    id: ElementId,
    draw: PointerDraw,
}

/// Draws a `PointerCanvas`: the area to draw in, hover and press progress, and the window.
type PointerDraw = Box<dyn Fn(Bounds<Pixels>, f32, f32, &mut Window)>;

/// Builds a drawing that eases with the pointer over its parent.
pub fn pointer_canvas(
    id: impl Into<ElementId>,
    draw: impl Fn(Bounds<Pixels>, f32, f32, &mut Window) + 'static,
) -> PointerCanvas {
    PointerCanvas {
        id: id.into(),
        draw: Box::new(draw),
    }
}

impl Element for PointerCanvas {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (window.request_layout(fill_parent_style(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(id) = id else { return };
        let (hover_t, press_t) = track_pointer(id, bounds, hitbox, window, cx);
        (self.draw)(bounds, hover_t, press_t, window);
    }
}

/// A drawing for a control that comes alive when `armed` (for example Start once there is a
/// prompt). `draw` gets its area, a `Spark` and the window. It asks for frames for `burst` seconds
/// after arming and while the pointer is over it, and none otherwise, so a waiting control
/// costs nothing. Under Reduce Motion the clock stays at `burst`: the settled look, no motion.
pub struct SparkCanvas {
    id: ElementId,
    armed: bool,
    burst: f32,
    draw: SparkDraw,
}

/// Where a `SparkCanvas` is in its life, for its drawing.
#[derive(Clone, Copy, Debug)]
pub struct Spark {
    /// Seconds since it was armed; `None` while it is not.
    pub age: Option<f32>,
    /// Eased hover progress, 0 to 1.
    pub hover: f32,
    /// Eased press progress, 0 to 1.
    pub press: f32,
    /// Reduce Motion is on: draw the settled look, nothing that travels.
    pub still: bool,
}

/// Draws a `SparkCanvas`: its area, where it is, and the window.
type SparkDraw = Box<dyn Fn(Bounds<Pixels>, Spark, &mut Window)>;

/// A drawing that loops continuously while `active` is true (and stops asking for frames the
/// instant `active` turns false or Reduce Motion is on). It fills its parent, so add it as a
/// child of the control.
pub struct LoopCanvas {
    id: ElementId,
    active: bool,
    draw: LoopDraw,
}

type LoopDraw = Box<dyn Fn(Bounds<Pixels>, Option<f32>, bool, &mut Window)>;

/// Builds a looping animation canvas that runs only while `active` is true.
/// Passes `(bounds, age_secs, reduce_motion, window)` to `draw`.
/// When `active` is false, passes `None` for `age_secs` and requests zero frames.
/// When Reduce Motion is on, passes `Some(0.0)` and `still = true` with zero extra frames.
pub fn loop_canvas(
    id: impl Into<ElementId>,
    active: bool,
    draw: impl Fn(Bounds<Pixels>, Option<f32>, bool, &mut Window) + 'static,
) -> LoopCanvas {
    LoopCanvas {
        id: id.into(),
        active,
        draw: Box::new(draw),
    }
}

impl Element for LoopCanvas {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (window.request_layout(fill_parent_style(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(id) = id else { return };
        let active = self.active;
        let armed_at = window.with_element_state(id, |state: Option<ArmedAt>, _| {
            let at = match (active, state.unwrap_or_default().0) {
                (true, Some(at)) => Some(at),
                (true, None) => Some(now()),
                (false, _) => None,
            };
            (at, ArmedAt(at))
        });
        let reduce = motion_reduced(cx);
        let age = armed_at.map(|at| if reduce { 0.0 } else { since(at).as_secs_f32() });
        if !reduce && age.is_some() {
            window.request_animation_frame();
        }
        (self.draw)(bounds, age, reduce, window);
    }
}

/// Builds a drawing that plays for `burst` seconds when `armed` turns on and keeps playing
/// while hovered. It fills its parent, so add it as a child of the control.
pub fn spark_canvas(
    id: impl Into<ElementId>,
    armed: bool,
    burst: f32,
    draw: impl Fn(Bounds<Pixels>, Spark, &mut Window) + 'static,
) -> SparkCanvas {
    SparkCanvas {
        id: id.into(),
        armed,
        burst,
        draw: Box::new(draw),
    }
}

/// When a `SparkCanvas` was armed, kept between frames.
#[derive(Clone, Copy, Default)]
struct ArmedAt(Option<Instant>);

impl Element for SparkCanvas {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (window.request_layout(fill_parent_style(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(id) = id else { return };
        let (hover_t, press_t) = track_pointer(id, bounds, hitbox, window, cx);
        let armed = self.armed;
        let armed_at = window.with_element_state(id, |state: Option<ArmedAt>, _| {
            let at = match (armed, state.unwrap_or_default().0) {
                (true, Some(at)) => Some(at),
                (true, None) => Some(now()),
                (false, _) => None,
            };
            (at, ArmedAt(at))
        });
        let reduce = motion_reduced(cx);
        let age = armed_at.map(|at| {
            if reduce {
                self.burst
            } else {
                since(at).as_secs_f32()
            }
        });
        if !reduce && age.is_some_and(|age| age < self.burst || hover_t > 0.0) {
            window.request_animation_frame();
        }
        let spark = Spark {
            age,
            hover: hover_t,
            press: press_t,
            still: reduce,
        };
        (self.draw)(bounds, spark, window);
    }
}

/// A drawing whose shape glides to a target value. The element keeps the animation between
/// frames: change `target` (for example 0 for play, 1 for pause) and the drawing eases there.
/// It asks for frames only while it moves, and snaps under Reduce Motion.
pub struct GlideCanvas {
    id: ElementId,
    target: f32,
    duration: Duration,
    draw: GlideDraw,
}

/// Draws a `GlideCanvas`: the area to draw in, the eased value, and the window.
type GlideDraw = Box<dyn Fn(Bounds<Pixels>, f32, &mut Window)>;

/// Builds a drawing that eases to `target` over `duration`; `draw` gets the eased value.
pub fn glide_canvas(
    id: impl Into<ElementId>,
    target: f32,
    duration: Duration,
    draw: impl Fn(Bounds<Pixels>, f32, &mut Window) + 'static,
) -> GlideCanvas {
    GlideCanvas {
        id: id.into(),
        target,
        duration,
        draw: Box::new(draw),
    }
}

impl Element for GlideCanvas {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (window.request_layout(fill_parent_style(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(id) = id else { return };
        let target = self.target;
        let duration = self.duration;
        let now = now();
        let reduce_motion = motion_reduced(cx);
        let (value, running) = window.with_element_state(id, |state: Option<AnimatedFloat>, _| {
            let mut anim = state.unwrap_or_else(|| AnimatedFloat::settled(target, duration));
            anim.animate_to_with_duration(target, duration, now, reduce_motion);
            let (value, running) = anim.value_at(now, reduce_motion);
            if !running {
                anim.snap(target);
            }
            ((value, running), anim)
        });
        if running {
            window.request_animation_frame();
        }
        (self.draw)(bounds, value, window);
    }
}

/// The app's own Reduce Motion setting, kept as a global so self-contained motion elements
/// (`HoverWash`, `Entrance`) can read it. The system setting is `App::reduce_motion`.
#[derive(Clone, Copy, Default)]
pub struct MotionPrefs {
    pub reduce: bool,
}

impl gpui::Global for MotionPrefs {}

/// True when the system or the app's Settings asks for less motion.
pub fn motion_reduced(cx: &App) -> bool {
    cx.reduce_motion()
        || cx
            .try_global::<MotionPrefs>()
            .is_some_and(|prefs| prefs.reduce)
}

/// Where an `Entrance` is in its run.
#[derive(Clone, Copy)]
enum EntrancePhase {
    /// The starting pose was drawn; the clock starts on the next frame.
    FirstFrame,
    Running(Instant),
    Done,
}

/// Plays a short fade and rise when content first appears. The animation belongs to `id`: give
/// the content a new id (for example one per tab) and it plays again. The clock starts on the
/// second frame, so a slow first frame cannot swallow it. Under Reduce Motion the content is
/// simply shown.
pub struct Entrance<E> {
    id: ElementId,
    element: Option<E>,
    duration: Duration,
    rise_px: f32,
    delay: Duration,
    /// Built inside `settled_entrances`: drawn at rest.
    settled: bool,
}

/// Fade and rise for a pane of content (`TAB_ENTER`).
pub fn entrance<E: gpui::Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    element: E,
) -> Entrance<E> {
    Entrance {
        id: id.into(),
        element: Some(element),
        duration: MotionSpec::TAB_ENTER,
        rise_px: MotionSpec::TAB_RISE_PX,
        delay: Duration::ZERO,
        settled: entrances_settled(),
    }
}

impl<E> Entrance<E> {
    pub fn duration(mut self, duration: Duration) -> Self {
        self.duration = duration;
        self
    }

    /// Distance the content rises while it fades in; `0.0` fades only.
    pub fn rise(mut self, rise_px: f32) -> Self {
        self.rise_px = rise_px;
        self
    }

    /// Holds the starting pose this long first (for staggered lists).
    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

impl<E: gpui::Styled + IntoElement + 'static> Element for Entrance<E> {
    type RequestLayoutState = AnyElement;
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
        let reduce = motion_reduced(cx);
        let total = self.delay + self.duration;
        let progress = match global_id {
            Some(global_id) if !reduce && !self.settled => {
                window.with_element_state(global_id, |phase: Option<EntrancePhase>, window| {
                    let now = now();
                    let (progress, next) = match phase {
                        None => (0.0, EntrancePhase::FirstFrame),
                        Some(EntrancePhase::FirstFrame) => (0.0, EntrancePhase::Running(now)),
                        Some(EntrancePhase::Running(start)) => {
                            let elapsed = now.saturating_duration_since(start);
                            if elapsed >= total {
                                (1.0, EntrancePhase::Done)
                            } else {
                                let run = elapsed.saturating_sub(self.delay).as_secs_f32()
                                    / self.duration.as_secs_f32().max(0.001);
                                (
                                    EASE_OUT.sample(run.clamp(0.0, 1.0)),
                                    EntrancePhase::Running(start),
                                )
                            }
                        }
                        Some(EntrancePhase::Done) => (1.0, EntrancePhase::Done),
                    };
                    if !matches!(next, EntrancePhase::Done) {
                        window.request_animation_frame();
                    }
                    (progress, next)
                })
            }
            _ => 1.0,
        };
        let element = self.element.take().expect("laid out once");
        let element = if progress >= 1.0 {
            element
        } else {
            let mut element = element.opacity(progress);
            if self.rise_px != 0.0 {
                let style = element.style();
                style.position = Some(Position::Relative);
                style.inset.top = Some(gpui::px(self.rise_px * (1.0 - progress)).into());
            }
            element
        };
        let mut element = element.into_any_element();
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubic_bezier_is_monotonic_and_matches_endpoints() {
        assert_eq!(EASE_OUT.sample(0.0), 0.0);
        assert_eq!(EASE_OUT.sample(1.0), 1.0);
        assert_eq!(EASE_IN.sample(0.0), 0.0);
        assert_eq!(EASE_IN.sample(1.0), 1.0);

        let mut prev_out = 0.0_f32;
        let mut prev_in = 0.0_f32;
        for step in 1..=20 {
            let x = step as f32 / 20.0;
            let y_out = EASE_OUT.sample(x);
            let y_in = EASE_IN.sample(x);
            assert!(y_out >= prev_out - 1e-5 && y_out <= 1.0);
            assert!(y_in >= prev_in - 1e-5 && y_in <= 1.0);
            prev_out = y_out;
            prev_in = y_in;
        }
        // EASE_OUT starts faster than linear; EASE_IN starts slower.
        assert!(EASE_OUT.sample(0.25) > 0.45);
        assert!(EASE_IN.sample(0.25) < 0.15);
    }

    #[test]
    fn selection_pill_slides_from_the_old_option_to_the_new_one() {
        let at = |x: f32, w: f32| Bounds {
            origin: gpui::point(gpui::px(x), gpui::px(3.0)),
            size: gpui::size(gpui::px(w), gpui::px(36.0)),
        };
        let (from, to) = (at(3.0, 80.0), at(120.0, 110.0));
        assert!(bounds_differ(from, to));
        assert!(!bounds_differ(to, at(120.3, 110.0)));

        let start = now();
        assert_eq!(slide_progress(start, start), 0.0);
        assert_eq!(slide_progress(start, start + MotionSpec::SELECT_SLIDE), 1.0);
        let half = slide_progress(start, start + MotionSpec::SELECT_SLIDE / 2);
        let mid = lerp_bounds(from, to, half);
        assert!(mid.origin.x > from.origin.x && mid.origin.x < to.origin.x);
        assert!(mid.size.width > from.size.width && mid.size.width < to.size.width);
        assert_eq!(lerp_bounds(from, to, 1.0), to);
    }

    #[test]
    fn reduce_motion_snaps_place_and_caps_tone_to_100ms() {
        let (place, place_run) = sample_progress(
            Duration::from_millis(10),
            Duration::from_millis(220),
            EASE_OUT,
            MotionTravel::Place,
            true,
        );
        assert_eq!(place, 1.0);
        assert!(!place_run);

        let (tone, tone_run) = sample_progress(
            Duration::from_millis(50),
            Duration::from_millis(220),
            EASE_OUT,
            MotionTravel::Tone,
            true,
        );
        assert!((tone - 0.5).abs() < 0.02);
        assert!(tone_run);

        let (tone_done, tone_done_run) = sample_progress(
            Duration::from_millis(110),
            Duration::from_millis(220),
            EASE_OUT,
            MotionTravel::Tone,
            true,
        );
        assert_eq!(tone_done, 1.0);
        assert!(!tone_done_run);
    }

    #[test]
    fn animated_float_retargets_smoothly_without_jumping() {
        let t0 = now();
        let mut val = AnimatedFloat::settled(0.0, Duration::from_millis(200));
        val.animate_to(100.0, t0, false);
        let (mid, running) = val.value_at(t0 + Duration::from_millis(60), false);
        assert!(running);
        assert!(mid > 30.0 && mid < 95.0);

        // Retarget back toward 0 mid-flight: should start smoothly from `mid`.
        val.animate_to(0.0, t0 + Duration::from_millis(60), false);
        let (start_back, _) = val.value_at(t0 + Duration::from_millis(60), false);
        assert!((start_back - mid).abs() < 0.5);
        let (end_back, end_running) = val.value_at(t0 + Duration::from_millis(270), false);
        assert!(!end_running);
        assert!(end_back.abs() < 1e-4);
    }

    #[test]
    fn animated_channel_map_morphs_and_respects_reduce_motion() {
        let mut map = AnimatedChannelMap::new(MotionSpec::HOVER_MORPH);
        // Unseen key must start from 0.0 and smoothly animate on its very first hover.
        map.set_target("pause", 1.0, false);
        let (mid, running) = map.value_at("pause", 0.0, now() + Duration::from_millis(60), false);
        assert!(running);
        assert!(mid > 0.2 && mid < 1.0);

        let (reduced, reduced_running) =
            map.value_at("pause", 0.0, now() + Duration::from_millis(5), true);
        assert_eq!(reduced, 1.0);
        assert!(!reduced_running);
    }

    #[test]
    fn animated_vault_uses_asymmetric_enter_and_exit_durations() {
        let t0 = now();
        let mut vault = AnimatedFloat::settled(0.0, MotionSpec::VAULT_ENTER);
        vault.animate_vault(true, t0, false);
        let (mid_open, open_run) = vault.value_at(t0 + MotionSpec::VAULT_ENTER / 2, false);
        assert!(open_run);
        assert!(mid_open > 0.5 && mid_open < 1.0);

        // Settle open, then fold back into the pill with the shorter VAULT_EXIT.
        let t1 = t0 + MotionSpec::VAULT_ENTER + Duration::from_millis(20);
        vault.animate_vault(false, t1, false);
        let (mid_close, close_run) = vault.value_at(t1 + MotionSpec::VAULT_EXIT / 3, false);
        assert!(close_run);
        assert!(mid_close > 0.1 && mid_close < 0.95);
        let (done_close, done_run) = vault.value_at(
            t1 + MotionSpec::VAULT_EXIT + Duration::from_millis(10),
            false,
        );
        assert!(!done_run);
        assert!(done_close.abs() < 1e-4);
    }

    #[test]
    fn grid_cards_arrive_row_by_row_from_the_top_left_within_a_cap() {
        assert_eq!(card_wait(0, 0), Duration::ZERO);
        assert!(card_wait(0, 1) < card_wait(1, 0));
        assert!(card_wait(1, 0) < card_wait(1, 1));
        assert_eq!(card_wait(9, 9), MotionSpec::CARD_WAIT_MAX);
    }

    #[test]
    fn a_page_grows_out_of_its_opener_and_a_menu_unfolds_from_its_corner() {
        let rect = |x: f32, y: f32, w: f32, h: f32| Bounds {
            origin: gpui::point(gpui::px(x), gpui::px(y)),
            size: gpui::size(gpui::px(w), gpui::px(h)),
        };
        let (card, page) = (
            rect(40.0, 300.0, 240.0, 135.0),
            rect(0.0, 0.0, 1400.0, 900.0),
        );
        assert_eq!(grow_window(card, page, 0.0), card);
        assert_eq!(grow_window(card, page, 1.0), page);
        let mid = grow_window(card, page, 0.5);
        assert!(mid.size.width > card.size.width && mid.size.width < page.size.width);
        let bled_mask = grow_window(card, dilate(page, 48.0), 0.99);
        let clean_frame = grow_window(card, page, 0.99);
        assert!(bled_mask.size.width > clean_frame.size.width);
        assert!(clean_frame.size.width <= page.size.width);

        let kept = presence_keep("k", Some(1u8), |_, _| gpui::div())
            .durations(MotionSpec::DIALOG_ENTER, Duration::from_millis(140));
        assert_eq!(kept.enter, MotionSpec::DIALOG_ENTER);
        assert_eq!(kept.exit, Duration::from_millis(140));

        let menu = rect(100.0, 50.0, 300.0, 200.0);
        let first = unfold_window(menu, MenuCorner::TopRight, 0.0);
        assert_eq!(first.top_right(), menu.top_right());
        assert!(first.size.width < menu.size.width);
        assert_eq!(unfold_window(menu, MenuCorner::TopLeft, 1.0), menu);

        // The theme circle: the old theme stays outside it, and it ends covering the window.
        let window = gpui::size(gpui::px(1400.0), gpui::px(900.0));
        let button = gpui::point(gpui::px(1340.0), gpui::px(24.0));
        let covers = |bands: &[Bounds<Pixels>], x: f32, y: f32| {
            bands
                .iter()
                .any(|b| b.contains(&gpui::point(gpui::px(x), gpui::px(y))))
        };
        let bands = theme_wipe_bands(window, button, 300.0, 1.0);
        assert!(!covers(&bands, 1300.0, 100.0));
        assert!(covers(&bands, 10.0, 890.0));
        assert!(bands.len() <= 2 + 2 * 600);
        assert!(theme_wipe_inner_bands(window, button, 0.0, 1.0).is_empty());
        assert!(theme_wipe_inner_bands(window, button, -5.0, 1.0).is_empty());
        let inner = theme_wipe_inner_bands(window, button, 300.0, 1.0);
        assert!(covers(&inner, 1300.0, 100.0));
        assert!(!covers(&inner, 10.0, 890.0));
        for a in &inner {
            for b in &bands {
                let x_overlap = a.origin.x < b.origin.x + b.size.width
                    && b.origin.x < a.origin.x + a.size.width;
                let y_overlap = a.origin.y < b.origin.y + b.size.height
                    && b.origin.y < a.origin.y + a.size.height;
                assert!(
                    !(x_overlap && y_overlap),
                    "inner {a:?} overlapped outer {b:?}"
                );
            }
        }
        let reach = theme_wipe_reach(window, button);
        assert!(theme_wipe_bands(window, button, reach + 1.0, 1.0).is_empty());
        let full_inner = theme_wipe_inner_bands(window, button, reach + 1.0, 1.0);
        assert!(covers(&full_inner, 10.0, 890.0));
        assert_eq!(theme_wipe_radius(100.0, 500.0, 0.0), 100.0);
        assert_eq!(theme_wipe_radius(100.0, 500.0, 1.0), 500.0);
        assert_eq!(
            theme_wipe_duration(600, 0.0, 1000.0),
            Duration::from_millis(90)
        );
        assert_eq!(
            theme_wipe_duration(600, 500.0, 1000.0),
            Duration::from_millis(300)
        );
        assert_eq!(
            theme_wipe_duration(600, 1000.0, 1000.0),
            Duration::from_millis(600)
        );

        // The editor's panels slide in one after another and land as the growth ends.
        let first = MotionSpec::PANEL_STAGGER;
        let second = MotionSpec::PANEL_STAGGER * 2;
        assert_eq!(panel_settle_left(Duration::ZERO, first), 1.0);
        let mid = Duration::from_millis(120);
        assert!(panel_settle_left(mid, first) < panel_settle_left(mid, second));
        assert_eq!(panel_settle_left(MotionSpec::PAGE_GROW, second), 0.0);
    }

    #[test]
    fn entrances_built_for_a_page_being_left_draw_at_rest() {
        assert!(!entrance("a", gpui::div()).settled);
        let still = settled_entrances(|| entrance("b", gpui::div()));
        assert!(still.settled);
        assert!(!entrance("c", gpui::div()).settled);
    }
}

// ---------------------------------------------------------------------------
// Sliding selection pill
// ---------------------------------------------------------------------------
//
// A group of options (a segmented control, a sidebar list) shows which one is picked with a
// pill. When the pick changes the pill slides to the new option instead of jumping.
//
// How the parts find each other, in one frame:
// 1. `SlideThumb` is the group's first child, so it paints under every label.
// 2. The picked option holds a `SlideProbe`, which notes where that option is laid out.
// 3. `SlideCollector` is the group's last child. It hands the probe's place to the thumb.

type ProbeNote = (LayoutId, Rc<Cell<bool>>);

thread_local! {
    /// The probe laid out most recently, waiting for its group's collector.
    static LAST_SLIDE_PROBE: Cell<Option<ProbeNote>> = const { Cell::new(None) };
}

/// Most groups remembered per thumb id before the memory is cleared.
const SLIDE_CELLS_MAX: usize = 48;

/// Where one group's pill is, relative to the group's own corner.
#[derive(Clone, Copy)]
struct SlideCell {
    from: Bounds<Pixels>,
    to: Bounds<Pixels>,
    /// Set when the pick changed; the clock starts on the frame after, so a slow frame cannot
    /// swallow the slide.
    armed: bool,
    started_at: Option<Instant>,
}

type SlideState = RefCell<HashMap<(i32, i32), SlideCell>>;

fn lerp_px(a: Pixels, b: Pixels, t: f32) -> Pixels {
    a + (b - a) * t
}

fn lerp_bounds(a: Bounds<Pixels>, b: Bounds<Pixels>, t: f32) -> Bounds<Pixels> {
    Bounds {
        origin: Point {
            x: lerp_px(a.origin.x, b.origin.x, t),
            y: lerp_px(a.origin.y, b.origin.y, t),
        },
        size: Size {
            width: lerp_px(a.size.width, b.size.width, t),
            height: lerp_px(a.size.height, b.size.height, t),
        },
    }
}

fn bounds_differ(a: Bounds<Pixels>, b: Bounds<Pixels>) -> bool {
    let far = |x: Pixels, y: Pixels| f32::from(x - y).abs() > 0.5;
    far(a.origin.x, b.origin.x)
        || far(a.origin.y, b.origin.y)
        || far(a.size.width, b.size.width)
        || far(a.size.height, b.size.height)
}

/// Where the pill is at `now` for a slide that began at `started_at` (0 = at `from`, 1 = at `to`).
pub fn slide_progress(started_at: Instant, now: Instant) -> f32 {
    let t = now.saturating_duration_since(started_at).as_secs_f32()
        / MotionSpec::SELECT_SLIDE.as_secs_f32();
    EASE_OUT.sample(t.clamp(0.0, 1.0))
}

/// The pill of a group of options. `build` draws the pill at the size it is given.
pub struct SlideThumb {
    id: ElementId,
    slot: Rc<Cell<Option<LayoutId>>>,
    build: Box<dyn Fn(Size<Pixels>) -> AnyElement>,
}

/// Last child of a group with a [`SlideThumb`]. Draws nothing.
pub struct SlideCollector {
    slot: Rc<Cell<Option<LayoutId>>>,
}

/// Makes the two ends of a sliding pill. Add the thumb as the group's first child and the
/// collector as its last; the picked option holds a [`slide_probe`].
pub fn sliding_thumb(
    id: impl Into<ElementId>,
    build: impl Fn(Size<Pixels>) -> AnyElement + 'static,
) -> (SlideThumb, SlideCollector) {
    let slot = Rc::new(Cell::new(None));
    (
        SlideThumb {
            id: id.into(),
            slot: slot.clone(),
            build: Box::new(build),
        },
        SlideCollector { slot },
    )
}

/// Marks the picked option of a group. `fallback` is the still pill, drawn only when the option
/// is not inside a group with a [`SlideThumb`].
pub fn slide_probe(fallback: impl IntoElement) -> SlideProbe {
    SlideProbe {
        fallback: fallback.into_any_element(),
        claimed: Rc::new(Cell::new(false)),
    }
}

pub struct SlideProbe {
    fallback: AnyElement,
    claimed: Rc<Cell<bool>>,
}

fn fill_parent_style() -> Style {
    Style {
        position: Position::Absolute,
        inset: Edges::all(gpui::px(0.0).into()),
        ..Default::default()
    }
}

impl Element for SlideProbe {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let child = self.fallback.request_layout(window, cx);
        let layout_id = window.request_layout(fill_parent_style(), [child], cx);
        LAST_SLIDE_PROBE.with(|last| last.set(Some((layout_id, self.claimed.clone()))));
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.claimed.get() {
            self.fallback.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.claimed.get() {
            self.fallback.paint(window, cx);
        }
    }
}

impl Element for SlideCollector {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let picked = LAST_SLIDE_PROBE
            .with(|last| last.take())
            .map(|(layout_id, claimed)| {
                claimed.set(true);
                layout_id
            });
        self.slot.set(picked);
        let style = Style {
            position: Position::Absolute,
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }
}

impl Element for SlideThumb {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        // A probe left over from an option outside any group must not be taken for ours.
        LAST_SLIDE_PROBE.with(|last| last.set(None));
        (window.request_layout(fill_parent_style(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let id = id?;
        let picked = window.layout_bounds(self.slot.get()?);
        // Kept relative to the group, so moving the whole group does not count as a change.
        let target = Bounds {
            origin: picked.origin - bounds.origin,
            size: picked.size,
        };

        let state = window.with_element_state(id, |state: Option<Rc<SlideState>>, _| {
            let state = state.unwrap_or_default();
            (state.clone(), state)
        });
        let key = (
            f32::from(bounds.origin.x).round() as i32,
            f32::from(bounds.origin.y).round() as i32,
        );
        let now = now();
        let reduce_motion = motion_reduced(cx);

        let known = state.borrow().get(&key).copied();
        let mut cell = known.unwrap_or(SlideCell {
            from: target,
            to: target,
            armed: false,
            started_at: None,
        });
        let shown_at = |cell: &SlideCell| match cell.started_at {
            Some(started_at) => lerp_bounds(cell.from, cell.to, slide_progress(started_at, now)),
            None if cell.armed => cell.from,
            None => cell.to,
        };

        if cell.armed && cell.started_at.is_none() {
            cell.started_at = Some(now);
            cell.armed = false;
        }
        if bounds_differ(cell.to, target) {
            cell.from = shown_at(&cell);
            cell.to = target;
            cell.armed = true;
            cell.started_at = None;
        }
        if reduce_motion {
            cell.armed = false;
            cell.started_at = None;
        }
        if let Some(started_at) = cell.started_at
            && now.saturating_duration_since(started_at) >= MotionSpec::SELECT_SLIDE
        {
            cell.started_at = None;
        }
        let shown = shown_at(&cell);
        if cell.armed || cell.started_at.is_some() {
            window.request_animation_frame();
        }
        {
            let mut cells = state.borrow_mut();
            if cells.len() >= SLIDE_CELLS_MAX && !cells.contains_key(&key) {
                cells.clear();
            }
            cells.insert(key, cell);
        }

        let mut pill = (self.build)(shown.size);
        pill.prepaint_as_root(
            bounds.origin + shown.origin,
            shown.size.map(AvailableSpace::Definite),
            window,
            cx,
        );
        Some(pill)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        pill: &mut Option<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(pill) = pill {
            pill.paint(window, cx);
        }
    }
}

// ---------------------------------------------------------------------------
// State changes: tween and wipe
// ---------------------------------------------------------------------------
//
// A control that looks different in two states (ready or not, picked or not, open or closed)
// should travel between them, not jump. `tween` hands the eased amount to the code that builds
// the control; `wipe` uncovers a second layer over the first, edge to edge.

impl MotionSpec {
    /// A control changing tone between two states (picked, open, focused).
    pub const STATE_TONE: Duration = Duration::from_millis(180);
    /// The Start button filling up when it becomes ready, and emptying when it no longer is.
    pub const ARM_FILL: Duration = Duration::from_millis(420);
    pub const ARM_EMPTY: Duration = Duration::from_millis(240);
    /// A small item (a chip, a row, a line of words) arriving in a list.
    pub const ITEM_ENTER: Duration = Duration::from_millis(200);
    pub const ITEM_RISE_PX: f32 = 4.0;
}

/// Mixes two colors (0 = `a`, 1 = `b`). The mix runs in RGB weighted by alpha, so a fade to or
/// from a transparent color keeps its hue instead of passing through gray.
pub fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    let (from, to) = (gpui::Rgba::from(a), gpui::Rgba::from(b));
    let alpha = from.a + (to.a - from.a) * t;
    if alpha <= 0.0001 {
        return gpui::transparent_black();
    }
    let channel = |x: f32, y: f32| (x * from.a * (1.0 - t) + y * to.a * t) / alpha;
    Hsla::from(gpui::Rgba {
        r: channel(from.r, to.r),
        g: channel(from.g, to.g),
        b: channel(from.b, to.b),
        a: alpha,
    })
}

/// Number between `a` and `b` (0 = `a`, 1 = `b`).
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// One duration and curve for each direction of a state change.
type Leg = (Duration, CubicBezier);

/// Eases the value kept under `id` toward `target` and returns where it is now. The first time
/// an element is seen it starts at `start` (or already at `target` when `start` is `None`).
/// Asks for another frame only while the value moves.
fn glide_state(
    id: Option<&GlobalElementId>,
    target: f32,
    start: Option<f32>,
    rise: Leg,
    fall: Leg,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let Some(id) = id else { return target };
    let reduce_motion = motion_reduced(cx);
    let now = now();
    let (value, running) = window.with_element_state(id, |state: Option<AnimatedFloat>, _| {
        let mut anim =
            state.unwrap_or_else(|| AnimatedFloat::settled(start.unwrap_or(target), rise.0));
        let (duration, curve) = if target >= anim.target() { rise } else { fall };
        anim.animate_to_with_curve(target, duration, curve, now, reduce_motion);
        let (value, running) = anim.value_at(now, reduce_motion);
        if !running {
            anim.snap(target);
        }
        ((value, running), anim)
    });
    if running {
        window.request_animation_frame();
    }
    value
}

/// Builds its content from a value that eases toward `target`. Use it where a control has two
/// looks: pass `1.0` or `0.0` for the state and mix colors, sizes or opacity with the value the
/// builder receives. It adds no box of its own: the content is laid out in its place.
pub struct Tween {
    id: ElementId,
    target: f32,
    start: Option<f32>,
    rise: Leg,
    fall: Leg,
    build: Option<Box<dyn FnOnce(f32) -> AnyElement>>,
}

/// A state change eased over `STATE_TONE`. `build` gets the eased value.
pub fn tween<E: IntoElement>(
    id: impl Into<ElementId>,
    target: f32,
    build: impl FnOnce(f32) -> E + 'static,
) -> Tween {
    Tween {
        id: id.into(),
        target,
        start: None,
        rise: (MotionSpec::STATE_TONE, EASE_OUT),
        fall: (MotionSpec::STATE_TONE, EASE_OUT),
        build: Some(Box::new(move |t| build(t).into_any_element())),
    }
}

/// A tween for an on/off state: `1.0` when `on`, `0.0` when not.
pub fn tween_on<E: IntoElement>(
    id: impl Into<ElementId>,
    on: bool,
    build: impl FnOnce(f32) -> E + 'static,
) -> Tween {
    tween(id, if on { 1.0 } else { 0.0 }, build)
}

impl Tween {
    /// One duration for both directions.
    pub fn duration(mut self, duration: Duration) -> Self {
        self.rise.0 = duration;
        self.fall.0 = duration;
        self
    }

    /// A duration for the value going up and another for it coming down.
    pub fn durations(mut self, rise: Duration, fall: Duration) -> Self {
        self.rise.0 = rise;
        self.fall.0 = fall;
        self
    }

    /// Where the value starts the first time the element is on screen, so new content can
    /// ease in (for example `from(0.0)` with a target of `1.0`).
    pub fn from(mut self, start: f32) -> Self {
        self.start = Some(start);
        self
    }
}

impl Element for Tween {
    type RequestLayoutState = AnyElement;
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
        let value = glide_state(
            global_id,
            self.target,
            self.start,
            self.rise,
            self.fall,
            window,
            cx,
        );
        let build = self.build.take().expect("laid out once");
        let mut element = build(value);
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Both looks of a control, built for one frame of a wipe: the look underneath and the look
/// that is uncovered over it.
type WipeLayers = (AnyElement, AnyElement);

/// Uncovers one look of a control over another, left edge to right edge, like a film wipe: the
/// words and marks change color exactly where the edge passes. It fills its parent, so add it as
/// a child of the control and make both layers fill it too.
pub struct Wipe {
    id: ElementId,
    shown: bool,
    enter: Duration,
    exit: Duration,
    build: Option<Box<dyn FnOnce(f32) -> WipeLayers>>,
}

/// A wipe that covers the control when `shown`. `build` gets the eased amount (0 = only the
/// first layer, 1 = only the second) and returns `(under, over)`.
pub fn wipe<A: IntoElement, B: IntoElement>(
    id: impl Into<ElementId>,
    shown: bool,
    build: impl FnOnce(f32) -> (A, B) + 'static,
) -> Wipe {
    Wipe {
        id: id.into(),
        shown,
        enter: MotionSpec::ARM_FILL,
        exit: MotionSpec::ARM_EMPTY,
        build: Some(Box::new(move |t| {
            let (under, over) = build(t);
            (under.into_any_element(), over.into_any_element())
        })),
    }
}

/// The part of `bounds` a wipe has uncovered at `amount` (0 = nothing, 1 = all of it).
pub fn wipe_bounds(bounds: Bounds<Pixels>, amount: f32) -> Bounds<Pixels> {
    Bounds {
        origin: bounds.origin,
        size: Size {
            width: bounds.size.width * amount.clamp(0.0, 1.0),
            height: bounds.size.height,
        },
    }
}

impl Element for Wipe {
    /// The eased amount, and the layers that are on screen at that amount.
    type RequestLayoutState = (f32, Option<AnyElement>, Option<AnyElement>);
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
        let amount = glide_state(
            global_id,
            if self.shown { 1.0 } else { 0.0 },
            None,
            (self.enter, EASE_OUT),
            (self.exit, EASE_IN),
            window,
            cx,
        );
        let build = self.build.take().expect("laid out once");
        let (under, over) = build(amount);
        // A layer that is fully covered, or not uncovered yet, is left out of the frame.
        let mut under = (amount < 0.999).then_some(under);
        let mut over = (amount > 0.001).then_some(over);
        let children: Vec<LayoutId> = [under.as_mut(), over.as_mut()]
            .into_iter()
            .flatten()
            .map(|layer| layer.request_layout(window, cx))
            .collect();
        let layout_id = window.request_layout(fill_parent_style(), children, cx);
        (layout_id, (amount, under, over))
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        (_, under, over): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        for layer in [under, over].into_iter().flatten() {
            layer.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (amount, under, over): &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(under) = under {
            under.paint(window, cx);
        }
        if let Some(over) = over {
            let mask = gpui::ContentMask {
                bounds: wipe_bounds(bounds, *amount),
            };
            window.with_content_mask(Some(mask), |window| over.paint(window, cx));
        }
    }
}

/// Content that eases in when `shown` turns on and eases out when it turns off. `build` gets
/// the eased amount (0 = gone, 1 = fully there) and is not called once the content is gone, so
/// the content must still be buildable while it leaves.
pub fn presence<E: IntoElement>(
    id: impl Into<ElementId>,
    shown: bool,
    build: impl FnOnce(f32) -> E + 'static,
) -> Tween {
    let mut tween = tween_on(id, shown, move |t| {
        if t <= 0.001 {
            // Out of the flow, so a parent's flex gap does not count the gone content.
            gpui::Styled::absolute(gpui::div()).into_any_element()
        } else {
            build(t).into_any_element()
        }
    })
    .durations(MotionSpec::ITEM_ENTER, MotionSpec::POP_LEAVE);
    tween.fall.1 = EASE_IN;
    tween
}

/// Like `presence`, but the room the content takes in its row grows and shrinks with it, so
/// neighbors slide aside instead of jumping when it comes or goes. For pills and buttons in a row.
pub fn presence_w<E: IntoElement>(
    id: impl Into<ElementId>,
    shown: bool,
    build: impl FnOnce(f32) -> E + 'static,
) -> Tween {
    presence(id, shown, move |t| {
        ease_size("presence-size", SizeAxis::Width, t, build(t))
    })
}

/// Like `presence`, but the content's height grows and shrinks with it, so what sits below
/// slides instead of jumping. For cards, rows and sections in a column.
pub fn presence_h<E: IntoElement>(
    id: impl Into<ElementId>,
    shown: bool,
    build: impl FnOnce(f32) -> E + 'static,
) -> Tween {
    presence(id, shown, move |t| {
        ease_size("presence-size", SizeAxis::Height, t, build(t))
    })
}

/// Like `presence_keep`, with the content's height eased (see `presence_h`).
pub fn presence_keep_h<T: Clone + 'static, E: IntoElement>(
    id: impl Into<ElementId>,
    value: Option<T>,
    build: impl FnOnce(T, f32) -> E + 'static,
) -> PresenceKeep<T> {
    presence_keep(id, value, move |value, t| {
        ease_size("presence-size", SizeAxis::Height, t, build(value, t))
    })
}

/// Which side of a box `ease_size` scales.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SizeAxis {
    Width,
    Height,
}

/// Content whose box takes `amount` (0 to 1) of its natural width or height, clipped to it. At
/// 1 the content is laid out as usual; below 1 the box uses the size measured on earlier frames,
/// so the content itself never squeezes or rewraps while the box eases.
pub struct EaseSize {
    id: ElementId,
    axis: SizeAxis,
    amount: f32,
    child: Option<AnyElement>,
    probe: Rc<Cell<Option<Size<Pixels>>>>,
}

/// A box that eases its width or height with `amount` (see `EaseSize`).
pub fn ease_size(
    id: impl Into<ElementId>,
    axis: SizeAxis,
    amount: f32,
    child: impl IntoElement,
) -> EaseSize {
    EaseSize {
        id: id.into(),
        axis,
        amount: amount.clamp(0.0, 1.0),
        child: Some(child.into_any_element()),
        probe: Rc::new(Cell::new(None)),
    }
}

/// The box `ease_size` gives content of `natural` size at `amount`: the eased side scaled, the
/// other side as measured.
pub fn eased_box(natural: Size<Pixels>, axis: SizeAxis, amount: f32) -> Size<Pixels> {
    let amount = amount.clamp(0.0, 1.0);
    match axis {
        SizeAxis::Width => Size {
            width: natural.width * amount,
            height: natural.height,
        },
        SizeAxis::Height => Size {
            width: natural.width,
            height: natural.height * amount,
        },
    }
}

impl Element for EaseSize {
    type RequestLayoutState = AnyElement;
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
        use gpui::{ParentElement, Styled};

        let natural = global_id.and_then(|id| {
            window.with_element_state(id, |state: Option<Option<Size<Pixels>>>, _| {
                let natural = state.flatten();
                (natural, natural)
            })
        });
        let child = self.child.take().expect("laid out once");
        let probe = self.probe.clone();
        let measure = gpui::canvas(
            move |bounds, _, _| probe.set(Some(bounds.size)),
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let at_rest = self.amount >= 0.999;
        let mut element = match (at_rest, self.axis) {
            // Settled: the content takes its own room; only measure it.
            (true, _) => gpui::div().relative().child(child).child(measure),
            (false, SizeAxis::Width) => {
                let size = eased_box(natural.unwrap_or_default(), SizeAxis::Width, self.amount);
                gpui::div()
                    .relative()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .w(size.width)
                    .h(size.height)
                    .child(
                        gpui::div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .whitespace_nowrap()
                            .child(child)
                            .child(measure),
                    )
            }
            (false, SizeAxis::Height) => {
                let natural_h = natural.map_or(gpui::px(0.0), |n| n.height);
                gpui::div()
                    .relative()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .h(natural_h * self.amount)
                    .child(
                        gpui::div()
                            .relative()
                            .flex_shrink_0()
                            .child(child)
                            .child(measure),
                    )
            }
        }
        .into_any_element();
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        element.prepaint(window, cx);
        if let (Some(id), Some(measured)) = (global_id, self.probe.get()) {
            window.with_element_state(id, |_: Option<Option<Size<Pixels>>>, _| {
                ((), Some(measured))
            });
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Words that cross-fade when they change: the old words lift away while the new ones settle
/// in. Text style comes from the parent. The first words shown do not animate.
pub struct TextSwap {
    id: ElementId,
    text: gpui::SharedString,
    spoken: bool,
}

/// A label whose words change with state (a count, a status, a name).
pub fn text_swap(id: impl Into<ElementId>, text: impl Into<gpui::SharedString>) -> TextSwap {
    TextSwap {
        id: id.into(),
        text: text.into(),
        spoken: false,
    }
}

impl TextSwap {
    /// A screen reader reads the words too. Not for words inside a button that has a name.
    pub fn spoken(mut self) -> Self {
        self.spoken = true;
        self
    }
}

/// The words on screen, the words they replaced, and when the change began.
#[derive(Clone)]
struct TextSwapState {
    shown: gpui::SharedString,
    previous: Option<gpui::SharedString>,
    started_at: Option<Instant>,
}

impl MotionSpec {
    /// Words replacing other words in a label.
    pub const TEXT_SWAP: Duration = Duration::from_millis(420);
    pub const TEXT_SWAP_PX: f32 = 5.0;
}

/// How wide `text` is in the text style it is laid out in (the parent's).
fn words_width(text: &gpui::SharedString, window: &mut Window) -> Pixels {
    let style = window.text_style();
    let size = style.font_size.to_pixels(window.rem_size());
    let run = style.to_run(text.len());
    window
        .text_system()
        .shape_line(text.replace('\n', " ").into(), size, &[run], None)
        .width
}

/// How far a text swap is at `now` (0 = old words, 1 = new words), and whether it still runs.
pub fn text_swap_progress(started_at: Instant, now: Instant) -> (f32, bool) {
    let elapsed = now.saturating_duration_since(started_at);
    if elapsed >= MotionSpec::TEXT_SWAP {
        return (1.0, false);
    }
    let raw = elapsed.as_secs_f32() / MotionSpec::TEXT_SWAP.as_secs_f32();
    (EASE_OUT.sample(raw), true)
}

/// Opacity and vertical offset for a non-overlapping two-phase text swap:
/// - Exit phase (`0.0..=0.45`): old words fade out and drift up `-4px`.
/// - Enter phase (`0.45..=1.0`): new words fade in and settle from `+4px`.
///
/// Returns `(old_alpha, old_y, new_alpha, new_y)`. Old and new are never visible together.
pub fn text_swap_phases(progress: f32) -> (f32, f32, f32, f32) {
    let p = progress.clamp(0.0, 1.0);
    let split = 0.45;
    if p < split {
        let t = (p / split).clamp(0.0, 1.0);
        (1.0 - t, -4.0 * t, 0.0, 4.0)
    } else {
        let t = ((p - split) / (1.0 - split)).clamp(0.0, 1.0);
        (0.0, -4.0, t, 4.0 * (1.0 - t))
    }
}

impl Element for TextSwap {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn a11y_role(&self) -> Option<gpui::Role> {
        self.spoken.then_some(gpui::Role::Label)
    }

    fn write_a11y_info(&self, node: &mut gpui::accesskit::Node) {
        node.set_value(self.text.to_string());
    }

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
        use gpui::{ParentElement, Styled};

        let reduce_motion = motion_reduced(cx);
        let text = self.text.clone();
        let (previous, progress) = match global_id {
            Some(global_id) => {
                window.with_element_state(global_id, |state: Option<TextSwapState>, window| {
                    let now = now();
                    let mut state = state.unwrap_or_else(|| TextSwapState {
                        shown: text.clone(),
                        previous: None,
                        started_at: None,
                    });
                    if state.shown != text {
                        state.previous = Some(std::mem::replace(&mut state.shown, text.clone()));
                        state.started_at = (!reduce_motion).then_some(now);
                    }
                    let progress = match state.started_at {
                        Some(started_at) => {
                            let (progress, running) = text_swap_progress(started_at, now);
                            if running {
                                window.request_animation_frame();
                            } else {
                                state.started_at = None;
                            }
                            progress
                        }
                        None => 1.0,
                    };
                    if state.started_at.is_none() {
                        state.previous = None;
                    }
                    ((state.previous.clone(), progress), state)
                })
            }
            None => (None, 1.0),
        };

        let mut label = gpui::div().relative().whitespace_nowrap().overflow_hidden();
        label = match previous {
            Some(previous) if progress < 1.0 => {
                let (old_alpha, old_y, new_alpha, new_y) = text_swap_phases(progress);
                // The label's width glides from the old words' to the new words', so what sits
                // beside it slides instead of jumping.
                let mut el = label.w(lerp_px(
                    words_width(&previous, window),
                    words_width(&text, window),
                    progress,
                ));
                if old_alpha > 0.001 {
                    el = el.child(
                        gpui::div()
                            .absolute()
                            .left_0()
                            .top(gpui::px(old_y))
                            .opacity(old_alpha)
                            .child(previous),
                    );
                }
                el.child(
                    gpui::div()
                        .relative()
                        .top(gpui::px(new_y))
                        .opacity(new_alpha)
                        .child(text),
                )
            }
            _ => label.child(text),
        };
        let mut element = label.into_any_element();
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Builds its content from how far the pointer's hover over that content has eased in
/// (0 = away, 1 = over it). Use it for parts that show only under the pointer, such as a card's
/// buttons. It adds no box of its own. The value follows the pointer one frame behind.
pub struct HoverTween {
    id: ElementId,
    build: Option<Box<dyn FnOnce(f32) -> AnyElement>>,
}

/// Content that reacts to the pointer being over it. `build` gets the eased hover amount.
pub fn hover_tween<E: IntoElement>(
    id: impl Into<ElementId>,
    build: impl FnOnce(f32) -> E + 'static,
) -> HoverTween {
    HoverTween {
        id: id.into(),
        build: Some(Box::new(move |t| build(t).into_any_element())),
    }
}

/// The eased hover amount of one `HoverTween` and whether the pointer was over it last frame.
#[derive(Clone, Copy)]
struct HoverTweenState {
    amount: AnimatedFloat,
    hovered: bool,
}

impl Element for HoverTween {
    type RequestLayoutState = AnyElement;
    type PrepaintState = Hitbox;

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
        let reduce_motion = motion_reduced(cx);
        let value = match global_id {
            Some(global_id) => {
                window.with_element_state(global_id, |state: Option<HoverTweenState>, window| {
                    let now = now();
                    let mut state = state.unwrap_or(HoverTweenState {
                        amount: AnimatedFloat::settled(0.0, MotionSpec::HOVER_IN),
                        hovered: false,
                    });
                    let (target, duration) = if state.hovered {
                        (1.0, MotionSpec::HOVER_IN)
                    } else {
                        (0.0, MotionSpec::HOVER_OUT)
                    };
                    state
                        .amount
                        .animate_to_with_duration(target, duration, now, reduce_motion);
                    let (value, running) = state.amount.value_at(now, reduce_motion);
                    if running {
                        window.request_animation_frame();
                    } else {
                        state.amount.snap(target);
                    }
                    (value, state)
                })
            }
            None => 0.0,
        };
        let build = self.build.take().expect("laid out once");
        let mut element = build(value);
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        element.prepaint(window, cx);
        hitbox
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
        let Some(global_id) = global_id else { return };
        let hovered = hitbox.is_hovered(window);
        let changed = window.with_element_state(global_id, |state: Option<HoverTweenState>, _| {
            let mut state = state.unwrap_or(HoverTweenState {
                amount: AnimatedFloat::settled(0.0, MotionSpec::HOVER_IN),
                hovered: false,
            });
            let changed = state.hovered != hovered;
            state.hovered = hovered;
            (changed, state)
        });
        let view = window.current_view();
        if changed {
            cx.notify(view);
        }
        let hitbox = hitbox.clone();
        window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture && hitbox.is_hovered(window) != hovered {
                cx.notify(view);
            }
        });
    }
}

#[cfg(test)]
mod state_change_tests {
    use super::*;

    #[test]
    fn mix_keeps_the_hue_when_fading_from_transparent() {
        let white = gpui::hsla(0.0, 0.0, 1.0, 1.0);
        let half = gpui::Rgba::from(mix(gpui::transparent_black(), white, 0.5));
        assert!((half.a - 0.5).abs() < 0.01);
        assert!(half.r > 0.99 && half.g > 0.99 && half.b > 0.99);
        assert_eq!(mix(white, gpui::transparent_black(), 0.0), white);
    }

    #[test]
    fn wipe_uncovers_from_the_left_edge() {
        let bounds = Bounds {
            origin: gpui::point(gpui::px(20.0), gpui::px(8.0)),
            size: gpui::size(gpui::px(100.0), gpui::px(60.0)),
        };
        let half = wipe_bounds(bounds, 0.5);
        assert_eq!(half.origin, bounds.origin);
        assert_eq!(half.size.width, gpui::px(50.0));
        assert_eq!(half.size.height, bounds.size.height);
        assert_eq!(wipe_bounds(bounds, 2.0), bounds);
    }

    #[test]
    fn text_swap_runs_once_and_ends() {
        let start = now();
        assert_eq!(text_swap_progress(start, start), (0.0, true));
        let (mid, running) = text_swap_progress(start, start + MotionSpec::TEXT_SWAP / 2);
        assert!(running && mid > 0.5 && mid < 1.0);
        assert_eq!(
            text_swap_progress(start, start + MotionSpec::TEXT_SWAP),
            (1.0, false)
        );
        // Old and new text are never simultaneously visible at any progress point.
        for step in 0..=100 {
            let p = step as f32 / 100.0;
            let (old_alpha, _, new_alpha, _) = text_swap_phases(p);
            assert!(
                !(old_alpha > 0.01 && new_alpha > 0.01),
                "overlapping text at p={p}: old={old_alpha}, new={new_alpha}"
            );
        }
    }

    #[test]
    fn mix_shadows_blends_matching_lists_and_ends_on_each_list() {
        let shadow = |alpha: f32, blur: f32| gpui::BoxShadow {
            color: gpui::hsla(0.0, 0.0, 0.0, alpha),
            offset: gpui::point(gpui::px(0.0), gpui::px(blur)),
            blur_radius: gpui::px(blur),
            spread_radius: gpui::px(0.0),
            inset: false,
        };
        let (a, b) = (vec![shadow(0.2, 4.0)], vec![shadow(0.6, 12.0)]);
        let half = mix_shadows(&a, &b, 0.5);
        assert_eq!(half[0].blur_radius, gpui::px(8.0));
        assert!((half[0].color.a - 0.4).abs() < 0.01);
        assert_eq!(mix_shadows(&a, &b, 0.0), a);
        assert_eq!(mix_shadows(&a, &b, 1.0), b);
        // Lists of different lengths fade one out while the other fades in.
        assert_eq!(mix_shadows(&a, &[], 0.5).len(), 1);
        assert!(mix_shadows(&a, &[], 1.0).is_empty());
    }
}

/// Shadows between two lists (0 = `a`, 1 = `b`). Matching lists blend each shadow; otherwise
/// the first list fades out and the second fades in.
pub fn mix_shadows(a: &[gpui::BoxShadow], b: &[gpui::BoxShadow], t: f32) -> Vec<gpui::BoxShadow> {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return a.to_vec();
    }
    if t >= 1.0 {
        return b.to_vec();
    }
    if a.len() == b.len() {
        return a
            .iter()
            .zip(b)
            .map(|(x, y)| gpui::BoxShadow {
                color: mix(x.color, y.color, t),
                offset: gpui::point(
                    gpui::px(lerp(f32::from(x.offset.x), f32::from(y.offset.x), t)),
                    gpui::px(lerp(f32::from(x.offset.y), f32::from(y.offset.y), t)),
                ),
                blur_radius: gpui::px(lerp(f32::from(x.blur_radius), f32::from(y.blur_radius), t)),
                spread_radius: gpui::px(lerp(
                    f32::from(x.spread_radius),
                    f32::from(y.spread_radius),
                    t,
                )),
                inset: y.inset,
            })
            .collect();
    }
    let fade = |list: &[gpui::BoxShadow], k: f32| {
        list.iter()
            .map(|s| gpui::BoxShadow {
                color: s.color.opacity(k),
                ..s.clone()
            })
            .collect::<Vec<_>>()
    };
    let mut out = fade(a, 1.0 - t);
    out.extend(fade(b, t));
    out
}

/// Content that cross-fades when its `key` changes (a tone, a theme, a status). `build` gets the
/// previous key while the fade runs, the current key, and the eased amount (0 = previous look,
/// 1 = current look). It adds no box of its own. The first key shown does not animate.
pub struct KeyFade<K> {
    id: ElementId,
    key: K,
    duration: Duration,
    build: Option<KeyFadeBuild<K>>,
}

/// Builds a `KeyFade` from the previous key, the current key and the eased amount.
type KeyFadeBuild<K> = Box<dyn FnOnce(Option<K>, K, f32) -> AnyElement>;

/// A cross-fade over `STATE_TONE` each time `key` changes.
pub fn key_fade<K: Clone + PartialEq + 'static, E: IntoElement>(
    id: impl Into<ElementId>,
    key: K,
    build: impl FnOnce(Option<K>, K, f32) -> E + 'static,
) -> KeyFade<K> {
    KeyFade {
        id: id.into(),
        key,
        duration: MotionSpec::STATE_TONE,
        build: Some(Box::new(move |previous, key, t| {
            build(previous, key, t).into_any_element()
        })),
    }
}

impl<K> KeyFade<K> {
    pub fn duration(mut self, duration: Duration) -> Self {
        self.duration = duration;
        self
    }
}

/// The key on screen, the key it replaced, and when the change began.
#[derive(Clone)]
struct KeyFadeState<K> {
    shown: K,
    previous: Option<K>,
    started_at: Option<Instant>,
}

/// How far a fade of `duration` is at `now` (0 = start, 1 = done), and whether it still runs.
pub fn fade_progress(started_at: Instant, now: Instant, duration: Duration) -> (f32, bool) {
    let elapsed = now.saturating_duration_since(started_at);
    if elapsed >= duration || duration.is_zero() {
        return (1.0, false);
    }
    (
        EASE_OUT.sample(elapsed.as_secs_f32() / duration.as_secs_f32()),
        true,
    )
}

impl<K: Clone + PartialEq + 'static> Element for KeyFade<K> {
    type RequestLayoutState = AnyElement;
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
        let reduce_motion = motion_reduced(cx);
        let key = self.key.clone();
        let duration = self.duration;
        let (previous, progress) = match global_id {
            Some(global_id) => {
                window.with_element_state(global_id, |state: Option<KeyFadeState<K>>, window| {
                    let now = now();
                    let mut state = state.unwrap_or_else(|| KeyFadeState {
                        shown: key.clone(),
                        previous: None,
                        started_at: None,
                    });
                    if state.shown != key {
                        state.previous = Some(std::mem::replace(&mut state.shown, key.clone()));
                        state.started_at = (!reduce_motion).then_some(now);
                    }
                    let progress = match state.started_at {
                        Some(started_at) => {
                            let (progress, running) = fade_progress(started_at, now, duration);
                            if running {
                                window.request_animation_frame();
                            } else {
                                state.started_at = None;
                            }
                            progress
                        }
                        None => 1.0,
                    };
                    if state.started_at.is_none() {
                        state.previous = None;
                    }
                    ((state.previous.clone(), progress), state)
                })
            }
            None => (None, 1.0),
        };
        let build = self.build.take().expect("laid out once");
        let mut element = build(previous, key, progress);
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

#[cfg(test)]
mod key_fade_tests {
    use super::*;

    #[test]
    fn fade_progress_runs_for_its_duration() {
        let start = now();
        let d = Duration::from_millis(180);
        assert_eq!(fade_progress(start, start, d), (0.0, true));
        assert_eq!(fade_progress(start, start + d, d), (1.0, false));
        assert_eq!(fade_progress(start, start, Duration::ZERO), (1.0, false));
    }
}

/// Content shown while `value` is `Some`, eased in and out like `presence`. While it leaves,
/// `build` gets the last value it was shown with, so it keeps its words as it fades away.
pub struct PresenceKeep<T> {
    id: ElementId,
    value: Option<T>,
    enter: Duration,
    exit: Duration,
    build: Option<Box<dyn FnOnce(T, f32) -> AnyElement>>,
}

/// A `presence` for content whose data is gone once it is hidden (a caption, a progress dock).
pub fn presence_keep<T: Clone + 'static, E: IntoElement>(
    id: impl Into<ElementId>,
    value: Option<T>,
    build: impl FnOnce(T, f32) -> E + 'static,
) -> PresenceKeep<T> {
    PresenceKeep {
        id: id.into(),
        value,
        enter: MotionSpec::ITEM_ENTER,
        exit: MotionSpec::POP_LEAVE,
        build: Some(Box::new(move |value, t| build(value, t).into_any_element())),
    }
}

impl<T> PresenceKeep<T> {
    /// Sets the enter and exit durations used by the inner `presence`.
    pub fn durations(mut self, enter: Duration, exit: Duration) -> Self {
        self.enter = enter;
        self.exit = exit;
        self
    }
}

impl<T: Clone + 'static> Element for PresenceKeep<T> {
    type RequestLayoutState = AnyElement;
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
        let current = self.value.take();
        let shown = current.is_some();
        // The value to draw: the current one, or the last one while the content leaves.
        // Content that arrives after the first frame eases in from nothing.
        let (kept, seen_before) = match global_id {
            Some(global_id) => {
                window.with_element_state(global_id, |last: Option<Option<T>>, _| {
                    let seen_before = last.is_some();
                    let kept = current.or(last.flatten());
                    ((kept.clone(), seen_before), kept)
                })
            }
            None => (current, false),
        };
        let build = self.build.take().expect("laid out once");
        let start = if seen_before { 0.0 } else { 1.0 };
        let mut element = match kept {
            Some(value) => presence("keep", shown, move |t| build(value, t))
                .durations(self.enter, self.exit)
                .from(start)
                .into_any_element(),
            None => gpui::Styled::absolute(gpui::div()).into_any_element(),
        };
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

// ---------------------------------------------------------------------------
// Screen-to-screen motion: a page that grows out of the thing that opened it
// ---------------------------------------------------------------------------
//
// GPUI cannot scale a tree of elements, so a page "grows" by showing itself through a window
// that widens from the opener's rectangle (a pill, a card's picture, a menu row) to the page's
// own bounds. The page itself stays still and keeps its size, so nothing warps; only the edge of
// what is visible moves.

impl MotionSpec {
    /// A video's editor opening out of the card or menu row that was picked.
    pub const PAGE_GROW: Duration = Self::TRAVEL;
    /// A menu unfolding from the corner of the control that opened it.
    pub const MENU_UNFOLD: Duration = Duration::from_millis(170);
    /// The editor's panels sliding in from their edges as it grows, one after another.
    pub const PANEL_STAGGER: Duration = Self::STAGGER;
    /// How much of a menu shows on its first frame (it unfolds from there).
    pub const MENU_UNFOLD_FROM: f32 = 0.82;
    /// Cards of a grid arriving one after another: per row, per column, longest wait.
    pub const CARD_ROW_STEP: Duration = Duration::from_millis(45);
    pub const CARD_COL_STEP: Duration = Duration::from_millis(30);
    pub const CARD_WAIT_MAX: Duration = Duration::from_millis(240);
    pub const CARD_ENTER: Duration = Duration::from_millis(300);
    pub const CARD_RISE_PX: f32 = 12.0;
}

/// Standard ease-in-out curve (`cubic-bezier(0.4, 0.0, 0.2, 1.0)`): for a page folding back
/// into where it came from, so it neither lurches away nor slams into place.
pub const EASE_IN_OUT: CubicBezier = CubicBezier::new(0.4, 0.0, 0.2, 1.0);

/// How long a grid card waits before it arrives: rows first, then columns, top left first.
pub fn card_wait(row: usize, col: usize) -> Duration {
    (MotionSpec::CARD_ROW_STEP * row as u32 + MotionSpec::CARD_COL_STEP * col as u32)
        .min(MotionSpec::CARD_WAIT_MAX)
}

/// How far a panel still has to travel into place (1 = all the way, 0 = in place) when it
/// starts `wait` after a page began to grow and lands with it at `PAGE_GROW`.
pub fn panel_settle_left(elapsed: Duration, wait: Duration) -> f32 {
    let run = MotionSpec::PAGE_GROW
        .saturating_sub(wait)
        .as_secs_f32()
        .max(0.001);
    let t = elapsed.saturating_sub(wait).as_secs_f32() / run;
    1.0 - EASE_TRAVEL.sample(t.clamp(0.0, 1.0))
}

/// The visible window of a growing page at `t` (0 = the opener's rectangle, 1 = the page).
pub fn grow_window(from: Bounds<Pixels>, to: Bounds<Pixels>, t: f32) -> Bounds<Pixels> {
    lerp_bounds(from, to, t.clamp(0.0, 1.0))
}

/// The theme switch's curve: the new theme opens as a circle from the pressed button.
pub const THEME_WIPE_EASE: CubicBezier = CubicBezier::new(0.4, 0.2, 0.4, 1.0);

/// How far the theme circle must grow from `origin` to cover a `size` window.
pub fn theme_wipe_reach(size: Size<Pixels>, origin: Point<Pixels>) -> f32 {
    let (w, h) = (f32::from(size.width), f32::from(size.height));
    let (x, y) = (f32::from(origin.x), f32::from(origin.y));
    x.max(w - x).hypot(y.max(h - y))
}

/// The parts of a `size` window outside a circle of `radius` around `origin`, as rectangles:
/// one above the circle, one below, and a left and a right piece for every `band` tall row
/// the circle crosses. The old theme's picture is drawn only there while the new one opens.
pub fn theme_wipe_bands(
    size: Size<Pixels>,
    origin: Point<Pixels>,
    radius: f32,
    band: f32,
) -> Vec<Bounds<Pixels>> {
    let (w, h) = (f32::from(size.width), f32::from(size.height));
    let (cx, cy) = (f32::from(origin.x), f32::from(origin.y));
    let band = band.max(0.25);
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| Bounds {
        origin: gpui::point(gpui::px(x0), gpui::px(y0)),
        size: gpui::size(gpui::px(x1 - x0), gpui::px(y1 - y0)),
    };
    let top = (cy - radius).clamp(0.0, h);
    let bottom = (cy + radius).clamp(0.0, h);
    let mut out = Vec::new();
    if top > 0.0 {
        out.push(rect(0.0, 0.0, w, top));
    }
    let mut y0 = top;
    while y0 < bottom {
        let y1 = (y0 + band).min(bottom);
        // The circle's narrowest width in this row, so no row shows the new theme too early.
        let dy = (y0 - cy).abs().max((y1 - cy).abs());
        let half = (radius * radius - dy * dy).max(0.0).sqrt();
        let (left, right) = ((cx - half).clamp(0.0, w), (cx + half).clamp(0.0, w));
        if left > 0.0 {
            out.push(rect(0.0, y0, left, y1));
        }
        if right < w {
            out.push(rect(right, y0, w, y1));
        }
        y0 = y1;
    }
    if bottom < h {
        out.push(rect(0.0, bottom, w, h));
    }
    out
}

/// The parts of a `size` window strictly inside a circle of `radius` around `origin`, as
/// horizontal `band`-tall slices. Uses the same conservative `dy` as [`theme_wipe_bands`] so
/// inner and outer bands never overlap.
pub fn theme_wipe_inner_bands(
    size: Size<Pixels>,
    origin: Point<Pixels>,
    radius: f32,
    band: f32,
) -> Vec<Bounds<Pixels>> {
    let (w, h) = (f32::from(size.width), f32::from(size.height));
    let (cx, cy) = (f32::from(origin.x), f32::from(origin.y));
    if radius <= 0.0 || w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let band = band.max(0.25);
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| Bounds {
        origin: gpui::point(gpui::px(x0), gpui::px(y0)),
        size: gpui::size(gpui::px(x1 - x0), gpui::px(y1 - y0)),
    };
    let top = (cy - radius).clamp(0.0, h);
    let bottom = (cy + radius).clamp(0.0, h);
    let mut out = Vec::new();
    let mut y0 = top;
    while y0 < bottom {
        let y1 = (y0 + band).min(bottom);
        let dy = (y0 - cy).abs().max((y1 - cy).abs());
        let half = (radius * radius - dy * dy).max(0.0).sqrt();
        let (left, right) = ((cx - half).clamp(0.0, w), (cx + half).clamp(0.0, w));
        if right > left {
            out.push(rect(left, y0, right, y1));
        }
        y0 = y1;
    }
    out
}

/// Eased radius for a theme wipe moving from `start` to `target` at normalized time `t`.
pub fn theme_wipe_radius(start: f32, target: f32, t: f32) -> f32 {
    start + (target - start) * THEME_WIPE_EASE.sample(t.clamp(0.0, 1.0))
}

/// Duration proportional to remaining wipe distance so reversals feel snappy.
pub fn theme_wipe_duration(base_ms: u64, distance: f32, reach: f32) -> Duration {
    let frac = (distance / reach.max(1.0)).clamp(0.15, 1.0) as f64;
    Duration::from_millis((base_ms as f64 * frac).round() as u64)
}

/// `bounds` grown by `by` on every side.
fn dilate(bounds: Bounds<Pixels>, by: f32) -> Bounds<Pixels> {
    Bounds {
        origin: Point {
            x: bounds.origin.x - gpui::px(by),
            y: bounds.origin.y - gpui::px(by),
        },
        size: Size {
            width: bounds.size.width + gpui::px(by * 2.0),
            height: bounds.size.height + gpui::px(by * 2.0),
        },
    }
}

/// Most places `remember_place` keeps; past it the memory starts over.
const PLACES_MAX: usize = 128;

thread_local! {
    /// Where each `remember_place` element was drawn last, in window coordinates, and in which
    /// drawn frame.
    static PLACES: RefCell<HashMap<String, (Bounds<Pixels>, u64)>> =
        RefCell::new(HashMap::new());
    /// Counts drawn frames (`next_place_frame`), so an old place is told from a current one.
    static PLACE_FRAME: Cell<u64> = const { Cell::new(0) };
    /// Places whose picture or words are in the air right now, with the opacity of what is
    /// there (`hide_places`).
    static AWAY: RefCell<Vec<(String, f32)>> = const { RefCell::new(Vec::new()) };
}

/// The `remember_place` key of the first thing the person said in the side panel: a new video's
/// prompt flies there from Home.
pub const FIRST_BUBBLE_PLACE: &str = "first-bubble";

/// Counts one drawn frame. The workspace calls it at the start of each draw.
pub fn next_place_frame() {
    PLACE_FRAME.with(|frame| frame.set(frame.get() + 1));
}

/// Where the `remember_place` element for `key` is on screen: drawn in this frame or the last
/// one. `None` when it was drawn on a page that is gone, or never.
pub fn place_on_screen(key: &str) -> Option<Bounds<Pixels>> {
    let frame = PLACE_FRAME.with(Cell::get);
    PLACES.with(|places| {
        let places = places.borrow();
        let (bounds, drawn) = places.get(key)?;
        (drawn + 1 >= frame).then_some(*bounds)
    })
}

/// The places that are empty or half shown in this frame, because what belongs there is still in
/// the air, each with its opacity. Replaces the ones named before.
pub fn hide_places(places: Vec<(String, f32)>) {
    AWAY.with(|away| *away.borrow_mut() = places);
}

/// The opacity for what sits in the place `key`: 1, or less while a copy of it is in the air.
/// Whatever calls `remember_place` for something that flies puts this on it.
pub fn place_opacity(key: &str) -> f32 {
    AWAY.with(|away| {
        let away = away.borrow();
        away.iter()
            .find(|(other, _)| other == key)
            .map_or(1.0, |(_, opacity)| *opacity)
    })
}

/// Fills its parent and notes where that is drawn under `key`, so a page opened from it can
/// grow out of it (`remembered_place`). Draws nothing and takes no clicks.
pub fn remember_place(key: impl Into<String>) -> impl IntoElement {
    use gpui::Styled as _;
    let key = key.into();
    gpui::canvas(
        move |bounds, _, _| {
            PLACES.with(|places| {
                let mut places = places.borrow_mut();
                if places.len() >= PLACES_MAX && !places.contains_key(&key) {
                    places.clear();
                }
                places.insert(key, (bounds, PLACE_FRAME.with(Cell::get)));
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Forgets where `key` was drawn, so the next `remembered_place` says whether it was drawn again.
pub fn forget_place(key: &str) {
    PLACES.with(|places| places.borrow_mut().remove(key));
}

/// Where the `remember_place` element for `key` was drawn last, if it was.
pub fn remembered_place(key: &str) -> Option<Bounds<Pixels>> {
    PLACES.with(|places| places.borrow().get(key).map(|(bounds, _)| *bounds))
}

thread_local! {
    /// Set while a page is built only to be seen leaving (`settled_entrances`): its entrances
    /// draw at rest instead of playing again.
    static ENTRANCES_SETTLED: Cell<bool> = const { Cell::new(false) };
}

/// Builds content whose `entrance`s are already over: for a copy of the page that was just
/// left, drawn under the next page while that one grows.
pub fn settled_entrances<R>(build: impl FnOnce() -> R) -> R {
    let before = ENTRANCES_SETTLED.with(|flag| flag.replace(true));
    let built = build();
    ENTRANCES_SETTLED.with(|flag| flag.set(before));
    built
}

fn entrances_settled() -> bool {
    ENTRANCES_SETTLED.with(Cell::get)
}

/// Shows its content through a window that grows from `from` (window coordinates) to the
/// content's own bounds as `progress` goes from 0 to 1. The caller drives `progress` (an
/// `AnimatedFloat` that asks for frames only while it moves). At 1 the content draws as usual.
pub struct GrowClip {
    from: Bounds<Pixels>,
    progress: f32,
    bleed: f32,
    fill: Option<Hsla>,
    wash: Option<gpui::Background>,
    rim: Option<Hsla>,
    radius: f32,
    element: Option<AnyElement>,
}

/// Content seen through a window that grows from the rectangle `from` to the content itself.
pub fn grow_clip(from: Bounds<Pixels>, progress: f32, element: impl IntoElement) -> GrowClip {
    GrowClip {
        from,
        progress,
        bleed: 0.0,
        fill: None,
        wash: None,
        rim: None,
        radius: 0.0,
        element: Some(element.into_any_element()),
    }
}

impl GrowClip {
    /// How far past its bounds the content paints (a shadow); the window grows to cover it.
    pub fn bleed(mut self, px: f32) -> Self {
        self.bleed = px;
        self
    }

    /// Paints this color inside the window first, so whatever is under the page stays hidden.
    pub fn fill(mut self, color: Hsla) -> Self {
        self.fill = Some(color);
        self
    }

    /// Paints this light over the fill; it grows with the window.
    pub fn wash(mut self, light: impl Into<gpui::Background>) -> Self {
        self.wash = Some(light.into());
        self
    }

    /// A hairline around the window while it grows, fading as it reaches the page's edges.
    pub fn rim(mut self, color: Hsla, radius: f32) -> Self {
        self.rim = Some(color);
        self.radius = radius;
        self
    }
}

impl Element for GrowClip {
    type RequestLayoutState = AnyElement;
    type PrepaintState = Option<(Bounds<Pixels>, Bounds<Pixels>)>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut element = self.element.take().expect("laid out once");
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if self.progress >= 1.0 {
            element.prepaint(window, cx);
            return None;
        }
        let mask = grow_window(self.from, dilate(bounds, self.bleed), self.progress);
        let frame = grow_window(self.from, bounds, self.progress);
        // Hitboxes outside the mask are clipped too, so the page takes no clicks there yet.
        window.with_content_mask(Some(gpui::ContentMask { bounds: mask }), |window| {
            element.prepaint(window, cx)
        });
        Some((mask, frame))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        shown: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some((mask, frame)) = *shown else {
            element.paint(window, cx);
            return;
        };
        let radius = gpui::Corners::all(gpui::px(self.radius));
        window.with_content_mask(Some(gpui::ContentMask { bounds: mask }), |window| {
            let fill = self.fill.map(gpui::Background::from);
            for fill in fill.into_iter().chain(self.wash) {
                window.paint_quad(gpui::quad(
                    frame,
                    radius,
                    fill,
                    gpui::px(0.0),
                    gpui::transparent_black(),
                    BorderStyle::default(),
                ));
            }
            element.paint(window, cx);
        });
        if let Some(rim) = self.rim {
            let fade = (1.0 - self.progress).clamp(0.0, 1.0).sqrt();
            window.paint_quad(gpui::quad(
                frame,
                radius,
                gpui::transparent_black(),
                gpui::px(1.0),
                rim.opacity(rim.a * fade),
                BorderStyle::default(),
            ));
        }
    }
}

/// Where an `Unfold` is in its run.
#[derive(Clone, Copy)]
enum UnfoldPhase {
    FirstFrame,
    Running(Instant),
    Done,
}

/// A menu that unfolds from the corner of the control that opened it: on its first frame a
/// `MENU_UNFOLD_FROM` share of it shows from that corner, and the rest is uncovered over
/// `MENU_UNFOLD`. The rows do not move or scale. It runs once per `id`, asks for frames only
/// while it runs, and under Reduce Motion the menu simply shows.
pub struct Unfold {
    id: ElementId,
    corner: MenuCorner,
    element: Option<AnyElement>,
}

/// A menu unfolding from its top left corner (`corner` picks another).
pub fn unfold(id: impl Into<ElementId>, element: impl IntoElement) -> Unfold {
    Unfold {
        id: id.into(),
        corner: MenuCorner::TopLeft,
        element: Some(element.into_any_element()),
    }
}

impl Unfold {
    pub fn corner(mut self, corner: MenuCorner) -> Self {
        self.corner = corner;
        self
    }
}

/// The corner of a menu that sits against the control that opened it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// How far past a menu's edge its shadow reaches; the unfolding window includes it.
const UNFOLD_BLEED: f32 = 28.0;

/// The part of `bounds` an unfold shows at `t` (0 = its first frame, 1 = all of it), pinned
/// to `corner`.
pub fn unfold_window(bounds: Bounds<Pixels>, corner: MenuCorner, t: f32) -> Bounds<Pixels> {
    let share = lerp(MotionSpec::MENU_UNFOLD_FROM, 1.0, t.clamp(0.0, 1.0));
    let size = Size {
        width: bounds.size.width * share,
        height: bounds.size.height * share,
    };
    let right = bounds.origin.x + bounds.size.width - size.width;
    let bottom = bounds.origin.y + bounds.size.height - size.height;
    let origin = match corner {
        MenuCorner::TopLeft => bounds.origin,
        MenuCorner::TopRight => Point {
            x: right,
            y: bounds.origin.y,
        },
        MenuCorner::BottomLeft => Point {
            x: bounds.origin.x,
            y: bottom,
        },
        MenuCorner::BottomRight => Point {
            x: right,
            y: bottom,
        },
    };
    Bounds { origin, size }
}

impl Element for Unfold {
    type RequestLayoutState = AnyElement;
    type PrepaintState = Option<Bounds<Pixels>>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut element = self.element.take().expect("laid out once");
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let progress = match id {
            Some(id) if !motion_reduced(cx) => {
                window.with_element_state(id, |phase: Option<UnfoldPhase>, window| {
                    let now = now();
                    let (progress, next) = match phase {
                        None => (0.0, UnfoldPhase::FirstFrame),
                        Some(UnfoldPhase::FirstFrame) => (0.0, UnfoldPhase::Running(now)),
                        Some(UnfoldPhase::Running(start)) => {
                            let (t, running) = sample_progress(
                                now.saturating_duration_since(start),
                                MotionSpec::MENU_UNFOLD,
                                EASE_OUT,
                                MotionTravel::Place,
                                false,
                            );
                            if running {
                                (t, UnfoldPhase::Running(start))
                            } else {
                                (1.0, UnfoldPhase::Done)
                            }
                        }
                        Some(UnfoldPhase::Done) => (1.0, UnfoldPhase::Done),
                    };
                    if !matches!(next, UnfoldPhase::Done) {
                        window.request_animation_frame();
                    }
                    (progress, next)
                })
            }
            _ => 1.0,
        };
        if progress >= 1.0 {
            element.prepaint(window, cx);
            return None;
        }
        let shown = unfold_window(dilate(bounds, UNFOLD_BLEED), self.corner, progress);
        window.with_content_mask(Some(gpui::ContentMask { bounds: shown }), |window| {
            element.prepaint(window, cx)
        });
        Some(shown)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        shown: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        match *shown {
            Some(shown) => {
                window.with_content_mask(Some(gpui::ContentMask { bounds: shown }), |window| {
                    element.paint(window, cx)
                });
            }
            None => element.paint(window, cx),
        }
    }
}

// ---------------------------------------------------------------------------
// Soft values: position and speed both carry over when the target changes
// ---------------------------------------------------------------------------
//
// `AnimatedFloat` restarts its curve from a standstill when it is sent somewhere else mid-move.
// A `SoftValue` is a critically damped spring: it never overshoots from rest, and a new target
// bends the move already under way instead of stopping it.

/// When a `SoftValue`'s clock runs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SoftClock {
    Rest,
    /// Sent off, not drawn yet.
    Armed,
    /// The starting pose was drawn; the clock starts with the next frame, so a slow first frame
    /// cannot eat the move.
    FirstFrame,
    Running(Instant),
}

/// How far the first moving frame is into the move, so the second drawn frame already moves.
const SOFT_FIRST_STEP: Duration = Duration::from_millis(16);

/// How long a fading `SoftValue` takes under Reduce Motion (it ends within `REDUCED_FADE`).
const SOFT_REDUCED: Duration = Duration::from_millis(70);

/// A number that travels to its target softly and keeps its speed when the target changes.
/// Keep one in the view's state, call `set` whenever the target may have changed (the same target
/// again does nothing) and `sample` once per frame. It asks for frames only while it moves.
#[derive(Clone, Copy, Debug)]
pub struct SoftValue {
    target: f32,
    /// Distance from the target and speed (per second) when the clock started.
    offset: f32,
    speed: f32,
    clock: SoftClock,
    settle: Duration,
    /// The settle time of the move under way (shorter while fading under Reduce Motion).
    pace: Duration,
    /// Close enough to the target to stop.
    rest: f32,
    travel: MotionTravel,
}

impl SoftValue {
    /// A place or size, at rest at `value`. A move covers 99% of its way in `settle`. Under Reduce
    /// Motion it jumps.
    pub fn new(value: f32, settle: Duration) -> Self {
        Self {
            target: value,
            offset: 0.0,
            speed: 0.0,
            clock: SoftClock::Rest,
            settle,
            pace: settle,
            rest: 0.0,
            travel: MotionTravel::Place,
        }
    }

    /// An opacity, color or strength, at rest at `value`. Under Reduce Motion it still fades, in
    /// at most 0.1 s.
    pub fn fade(value: f32, settle: Duration) -> Self {
        Self {
            travel: MotionTravel::Tone,
            ..Self::new(value, settle)
        }
    }

    /// Where it is going, or where it rests.
    pub fn target(&self) -> f32 {
        self.target
    }

    /// Whether it still moves (or is about to).
    pub fn is_moving(&self) -> bool {
        self.clock != SoftClock::Rest
    }

    /// Puts it at `value` with no move.
    pub fn snap(&mut self, value: f32) {
        self.target = value;
        self.offset = 0.0;
        self.speed = 0.0;
        self.clock = SoftClock::Rest;
    }

    /// Sends it to `target`. Mid-move it keeps its place and speed.
    pub fn set(&mut self, target: f32, now: Instant) {
        self.set_over(target, self.settle, now);
    }

    /// `set` with its own settle time, for a move that arrives and leaves at different paces.
    pub fn set_over(&mut self, target: f32, settle: Duration, now: Instant) {
        if self.target == target {
            return;
        }
        self.settle = settle;
        self.rebase(target, settle, now);
        if self.clock == SoftClock::Rest {
            self.clock = SoftClock::Armed;
        }
    }

    /// Restarts the spring from where it is now, toward `target` at a new pace.
    fn rebase(&mut self, target: f32, pace: Duration, now: Instant) {
        let (value, speed) = (self.value_at(now), self.speed_at(now));
        self.target = target;
        self.offset = value - target;
        self.speed = speed;
        self.pace = pace;
        let reach = self.offset.abs().max(speed.abs() / self.stiffness());
        // Never seen: a five-hundredth of the way, and at most a fifth of a pixel.
        self.rest = (reach * 0.002).min(0.2);
        if let SoftClock::Running(start) = &mut self.clock {
            *start = now.max(*start);
        }
    }

    /// The spring's rate: with it a move from rest has 1% left after `pace`.
    fn stiffness(&self) -> f32 {
        6.64 / self.pace.as_secs_f32().max(0.001)
    }

    fn seconds(&self, now: Instant) -> f32 {
        match self.clock {
            SoftClock::Running(start) => now.saturating_duration_since(start).as_secs_f32(),
            _ => 0.0,
        }
    }

    /// Where it is at `now`.
    pub fn value_at(&self, now: Instant) -> f32 {
        let (w, t) = (self.stiffness(), self.seconds(now));
        self.target + (self.offset + (self.speed + w * self.offset) * t) * (-w * t).exp()
    }

    /// How fast it moves at `now`, per second.
    pub fn speed_at(&self, now: Instant) -> f32 {
        let (w, t) = (self.stiffness(), self.seconds(now));
        (self.speed - w * (self.speed + w * self.offset) * t) * (-w * t).exp()
    }

    /// One drawn frame at `now`: the value to draw, and whether another frame is needed.
    pub fn step(&mut self, now: Instant, reduce_motion: bool) -> (f32, bool) {
        if reduce_motion && self.clock != SoftClock::Rest {
            if self.travel == MotionTravel::Place {
                self.snap(self.target);
            } else if self.pace > SOFT_REDUCED {
                self.rebase(self.target, SOFT_REDUCED, now);
            }
        }
        match self.clock {
            SoftClock::Rest => return (self.target, false),
            SoftClock::Armed => {
                self.clock = SoftClock::FirstFrame;
                return (self.value_at(now), true);
            }
            SoftClock::FirstFrame => {
                let start = now.checked_sub(SOFT_FIRST_STEP).unwrap_or(now);
                self.clock = SoftClock::Running(start);
            }
            SoftClock::Running(_) => {}
        }
        let value = self.value_at(now);
        let slow = self.speed_at(now).abs() / self.stiffness() <= self.rest;
        if (value - self.target).abs() <= self.rest && slow {
            self.snap(self.target);
            return (self.target, false);
        }
        (value, true)
    }

    /// The value to draw in this frame. Asks for the next frame only while it moves.
    pub fn sample(&mut self, window: &mut Window, reduce_motion: bool) -> f32 {
        let (value, moving) = self.step(now(), reduce_motion);
        if moving {
            window.request_animation_frame();
        }
        value
    }
}

/// Four soft values that move as one.
fn step_four(parts: &mut [SoftValue; 4], now: Instant, reduce_motion: bool) -> ([f32; 4], bool) {
    let mut moving = false;
    let values = std::array::from_fn(|i| {
        let (value, runs) = parts[i].step(now, reduce_motion);
        moving |= runs;
        value
    });
    (values, moving)
}

/// A color that changes softly. It blends red, green and blue weighted by opacity, so a fade from
/// clear never passes through gray. Under Reduce Motion it fades in at most 0.1 s.
#[derive(Clone, Copy, Debug)]
pub struct SoftColor {
    /// Red, green and blue times opacity, then opacity.
    parts: [SoftValue; 4],
    target: Hsla,
}

impl SoftColor {
    pub fn new(color: Hsla, settle: Duration) -> Self {
        Self {
            parts: Self::split(color).map(|part| SoftValue::fade(part, settle)),
            target: color,
        }
    }

    fn split(color: Hsla) -> [f32; 4] {
        let c = color.to_rgb();
        [c.r * c.a, c.g * c.a, c.b * c.a, c.a]
    }

    pub fn target(&self) -> Hsla {
        self.target
    }

    pub fn is_moving(&self) -> bool {
        self.parts.iter().any(SoftValue::is_moving)
    }

    pub fn snap(&mut self, color: Hsla) {
        self.target = color;
        for (part, value) in self.parts.iter_mut().zip(Self::split(color)) {
            part.snap(value);
        }
    }

    pub fn set(&mut self, color: Hsla, now: Instant) {
        self.target = color;
        for (part, value) in self.parts.iter_mut().zip(Self::split(color)) {
            part.set(value, now);
        }
    }

    pub fn step(&mut self, now: Instant, reduce_motion: bool) -> (Hsla, bool) {
        let ([r, g, b, a], moving) = step_four(&mut self.parts, now, reduce_motion);
        if !moving {
            return (self.target, false);
        }
        let a = a.clamp(0.0, 1.0);
        let whole = |part: f32| (part / a.max(0.001)).clamp(0.0, 1.0);
        let color = gpui::Rgba {
            r: whole(r),
            g: whole(g),
            b: whole(b),
            a,
        };
        (color.into(), true)
    }

    /// The color to draw in this frame. Asks for the next frame only while it changes.
    pub fn sample(&mut self, window: &mut Window, reduce_motion: bool) -> Hsla {
        let (color, moving) = self.step(now(), reduce_motion);
        if moving {
            window.request_animation_frame();
        }
        color
    }
}

/// A rectangle that flies between bounds, for a picture or a panel. It may be sent to new bounds
/// mid-flight (the window was resized, the person went back). Under Reduce Motion it jumps.
#[derive(Clone, Copy, Debug)]
pub struct SoftRect {
    /// Left, top, width, height.
    parts: [SoftValue; 4],
}

impl SoftRect {
    pub fn new(bounds: Bounds<Pixels>, settle: Duration) -> Self {
        Self {
            parts: Self::split(bounds).map(|part| SoftValue::new(part, settle)),
        }
    }

    fn split(b: Bounds<Pixels>) -> [f32; 4] {
        [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from)
    }

    fn join([x, y, w, h]: [f32; 4]) -> Bounds<Pixels> {
        Bounds {
            origin: gpui::point(gpui::px(x), gpui::px(y)),
            size: gpui::size(gpui::px(w.max(0.0)), gpui::px(h.max(0.0))),
        }
    }

    pub fn target(&self) -> Bounds<Pixels> {
        Self::join(self.parts.map(|part| part.target()))
    }

    pub fn is_moving(&self) -> bool {
        self.parts.iter().any(SoftValue::is_moving)
    }

    pub fn snap(&mut self, bounds: Bounds<Pixels>) {
        for (part, value) in self.parts.iter_mut().zip(Self::split(bounds)) {
            part.snap(value);
        }
    }

    pub fn set(&mut self, bounds: Bounds<Pixels>, now: Instant) {
        // One clock for all four, so a side that does not change now can join a move later.
        let running = self
            .parts
            .iter()
            .map(|part| part.clock)
            .find(|clock| *clock != SoftClock::Rest);
        for (part, value) in self.parts.iter_mut().zip(Self::split(bounds)) {
            part.set(value, now);
            if part.clock == SoftClock::Armed
                && let Some(SoftClock::Running(_)) = running
            {
                part.clock = SoftClock::Running(now);
            }
        }
    }

    pub fn step(&mut self, now: Instant, reduce_motion: bool) -> (Bounds<Pixels>, bool) {
        let (values, moving) = step_four(&mut self.parts, now, reduce_motion);
        (Self::join(values), moving)
    }

    /// The bounds to draw in this frame. Asks for the next frame only while it flies.
    pub fn sample(&mut self, window: &mut Window, reduce_motion: bool) -> Bounds<Pixels> {
        let (bounds, moving) = self.step(now(), reduce_motion);
        if moving {
            window.request_animation_frame();
        }
        bounds
    }
}

/// A picture drawn on its way from one rectangle to another (`fly_picture`).
#[derive(gpui::IntoElement)]
pub struct FlyPicture {
    image: std::sync::Arc<gpui::RenderImage>,
    from: Bounds<Pixels>,
    to: Bounds<Pixels>,
    t: f32,
    radius: (f32, f32),
    opacity: (f32, f32),
}

/// Draws `image` between `from` and `to`, both in window coordinates, at `t` (0 to 1, from a
/// `SoftValue` or `EASE_TRAVEL`). The picture always fills its rectangle: when the two have
/// different shapes it is cropped, never stretched. Add it as the last child of the window's root,
/// so nothing clips it or covers it. It takes no clicks and asks for no frames itself.
///
/// It cannot turn: GPUI rotates SVG marks only, never pictures.
pub fn fly_picture(
    image: std::sync::Arc<gpui::RenderImage>,
    from: Bounds<Pixels>,
    to: Bounds<Pixels>,
    t: f32,
) -> FlyPicture {
    FlyPicture {
        image,
        from,
        to,
        t,
        radius: (10.0, 0.0),
        opacity: (1.0, 1.0),
    }
}

impl FlyPicture {
    /// Corner radius at the start and at the end.
    pub fn radii(mut self, from: f32, to: f32) -> Self {
        self.radius = (from, to);
        self
    }

    /// Opacity at the start and at the end.
    pub fn opacities(mut self, from: f32, to: f32) -> Self {
        self.opacity = (from, to);
        self
    }
}

/// The rectangle that covers `frame` with a picture of `width` x `height`, centered, uncropped.
pub fn cover_bounds(frame: Bounds<Pixels>, width: f32, height: f32) -> Bounds<Pixels> {
    let (fw, fh) = (f32::from(frame.size.width), f32::from(frame.size.height));
    let scale = (fw / width.max(1.0)).max(fh / height.max(1.0));
    let (w, h) = (width * scale, height * scale);
    // A picture of the frame's own shape stays exactly on it.
    if (w - fw).abs() < 0.5 && (h - fh).abs() < 0.5 {
        return frame;
    }
    Bounds {
        origin: gpui::point(
            frame.origin.x + gpui::px((fw - w) * 0.5),
            frame.origin.y + gpui::px((fh - h) * 0.5),
        ),
        size: gpui::size(gpui::px(w), gpui::px(h)),
    }
}

impl gpui::RenderOnce for FlyPicture {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        use gpui::{ParentElement as _, Styled as _};
        let t = self.t.clamp(0.0, 1.0);
        let frame = lerp_bounds(self.from, self.to, t);
        let radius = lerp(self.radius.0, self.radius.1, t);
        let opacity = lerp(self.opacity.0, self.opacity.1, t).clamp(0.0, 1.0);
        let image = self.image;
        gpui::div().absolute().inset_0().opacity(opacity).child(
            gpui::canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    let size = image.size(0);
                    let whole = cover_bounds(frame, size.width.0 as f32, size.height.0 as f32);
                    let corners = gpui::Corners::all(gpui::px(radius));
                    let _ = window.paint_image(frame, whole, corners, image, 0, false);
                },
            )
            .size_full(),
        )
    }
}

#[cfg(test)]
mod soft_tests {
    use super::*;

    const SETTLE: Duration = Duration::from_millis(400);

    /// Draws a frame every 16 ms until it rests; returns the frame count and the last time.
    fn run(value: &mut SoftValue, mut now: Instant) -> (usize, Instant) {
        for frame in 1..600 {
            if !value.step(now, false).1 {
                return (frame, now);
            }
            now += Duration::from_millis(16);
        }
        panic!("never settled");
    }

    #[test]
    fn a_new_target_keeps_the_place_and_the_speed() {
        let t0 = now();
        let mut value = SoftValue::new(0.0, SETTLE);
        value.set(100.0, t0);
        value.step(t0, false);
        value.step(t0 + Duration::from_millis(16), false);
        let mid = t0 + Duration::from_millis(110);
        let (place, speed) = (value.value_at(mid), value.speed_at(mid));
        assert!(place > 5.0 && place < 95.0 && speed > 50.0);
        value.set(-40.0, mid);
        assert!((value.value_at(mid) - place).abs() < 0.01);
        assert!((value.speed_at(mid) - speed).abs() < 0.5);
        // It carries on a little before it turns, then lands and stops asking for frames.
        assert!(value.value_at(mid + Duration::from_millis(8)) > place);
        run(&mut value, mid);
        assert_eq!(value.step(mid, false), (-40.0, false));
    }

    #[test]
    fn a_slow_first_frame_does_not_eat_the_move() {
        let t0 = now();
        let mut value = SoftValue::new(0.0, SETTLE);
        value.set(1.0, t0);
        assert_eq!(
            value.step(t0 + Duration::from_millis(700), false),
            (0.0, true)
        );
        let second = value.step(t0 + Duration::from_millis(1400), false).0;
        assert!(second > 0.0 && second < 0.1, "{second}");
        let (frames, _) = run(&mut value, t0 + Duration::from_millis(1416));
        assert!((20..45).contains(&frames), "{frames} frames");
    }

    #[test]
    fn reduced_motion_jumps_places_and_fades_tones_within_a_tenth_of_a_second() {
        let t0 = now();
        let mut place = SoftValue::new(0.0, SETTLE);
        place.set(8.0, t0);
        assert_eq!(place.step(t0, true), (8.0, false));
        let mut tone = SoftColor::new(gpui::black(), MotionSpec::LIGHT);
        tone.set(gpui::white(), t0);
        assert!(tone.step(t0, true).1);
        assert!(tone.step(t0 + Duration::from_millis(16), true).1);
        let done = tone.step(t0 + Duration::from_millis(16) + REDUCED_FADE, true);
        assert_eq!(done, (gpui::white(), false));
    }

    #[test]
    fn a_flying_rectangle_lands_on_its_target_and_a_picture_covers_it() {
        let rect = |x: f32, y: f32, w: f32, h: f32| SoftRect::join([x, y, w, h]);
        let t0 = now();
        let mut flight = SoftRect::new(rect(40.0, 700.0, 320.0, 180.0), MotionSpec::TRAVEL);
        flight.set(rect(0.0, 0.0, 1104.0, 620.0), t0);
        let mut now = t0;
        while flight.step(now, false).1 {
            now += Duration::from_millis(16);
            assert!(now < t0 + Duration::from_secs(3), "never landed");
        }
        assert_eq!(flight.step(now, false).0, rect(0.0, 0.0, 1104.0, 620.0));
        let tall = cover_bounds(rect(10.0, 10.0, 100.0, 200.0), 1920.0, 1080.0);
        assert_eq!(f32::from(tall.size.height), 200.0);
        assert!(f32::from(tall.size.width) > 100.0 && f32::from(tall.origin.x) < 10.0);
    }
}
