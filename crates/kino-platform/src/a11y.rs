//! macOS accessibility, display preference monitoring, and VoiceOver live announcements.
//!
//! Ported and hardened from Spike D:
//! - Reads live `NSWorkspace` display accessibility preferences (`Reduce Motion`,
//!   `Reduce Transparency`, `Increase Contrast`, `Differentiate Without Color`, `Invert Colors`,
//!   `isVoiceOverEnabled`) plus `is_dark_appearance` with the High-Contrast Dark Mode fix.
//! - Subscribes to `NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification` via
//!   `DisplayAccessibilityMonitor` and keeps GPUI's `cx.set_reduce_motion(...)` in sync.
//! - Provides `LiveRegionElement` (`Role::Status` + `Live::Polite` / `Live::Assertive` +
//!   `node.set_value`) and `post_voiceover_announcement` fallback for `PresenceAnnouncer`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, SharedString, Window, WindowBackgroundAppearance, accesskit, div, prelude::*, text,
};

use crate::PlatformError;

/// Snapshot of macOS System Settings -> Accessibility -> Display flags plus dark appearance state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayAccessibilityState {
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
    pub differentiate_without_color: bool,
    pub invert_colors: bool,
    pub voiceover_enabled: bool,
    pub is_dark_appearance: bool,
}

impl DisplayAccessibilityState {
    /// Returns the window backdrop appearance honoring `reduce_transparency`.
    pub fn window_background_appearance(
        &self,
        prefers_translucency: bool,
    ) -> WindowBackgroundAppearance {
        if self.reduce_transparency || !prefers_translucency {
            WindowBackgroundAppearance::Opaque
        } else {
            WindowBackgroundAppearance::Blurred
        }
    }
}

/// Reads current display accessibility flags and dark appearance from the OS.
pub fn read_display_accessibility() -> DisplayAccessibilityState {
    #[cfg(target_os = "macos")]
    {
        macos::read_display_accessibility()
    }
    #[cfg(not(target_os = "macos"))]
    {
        DisplayAccessibilityState::default()
    }
}

/// Reads current system display accessibility flags and immediately syncs `cx.set_reduce_motion`.
pub fn sync_gpui_reduce_motion(cx: &mut App) -> DisplayAccessibilityState {
    let state = read_display_accessibility();
    cx.set_reduce_motion(state.reduce_motion);
    state
}

/// Posts an immediate VoiceOver announcement when running on macOS main thread.
///
/// Used by `PresenceAnnouncer` when an announcement must speak immediately or repeat identical
/// wording (since `accesskit_macos` suppresses live-region updates whose `node.value()` is equal
/// to the previous frame's value).
pub fn post_voiceover_announcement(message: &str, assertive: bool) {
    if message.is_empty() {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(mtm) = objc2::MainThreadMarker::new() {
            macos::post_voiceover_announcement(mtm, message, assertive);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = assertive;
    }
}

#[cfg(target_os = "macos")]
pub use macos::{display_options_notification_name, is_dark_appearance};

/// Custom GPUI `Element` exposing an AccessKit live region (`Role::Status` + `Live::Polite` or
/// `Live::Assertive` + `node.set_value(...)`).
///
/// GPUI 0.3.0's `div()` does not expose `.aria_live(...)`; implementing `Element::write_a11y_info`
/// directly activates `accesskit_macos`'s `NSAccessibilityAnnouncementRequestedNotification`
/// pipeline whenever `value` changes between frames.
pub struct LiveRegionElement {
    id: ElementId,
    label: SharedString,
    value: SharedString,
    politeness: accesskit::Live,
    child: AnyElement,
}

impl LiveRegionElement {
    pub fn polite(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        value: impl Into<SharedString>,
    ) -> Self {
        let value = value.into();
        let child = div()
            .text_xs()
            .child(text!(value.clone()))
            .into_any_element();
        Self {
            id: id.into(),
            label: label.into(),
            value,
            politeness: accesskit::Live::Polite,
            child,
        }
    }

    pub fn assertive(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        value: impl Into<SharedString>,
    ) -> Self {
        let mut el = Self::polite(id, label, value);
        el.politeness = accesskit::Live::Assertive;
        el
    }

    /// Speaks `value` when it appears and each time it changes, and takes no room on screen.
    pub fn unseen(id: impl Into<ElementId>, value: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: SharedString::default(),
            value: value.into(),
            politeness: accesskit::Live::Polite,
            child: div().absolute().size_0().into_any_element(),
        }
    }

    pub fn label(&self) -> &SharedString {
        &self.label
    }

    pub fn value(&self) -> &SharedString {
        &self.value
    }

    pub fn politeness(&self) -> accesskit::Live {
        self.politeness
    }
}

