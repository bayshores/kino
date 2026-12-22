//! Small taps felt through a Force Touch trackpad, never a sound. macOS ignores them on hardware
//! without haptics. Off in snapshot and drive runs, with `KINO_NO_OUTSIDE=1`, when the person
//! turned them off, and while kino is not the front app.

use std::sync::atomic::{AtomicBool, Ordering};

/// What a tap says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tap {
    /// Something lined up or snapped into place (a marker landed, a clip met an edge).
    Align,
    /// Something reached a new level (a choice was made, a shot was locked).
    Level,
}

static DISABLED: AtomicBool = AtomicBool::new(false);
static WANTED: AtomicBool = AtomicBool::new(true);

/// Turns taps off for this process (snapshot and drive runs).
pub fn disable_taps() {
    DISABLED.store(true, Ordering::Relaxed);
}

/// The person's own choice: off means no taps until it is on again.
pub fn set_taps_wanted(wanted: bool) {
    WANTED.store(wanted, Ordering::Relaxed);
}

fn allowed() -> bool {
    WANTED.load(Ordering::Relaxed)
        && !DISABLED.load(Ordering::Relaxed)
        && !crate::shell::is_outside_blocked()
}

/// Taps the trackpad once. Call it on the main thread from a click or a drag. Returns whether
/// macOS was asked. Callers in the app use `kino_ui::cinema::tap`, which also obeys Reduce Motion.
pub fn tap(kind: Tap) -> bool {
    if !allowed() {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        macos::perform(kind)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
        false
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSHapticFeedbackManager, NSHapticFeedbackPattern, NSHapticFeedbackPerformanceTime,
        NSHapticFeedbackPerformer, NSRunningApplication,
    };

    use super::Tap;

    pub(super) fn perform(kind: Tap) -> bool {
        if MainThreadMarker::new().is_none()
            || !NSRunningApplication::currentApplication().isActive()
        {
            return false;
        }
        let pattern = match kind {
            Tap::Align => NSHapticFeedbackPattern::Alignment,
            Tap::Level => NSHapticFeedbackPattern::LevelChange,
        };
        NSHapticFeedbackManager::defaultPerformer()
            .performFeedbackPattern_performanceTime(pattern, NSHapticFeedbackPerformanceTime::Now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taps_stay_off_when_unwanted_or_disabled() {
        set_taps_wanted(false);
        assert!(!allowed());
        assert!(!tap(Tap::Align));
        set_taps_wanted(true);
        disable_taps();
        assert!(!tap(Tap::Level));
    }
}
