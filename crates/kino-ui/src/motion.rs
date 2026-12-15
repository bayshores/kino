//! Godspeed-inspired smooth motion engine for kino's native GPUI workspace.
//!
//! Enforces three core rules:
//! 1. Crisp cubic-bezier curves (`EASE_OUT = (0.2, 0.0, 0.0, 1.0)` for arrivals and glides,
//!    `EASE_IN = (0.4, 0.0, 1.0, 1.0)` for departures) with zero cheap bounce or overshoot.
//! 2. Zero idle CPU: `window.request_animation_frame()` is requested strictly while a motion
//!    is in flight; once settled, zero frames are scheduled.
//! 3. Reduced motion: spatial offsets and size glides snap immediately (`MotionTravel::Place`),
//!    while opacity transitions still cross-fade softly in at most `100ms` (`MotionTravel::Tone`).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::Window;

/// Standard ease-out curve (`cubic-bezier(0.2, 0.0, 0.0, 1.0)`): swift start, silky settle.
pub const EASE_OUT: CubicBezier = CubicBezier::new(0.2, 0.0, 0.0, 1.0);

/// Standard ease-in curve (`cubic-bezier(0.4, 0.0, 1.0, 1.0)`): crisp, clean exit.
pub const EASE_IN: CubicBezier = CubicBezier::new(0.4, 0.0, 1.0, 1.0);

/// Maximum opacity fade duration when Reduce Motion is enabled.
pub const REDUCED_FADE: Duration = Duration::from_millis(100);

/// Shared motion durations matching Godspeed's tactile rhythm.
pub struct MotionSpec;

impl MotionSpec {
    /// Page / screen swap arrival (`180ms` ease-out, `8px` rise).
    pub const PAGE_ENTER: Duration = Duration::from_millis(180);
    pub const SCREEN_FADE: Duration = Self::PAGE_ENTER;
    pub const PAGE_RISE_PX: f32 = 8.0;

    /// Sub-view / tab / section switch arrival (`160ms` ease-out, `5px` rise).
    pub const TAB_ENTER: Duration = Duration::from_millis(160);
    pub const TAB_RISE_PX: f32 = 5.0;

    /// Drawer width and Timeline height smooth glide (`220ms` ease-out).
    pub const PANEL_GLIDE: Duration = Duration::from_millis(220);

    /// Popover (`Share`, `ProjectSwitcher`, `RenderMenu`, `NewVideoPopover`) enter/leave.
    pub const POP_ENTER: Duration = Duration::from_millis(160);
    pub const POP_LEAVE: Duration = Duration::from_millis(110);
    pub const POPOVER_ENTER: Duration = Self::POP_ENTER;
    pub const POPOVER_EXIT: Duration = Self::POP_LEAVE;
    pub const POP_TRAVEL_PX: f32 = 6.0;

    /// Centered modal dialog (`Palette`, `Shortcuts`, `Confirm`, `DropTarget`) enter/leave.
    pub const DIALOG_ENTER: Duration = Duration::from_millis(220);
    pub const DIALOG_DIM: Duration = Duration::from_millis(160);
    pub const DIALOG_LEAVE: Duration = Duration::from_millis(110);
    pub const DIALOG_RISE_PX: f32 = 10.0;

    /// Pull-up Home Videos Vault glass sheet glide (`240ms` enter, `150ms` dismiss).
    pub const VAULT_ENTER: Duration = Duration::from_millis(240);
    pub const VAULT_EXIT: Duration = Duration::from_millis(150);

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

    /// Animates the Home Pull-Up Vault sheet using `VAULT_ENTER` (`240ms`) and `VAULT_EXIT` (`150ms`).
    pub fn animate_vault(&mut self, open: bool, now: Instant, reduce_motion: bool) {
        self.animate_toggle(
            open,
            MotionSpec::VAULT_ENTER,
            MotionSpec::VAULT_EXIT,
            now,
            reduce_motion,
        );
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
        let now = Instant::now();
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
    duration: Duration,
    rise_px: f32,
}

impl SurfaceReveal {
    pub const fn settled(duration: Duration, rise_px: f32) -> Self {
        Self {
            started_at: None,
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
        self.started_at = Some(Instant::now());
    }

    /// Samples `(opacity, offset_y_px)` and schedules the next frame only while animating.
    pub fn sample(&mut self, window: &mut Window, reduce_motion: bool) -> (f32, f32) {
        let Some(start) = self.started_at else {
            return (1.0, 0.0);
        };
        let elapsed = Instant::now().saturating_duration_since(start);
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
    let elapsed = Instant::now().saturating_duration_since(start);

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
    let (dim_t, dim_run) =
        sample_progress(elapsed, dim_dur, EASE_OUT, MotionTravel::Tone, reduce_motion);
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
        let now = Instant::now();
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
        let now = Instant::now();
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
        let now = Instant::now();
        let entry = self
            .channels
            .entry(key)
            .or_insert_with(|| AnimatedFloat::settled(start, enter_duration));
        entry.animate_toggle(open, enter_duration, exit_duration, now, reduce_motion);
    }

    /// Ensures a channel exists with an initial settled value, then smoothly retargets to `target`.
    pub fn sync_target(
        &mut self,
        key: impl Into<String>,
        target: f32,
        reduce_motion: bool,
    ) {
        let key = key.into();
        let dur = self.default_duration;
        if let Some(entry) = self.channels.get_mut(&key) {
            entry.animate_to(target, Instant::now(), reduce_motion);
        } else {
            self.channels.insert(key, AnimatedFloat::settled(target, dur));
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
    pub fn value_at(&self, key: &str, fallback: f32, now: Instant, reduce_motion: bool) -> (f32, bool) {
        let Some(entry) = self.channels.get(key) else {
            return (fallback, false);
        };
        entry.value_at(now, reduce_motion)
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
        let t0 = Instant::now();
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
        let (mid, running) = map.value_at(
            "pause",
            0.0,
            Instant::now() + Duration::from_millis(60),
            false,
        );
        assert!(running);
        assert!(mid > 0.2 && mid < 1.0);

        let (reduced, reduced_running) = map.value_at(
            "pause",
            0.0,
            Instant::now() + Duration::from_millis(5),
            true,
        );
        assert_eq!(reduced, 1.0);
        assert!(!reduced_running);
    }

    #[test]
    fn animated_vault_uses_asymmetric_enter_and_exit_durations() {
        let t0 = Instant::now();
        let mut vault = AnimatedFloat::settled(0.0, MotionSpec::VAULT_ENTER);
        vault.animate_vault(true, t0, false);
        let (mid_open, open_run) = vault.value_at(t0 + Duration::from_millis(120), false);
        assert!(open_run);
        assert!(mid_open > 0.5 && mid_open < 1.0);

        // Settle open, then dismiss with faster VAULT_EXIT (150ms EASE_IN).
        let t1 = t0 + Duration::from_millis(300);
        vault.animate_vault(false, t1, false);
        let (mid_close, close_run) = vault.value_at(t1 + Duration::from_millis(75), false);
        assert!(close_run);
        assert!(mid_close > 0.1 && mid_close < 0.95);
        let (done_close, done_run) = vault.value_at(t1 + MotionSpec::VAULT_EXIT + Duration::from_millis(10), false);
        assert!(!done_run);
        assert!(done_close.abs() < 1e-4);
    }
}