impl Element for LiveRegionElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn a11y_role(&self) -> Option<accesskit::Role> {
        Some(accesskit::Role::Status)
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        if !self.label.is_empty() {
            node.set_label(self.label.to_string());
        }
        node.set_value(self.value.to_string());
        node.set_live(self.politeness);
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

/// Stateful VoiceOver presence announcer combining AccessKit `LiveRegionElement` values with an
/// explicit `NSAccessibilityAnnouncementRequestedNotification` fallback for repeated or immediate
/// announcements.
#[derive(Clone, Debug, Default)]
pub struct PresenceAnnouncer {
    last_message: SharedString,
    last_assertive: bool,
    announcement_seq: u64,
}

impl PresenceAnnouncer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a new announcement and posts a direct VoiceOver notification if the wording repeats
    /// the previous announcement (which AccessKit live regions would otherwise deduplicate) or
    /// when `immediate` is requested.
    pub fn announce(&mut self, message: impl Into<SharedString>, assertive: bool, immediate: bool) {
        let next = message.into();
        if next.is_empty() {
            return;
        }
        let repeated = next == self.last_message;
        self.last_message = next.clone();
        self.last_assertive = assertive;
        self.announcement_seq += 1;

        if repeated || immediate {
            post_voiceover_announcement(next.as_ref(), assertive);
        }
    }

    pub fn current_message(&self) -> &SharedString {
        &self.last_message
    }

    pub fn sequence(&self) -> u64 {
        self.announcement_seq
    }

    /// Builds a `LiveRegionElement` reflecting the latest announcement.
    pub fn live_region(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> LiveRegionElement {
        if self.last_assertive {
            LiveRegionElement::assertive(id, label, self.last_message.clone())
        } else {
            LiveRegionElement::polite(id, label, self.last_message.clone())
        }
    }
}

/// Subscribes to macOS `NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification`, retains the
/// latest `DisplayAccessibilityState`, and notifies listeners (or syncs GPUI `reduce_motion`).
pub struct DisplayAccessibilityMonitor {
    state: Arc<Mutex<DisplayAccessibilityState>>,
    dirty: Arc<AtomicBool>,
    #[cfg(target_os = "macos")]
    _observer: macos::ObserverHandle,
}

impl DisplayAccessibilityMonitor {
    /// Starts observing system accessibility display changes.
    ///
    /// The `on_change` callback runs whenever macOS posts
    /// `NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification`.
    pub fn new(
        on_change: impl Fn(DisplayAccessibilityState) + Send + Sync + 'static,
    ) -> Result<Self, PlatformError> {
        let initial = read_display_accessibility();
        let state = Arc::new(Mutex::new(initial));
        let dirty = Arc::new(AtomicBool::new(false));

        #[cfg(target_os = "macos")]
        let observer = {
            let state_ref = Arc::clone(&state);
            let dirty_ref = Arc::clone(&dirty);
            let callback: Arc<dyn Fn(DisplayAccessibilityState) + Send + Sync> =
                Arc::new(on_change);
            macos::install_display_options_observer(move || {
                let latest = read_display_accessibility();
                if let Ok(mut guard) = state_ref.lock() {
                    *guard = latest;
                }
                dirty_ref.store(true, Ordering::Release);
                callback(latest);
            })?
        };

        #[cfg(not(target_os = "macos"))]
        let _ = on_change;

        Ok(Self {
            state,
            dirty,
            #[cfg(target_os = "macos")]
            _observer: observer,
        })
    }

    /// Starts observing system display accessibility changes and synchronizes `cx.set_reduce_motion`
    /// immediately on creation. Call `sync_if_changed(cx)` on render/wake or wire `notify_tx` to
    /// push updates into a GPUI task.
    pub fn start_with_gpui(cx: &mut App) -> Result<Self, PlatformError> {
        let initial = sync_gpui_reduce_motion(cx);
        let monitor = Self::new(|_| {})?;
        if let Ok(mut guard) = monitor.state.lock() {
            *guard = initial;
        }
        Ok(monitor)
    }

    /// Returns the most recently observed `DisplayAccessibilityState`.
    pub fn current(&self) -> DisplayAccessibilityState {
        self.state
            .lock()
            .map(|guard| *guard)
            .unwrap_or_else(|_| read_display_accessibility())
    }

    /// Refreshes state directly from `NSWorkspace` and syncs GPUI's `reduce_motion` flag.
    pub fn refresh_and_sync(&self, cx: &mut App) -> DisplayAccessibilityState {
        let latest = sync_gpui_reduce_motion(cx);
        if let Ok(mut guard) = self.state.lock() {
            *guard = latest;
        }
        self.dirty.store(false, Ordering::Release);
        latest
    }

    /// If macOS posted a display options notification since the last check, syncs `cx.set_reduce_motion`
    /// and returns `Some(new_state)`.
    pub fn sync_if_changed(&self, cx: &mut App) -> Option<DisplayAccessibilityState> {
        if self.dirty.swap(false, Ordering::AcqRel) {
            let latest = self.current();
            cx.set_reduce_motion(latest.reduce_motion);
            Some(latest)
        } else {
            None
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::DisplayAccessibilityState;
    use crate::PlatformError;

    use std::cell::RefCell;

    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSAccessibilityAnnouncementKey, NSAccessibilityAnnouncementRequestedNotification,
        NSAccessibilityNotificationUserInfoKey, NSAccessibilityPostNotificationWithUserInfo,
        NSAccessibilityPriorityKey, NSAccessibilityPriorityLevel, NSAppearance,
        NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSWorkspace,
        NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
    };
    use objc2_foundation::{NSArray, NSDictionary, NSNotification, NSNumber, NSObject, NSString};

    /// Resolves whether an `NSAppearance` is dark, even when macOS Increase Contrast is active
    /// (`NSAppearanceNameAccessibilityHighContrastDarkAqua` / `...VibrantDark`), which
    /// `gpui_platform_macos 0.3.0`'s `window_appearance_from_native` misses.
    pub fn is_dark_appearance(appearance: &NSAppearance) -> bool {
        let candidates =
            unsafe { NSArray::from_slice(&[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]) };
        appearance
            .bestMatchFromAppearancesWithNames(&candidates)
            .is_some_and(|matched| &*matched == unsafe { NSAppearanceNameDarkAqua })
    }

    fn current_system_dark_appearance() -> bool {
        if let Some(mtm) = MainThreadMarker::new() {
            let app = NSApplication::sharedApplication(mtm);
            let effective = app.effectiveAppearance();
            return is_dark_appearance(&effective);
        }
        let current = NSAppearance::currentDrawingAppearance();
        is_dark_appearance(&current)
    }

    /// Reads live macOS Accessibility Display preferences via `NSWorkspace::sharedWorkspace()`.
    pub fn read_display_accessibility() -> DisplayAccessibilityState {
        let workspace = NSWorkspace::sharedWorkspace();
        DisplayAccessibilityState {
            reduce_motion: workspace.accessibilityDisplayShouldReduceMotion(),
            reduce_transparency: workspace.accessibilityDisplayShouldReduceTransparency(),
            increase_contrast: workspace.accessibilityDisplayShouldIncreaseContrast(),
            differentiate_without_color: workspace
                .accessibilityDisplayShouldDifferentiateWithoutColor(),
            invert_colors: workspace.accessibilityDisplayShouldInvertColors(),
            voiceover_enabled: workspace.isVoiceOverEnabled(),
            is_dark_appearance: current_system_dark_appearance(),
        }
    }

    /// Returns the macOS notification name posted on `NSWorkspace.sharedWorkspace().notificationCenter()`
    /// whenever Reduce Motion, Reduce Transparency, or Increase Contrast changes.
    pub fn display_options_notification_name() -> String {
        unsafe { NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification }.to_string()
    }

    /// Posts an immediate VoiceOver announcement via `NSAccessibilityPostNotificationWithUserInfo`.
    pub fn post_voiceover_announcement(mtm: MainThreadMarker, message: &str, assertive: bool) {
        if message.is_empty() {
            return;
        }
        let app = NSApplication::sharedApplication(mtm);
        let priority = if assertive {
            NSAccessibilityPriorityLevel::High
        } else {
            NSAccessibilityPriorityLevel::Medium
        };
        let text = NSString::from_str(message);
        let priority_num = NSNumber::new_isize(priority.0);

        unsafe {
            let keys: [&NSAccessibilityNotificationUserInfoKey; 2] =
                [NSAccessibilityAnnouncementKey, NSAccessibilityPriorityKey];
            let values: [&AnyObject; 2] = [
                &*(text.as_ref() as *const NSString as *const AnyObject),
                &*(priority_num.as_ref() as *const NSNumber as *const AnyObject),
            ];
            let user_info = NSDictionary::from_slices(&keys, &values);
            NSAccessibilityPostNotificationWithUserInfo(
                &*(app.as_ref() as *const NSApplication as *const AnyObject),
                NSAccessibilityAnnouncementRequestedNotification,
                Some(&user_info),
            );
        }
    }

    struct ObserverIvars {
        callback: RefCell<Box<dyn Fn() + Send + Sync>>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "KinoDisplayA11yObserver"]
        #[ivars = ObserverIvars]
        struct KinoDisplayA11yObserver;

        impl KinoDisplayA11yObserver {
            #[unsafe(method(displayOptionsDidChange:))]
            fn display_options_did_change(&self, _notification: &NSNotification) {
                (self.ivars().callback.borrow())();
            }
        }
    );

    impl KinoDisplayA11yObserver {
        fn new(callback: impl Fn() + Send + Sync + 'static) -> Retained<Self> {
            let this = Self::alloc().set_ivars(ObserverIvars {
                callback: RefCell::new(Box::new(callback)),
            });
            unsafe { msg_send![super(this), init] }
        }
    }

    pub(super) struct ObserverHandle {
        observer: Retained<KinoDisplayA11yObserver>,
    }

    impl Drop for ObserverHandle {
        fn drop(&mut self) {
            let center = NSWorkspace::sharedWorkspace().notificationCenter();
            unsafe {
                center.removeObserver(&self.observer);
            }
        }
    }

    pub(super) fn install_display_options_observer(
        callback: impl Fn() + Send + Sync + 'static,
    ) -> Result<ObserverHandle, PlatformError> {
        let observer = KinoDisplayA11yObserver::new(callback);
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        unsafe {
            center.addObserver_selector_name_object(
                &observer,
                sel!(displayOptionsDidChange:),
                Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
                None,
            );
        }
        Ok(ObserverHandle { observer })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_accessibility_state_defaults_and_window_backdrop() {
        let mut state = DisplayAccessibilityState::default();
        assert_eq!(
            state.window_background_appearance(true),
            WindowBackgroundAppearance::Blurred
        );
        assert_eq!(
            state.window_background_appearance(false),
            WindowBackgroundAppearance::Opaque
        );

        state.reduce_transparency = true;
        assert_eq!(
            state.window_background_appearance(true),
            WindowBackgroundAppearance::Opaque
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_macos_display_accessibility_and_notification_name() {
        let state = read_display_accessibility();
        let _ = (
            state.reduce_motion,
            state.reduce_transparency,
            state.increase_contrast,
            state.differentiate_without_color,
            state.invert_colors,
            state.voiceover_enabled,
            state.is_dark_appearance,
        );
        let notification = display_options_notification_name();
        assert!(
            notification.contains("AccessibilityDisplayOptionsDidChange"),
            "unexpected notification name: {notification}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn high_contrast_dark_appearance_is_detected_as_dark() {
        use objc2_app_kit::{
            NSAppearance, NSAppearanceNameAccessibilityHighContrastAqua,
            NSAppearanceNameAccessibilityHighContrastDarkAqua, NSAppearanceNameAqua,
            NSAppearanceNameDarkAqua,
        };

        let dark = unsafe { NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua) }
            .expect("DarkAqua appearance exists");
        assert!(is_dark_appearance(&dark));

        let hc_dark = unsafe {
            NSAppearance::appearanceNamed(NSAppearanceNameAccessibilityHighContrastDarkAqua)
        }
        .expect("HighContrastDarkAqua appearance exists");
        assert!(
            is_dark_appearance(&hc_dark),
            "High-Contrast Dark Aqua must resolve as dark appearance"
        );

        let light = unsafe { NSAppearance::appearanceNamed(NSAppearanceNameAqua) }
            .expect("Aqua appearance exists");
        assert!(!is_dark_appearance(&light));

        let hc_light =
            unsafe { NSAppearance::appearanceNamed(NSAppearanceNameAccessibilityHighContrastAqua) }
                .expect("HighContrastAqua appearance exists");
        assert!(!is_dark_appearance(&hc_light));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn display_accessibility_monitor_subscribes_and_drops_cleanly() {
        let monitor = DisplayAccessibilityMonitor::new(|_| {}).expect("monitor creation");
        let snapshot = monitor.current();
        let _ = snapshot.reduce_motion;
        drop(monitor);
    }

    #[test]
    fn live_region_element_sets_accesskit_role_live_label_and_value() {
        let polite = LiveRegionElement::polite("presence-live", "Agent status", "Render finished");
        assert_eq!(polite.a11y_role(), Some(accesskit::Role::Status));
        assert_eq!(polite.politeness(), accesskit::Live::Polite);

        let mut polite_node = accesskit::Node::new(accesskit::Role::Status);
        polite.write_a11y_info(&mut polite_node);
        assert_eq!(polite_node.live(), Some(accesskit::Live::Polite));
        assert_eq!(polite_node.label(), Some("Agent status"));
        assert_eq!(polite_node.value(), Some("Render finished"));

        let assertive =
            LiveRegionElement::assertive("export-alert", "Export alert", "Export failed");
        let mut assertive_node = accesskit::Node::new(accesskit::Role::Status);
        assertive.write_a11y_info(&mut assertive_node);
        assert_eq!(assertive_node.live(), Some(accesskit::Live::Assertive));
        assert_eq!(assertive_node.label(), Some("Export alert"));
        assert_eq!(assertive_node.value(), Some("Export failed"));
    }

    #[test]
    fn presence_announcer_tracks_sequence_and_builds_live_region() {
        let mut announcer = PresenceAnnouncer::new();
        assert_eq!(announcer.sequence(), 0);

        announcer.announce("Agent added title layer", false, false);
        assert_eq!(announcer.sequence(), 1);
        assert_eq!(
            announcer.current_message().as_ref(),
            "Agent added title layer"
        );

        let region = announcer.live_region("presence", "Agent activity");
        let mut node = accesskit::Node::new(accesskit::Role::Status);
        region.write_a11y_info(&mut node);
        assert_eq!(node.value(), Some("Agent added title layer"));
        assert_eq!(node.live(), Some(accesskit::Live::Polite));

        // Repeating the same message increments sequence cleanly without panicking.
        announcer.announce("Agent added title layer", true, false);
        assert_eq!(announcer.sequence(), 2);
        let region2 = announcer.live_region("presence", "Agent activity");
        let mut node2 = accesskit::Node::new(accesskit::Role::Status);
        region2.write_a11y_info(&mut node2);
        assert_eq!(node2.live(), Some(accesskit::Live::Assertive));
    }

    #[test]
    fn presence_announcer_ignores_empty_messages() {
        let mut announcer = PresenceAnnouncer::new();
        announcer.announce("", false, false);
        assert_eq!(announcer.sequence(), 0);
        assert_eq!(announcer.current_message().as_ref(), "");
    }
}
