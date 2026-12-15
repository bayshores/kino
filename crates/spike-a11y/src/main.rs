//! Spike D: GPUI 0.3.0 + AccessKit 0.24.1 macOS VoiceOver & Reduced Motion audit.
//!
//! Exercises:
//! 1. Native GPUI 0.3.0 accessibility annotations on buttons, toggles, timeline rows,
//!    scrub sliders, and status lines.
//! 2. A custom GPUI `Element` (`LiveRegionElement`) that sets `accesskit::Live` and
//!    `accesskit::Node::set_value`, which `accesskit_macos 0.26.3` translates into
//!    `NSAccessibilityAnnouncementRequestedNotification`.
//! 3. Safe macOS `NSWorkspace` display accessibility reads (`Reduce Motion`,
//!    `Reduce Transparency`, `Increase Contrast`, `Differentiate Without Color`,
//!    `Invert Colors`, `isVoiceOverEnabled`) plus `NSAccessibilityPostNotificationWithUserInfo`
//!    for immediate/repeated VoiceOver announcements (e.g. `PresenceAnnouncer`).
//! 4. GPUI `App::reduce_motion` / `set_reduce_motion` and `WindowAppearance` observation.

use gpui::{
    AccessibleAction, AnyElement, App, Bounds, Context, Element, ElementId, FocusHandle,
    GlobalElementId, InspectorElementId, LayoutId, Orientation, Pixels, Render, Role, SharedString,
    Toggled, Window, WindowBounds, WindowOptions, accesskit, div, prelude::*, px, rgb, size, text,
};

/// Snapshot of macOS System Settings -> Accessibility -> Display flags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayAccessibilityState {
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
    pub differentiate_without_color: bool,
    pub invert_colors: bool,
    pub voiceover_enabled: bool,
}

#[cfg(target_os = "macos")]
pub mod macos_a11y {
    use super::DisplayAccessibilityState;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{
        NSAccessibilityAnnouncementKey, NSAccessibilityAnnouncementRequestedNotification,
        NSAccessibilityNotificationUserInfoKey, NSAccessibilityPostNotificationWithUserInfo,
        NSAccessibilityPriorityKey, NSAccessibilityPriorityLevel, NSAppearance,
        NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSWorkspace,
        NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
    };
    use objc2_foundation::{MainThreadMarker, NSArray, NSDictionary, NSNumber, NSString};

    /// Reads live macOS Accessibility Display preferences via `NSWorkspace::sharedWorkspace()`.
    ///
    /// Safe to call from any thread; AppKit documents these `NSWorkspace` properties as
    /// thread-safe getters backed by CoreGraphics/UniversalAccess preferences.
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
        }
    }

    /// Returns the macOS notification name posted on `NSWorkspace.sharedWorkspace().notificationCenter()`
    /// whenever Reduce Motion, Reduce Transparency, or Increase Contrast changes.
    pub fn display_options_notification_name() -> String {
        unsafe { NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification }.to_string()
    }

    /// Resolves whether an `NSAppearance` is dark, even when macOS Increase Contrast is active
    /// (`NSAppearanceNameAccessibilityHighContrastDarkAqua` / `...VibrantDark`), which
    /// `gpui_platform_macos 0.3.0`'s `window_appearance_from_native` currently misses.
    pub fn is_dark_appearance(appearance: &NSAppearance) -> bool {
        let candidates =
            unsafe { NSArray::from_slice(&[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]) };
        appearance
            .bestMatchFromAppearancesWithNames(&candidates)
            .is_some_and(|matched| &*matched == unsafe { NSAppearanceNameDarkAqua })
    }

    /// Posts an immediate VoiceOver announcement through `NSAccessibilityPostNotificationWithUserInfo`.
    ///
    /// Use this in `kino-platform` for `PresenceAnnouncer` when an announcement must fire
    /// immediately or repeat identical wording (since `accesskit_macos` suppresses live-region
    /// updates whose `node.value()` equals the previous frame's value).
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
}

/// Custom GPUI `Element` that exposes an AccessKit live region (`Role::Status` + `Live::Polite`
/// or `Live::Assertive` + `node.set_value(...)`).
///
/// GPUI 0.3.0's `div()` does not expose `.aria_live(...)`, so implementing `Element::write_a11y_info`
/// directly unlocks `accesskit_macos`'s built-in `NSAccessibilityAnnouncementRequestedNotification`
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
        node.set_label(self.label.to_string());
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

#[derive(Clone, Debug)]
struct TimelineRow {
    id: &'static str,
    name: &'static str,
    span_summary: &'static str,
}

/// Minimal Kino-shaped view exercising GPUI 0.3.0 native accessibility APIs across
/// buttons, toggles, timeline rows (with active-descendant focus), scrub slider, and status line.
struct KinoA11yAuditView {
    timeline_focus: FocusHandle,
    playing: bool,
    follow_mode: bool,
    selected_row: usize,
    playhead_seconds: f64,
    duration_seconds: f64,
    status_line: SharedString,
    announcement: SharedString,
    rows: Vec<TimelineRow>,
}

impl KinoA11yAuditView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let timeline_focus = cx.focus_handle();
        window.focus(&timeline_focus, cx);
        Self {
            timeline_focus,
            playing: false,
            follow_mode: false,
            selected_row: 0,
            playhead_seconds: 1.5,
            duration_seconds: 10.0,
            status_line: SharedString::from("Ready at 00:01.5"),
            announcement: SharedString::from("Agent updated title clip"),
            rows: vec![
                TimelineRow {
                    id: "row-title",
                    name: "Opening Title",
                    span_summary: "0.0s to 3.0s",
                },
                TimelineRow {
                    id: "row-hero",
                    name: "Product Shot",
                    span_summary: "3.0s to 8.0s",
                },
                TimelineRow {
                    id: "row-music",
                    name: "Background Music",
                    span_summary: "0.0s to 10.0s",
                },
            ],
        }
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        self.playing = !self.playing;
        self.status_line = if self.playing {
            SharedString::from("Playing at 00:01.5")
        } else {
            SharedString::from("Paused at 00:01.5")
        };
        cx.notify();
    }

    fn toggle_follow(&mut self, cx: &mut Context<Self>) {
        self.follow_mode = !self.follow_mode;
        self.announcement = if self.follow_mode {
            SharedString::from("Follow mode on")
        } else {
            SharedString::from("Follow mode off")
        };
        cx.notify();
    }

    fn step_playhead(&mut self, delta: f64, cx: &mut Context<Self>) {
        self.playhead_seconds = (self.playhead_seconds + delta).clamp(0.0, self.duration_seconds);
        self.status_line = SharedString::from(format!("Playhead at {:.1}s", self.playhead_seconds));
        cx.notify();
    }
}

impl Render for KinoA11yAuditView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row_count = self.rows.len();
        let play_label = if self.playing { "Pause" } else { "Play" };

        div()
            .id("kino-audit-root")
            .role(Role::Application)
            .accessibility_id("kino.stage.root")
            .aria_label("Kino Accessibility Audit")
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .bg(rgb(0x0a0a0a))
            .text_color(rgb(0xf4f4f5))
            // 1. Transport toolbar: buttons + toggle switch
            .child(
                div()
                    .id("transport-toolbar")
                    .role(Role::Toolbar)
                    .aria_label("Playback controls")
                    .aria_orientation(Orientation::Horizontal)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("play-button")
                            .focusable()
                            .tab_stop(true)
                            .role(Role::Button)
                            .accessibility_id("kino.transport.play")
                            .aria_label(play_label)
                            .aria_description("Start or pause preview playback")
                            .aria_keyshortcuts("Space")
                            .px_3()
                            .h(px(34.0))
                            .flex()
                            .items_center()
                            .bg(rgb(0xf7d417))
                            .text_color(rgb(0x121212))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx)))
                            .child(text!(play_label)),
                    )
                    .child(
                        div()
                            .id("undo-button")
                            .focusable()
                            .tab_stop(true)
                            .role(Role::Button)
                            .accessibility_id("kino.transport.undo")
                            .aria_label("Undo last change")
                            .aria_keyshortcuts("Meta+Z")
                            .px_3()
                            .h(px(34.0))
                            .flex()
                            .items_center()
                            .bg(rgb(0x1f1f23))
                            .child(text!("Undo")),
                    )
                    .child(
                        div()
                            .id("follow-toggle")
                            .focusable()
                            .tab_stop(true)
                            .role(Role::Switch)
                            .accessibility_id("kino.stage.follow")
                            .aria_label("Follow agent edits")
                            .aria_description("Jump playhead to the clip the agent just edited")
                            .aria_toggled(if self.follow_mode {
                                Toggled::True
                            } else {
                                Toggled::False
                            })
                            .px_3()
                            .h(px(34.0))
                            .flex()
                            .items_center()
                            .bg(rgb(0x1f1f23))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_follow(cx)))
                            .child(text!("Follow")),
                    ),
            )
            // 2. Timeline scrubber (Slider with Increment / Decrement a11y actions)
            .child(
                div()
                    .id("timeline-scrubber")
                    .focusable()
                    .tab_stop(true)
                    .role(Role::Slider)
                    .accessibility_id("kino.timeline.scrubber")
                    .aria_label("Playhead position")
                    .aria_orientation(Orientation::Horizontal)
                    .aria_numeric_value(self.playhead_seconds)
                    .aria_min_numeric_value(0.0)
                    .aria_max_numeric_value(self.duration_seconds)
                    .aria_numeric_value_step(0.5)
                    .aria_value(SharedString::from(format!("{:.1}s", self.playhead_seconds)))
                    .on_a11y_action(AccessibleAction::Increment, {
                        let entity = cx.entity().downgrade();
                        move |_, _, cx| {
                            entity
                                .update(cx, |this, cx| this.step_playhead(0.5, cx))
                                .ok();
                        }
                    })
                    .on_a11y_action(AccessibleAction::Decrement, {
                        let entity = cx.entity().downgrade();
                        move |_, _, cx| {
                            entity
                                .update(cx, |this, cx| this.step_playhead(-0.5, cx))
                                .ok();
                        }
                    })
                    .h(px(24.0))
                    .bg(rgb(0x18181b))
                    .child(text!(format!(
                        "{:.1}s / {:.1}s",
                        self.playhead_seconds, self.duration_seconds
                    ))),
            )
            // 3. Timeline rows with container focus + aria_active_descendant on selected row
            .child(
                div()
                    .id("timeline-tracks")
                    .track_focus(&self.timeline_focus)
                    .role(Role::List)
                    .accessibility_id("kino.timeline.tracks")
                    .aria_label("Timeline tracks")
                    .aria_row_count(row_count)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(self.rows.iter().enumerate().map(|(index, row)| {
                        let is_selected = index == self.selected_row;

                        div()
                            .id(row.id)
                            .role(Role::ListItem)
                            .accessibility_id(SharedString::from(format!(
                                "kino.timeline.{}",
                                row.id
                            )))
                            .aria_label(row.name)
                            .aria_description(row.span_summary)
                            .aria_selected(is_selected)
                            .aria_row_index(index + 1)
                            .aria_position_in_set(index + 1)
                            .aria_size_of_set(row_count)
                            .h(px(18.0))
                            .flex()
                            .items_center()
                            .px_2()
                            .when(is_selected, |el| {
                                el.bg(rgb(0x27272a)).aria_active_descendant()
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected_row = index;
                                cx.notify();
                            }))
                            .child(text!(format!("{} ({})", row.name, row.span_summary)))
                    })),
            )
            // 4. Status line + custom polite LiveRegionElement (PresenceAnnouncer)
            .child(
                div()
                    .id("status-bar")
                    .role(Role::Status)
                    .accessibility_id("kino.statusbar")
                    .aria_label("Playback status")
                    .aria_value(self.status_line.clone())
                    .h(px(30.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(text!(self.status_line.clone()))
                    .child(LiveRegionElement::polite(
                        "presence-announcer",
                        "Agent activity",
                        self.announcement.clone(),
                    )),
            )
    }
}

fn main() {
    #[cfg(target_os = "macos")]
    {
        let prefs = macos_a11y::read_display_accessibility();
        println!("spike-a11y macOS NSWorkspace display accessibility:");
        println!("  reduce_motion:               {}", prefs.reduce_motion);
        println!(
            "  reduce_transparency:         {}",
            prefs.reduce_transparency
        );
        println!("  increase_contrast:           {}", prefs.increase_contrast);
        println!(
            "  differentiate_without_color: {}",
            prefs.differentiate_without_color
        );
        println!("  invert_colors:               {}", prefs.invert_colors);
        println!("  voiceover_enabled:           {}", prefs.voiceover_enabled);
        println!(
            "  change_notification:         {}",
            macos_a11y::display_options_notification_name()
        );
    }

    if std::env::args().any(|arg| arg == "--gui") {
        gpui_platform::application().run(|cx: &mut App| {
            #[cfg(target_os = "macos")]
            {
                let prefs = macos_a11y::read_display_accessibility();
                cx.set_reduce_motion(prefs.reduce_motion);
            }
            let bounds = Bounds::centered(None, size(px(640.0), px(360.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(gpui::TitlebarOptions {
                        title: Some("Kino Spike D: Accessibility Audit".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| KinoA11yAuditView::new(window, cx)),
            )
            .detach();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext, WindowAppearance};
    use std::cell::Cell;
    use std::rc::Rc;

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_macos_display_accessibility_flags() {
        let state = macos_a11y::read_display_accessibility();
        // Calling NSWorkspace getters succeeds without panicking and produces valid booleans.
        let _ = (
            state.reduce_motion,
            state.reduce_transparency,
            state.increase_contrast,
            state.differentiate_without_color,
            state.invert_colors,
            state.voiceover_enabled,
        );
        let notification = macos_a11y::display_options_notification_name();
        assert!(
            notification.contains("AccessibilityDisplayOptionsDidChange"),
            "unexpected notification name: {notification}"
        );
    }

    #[test]
    fn live_region_element_sets_accesskit_live_and_value() {
        let polite = LiveRegionElement::polite("live-polite", "Agent status", "Render finished");
        assert_eq!(polite.a11y_role(), Some(accesskit::Role::Status));
        let mut polite_node = accesskit::Node::new(accesskit::Role::Status);
        polite.write_a11y_info(&mut polite_node);
        assert_eq!(polite_node.live(), Some(accesskit::Live::Polite));
        assert_eq!(polite_node.label(), Some("Agent status"));
        assert_eq!(polite_node.value(), Some("Render finished"));

        let assertive =
            LiveRegionElement::assertive("live-urgent", "Export alert", "Export failed");
        let mut assertive_node = accesskit::Node::new(accesskit::Role::Status);
        assertive.write_a11y_info(&mut assertive_node);
        assert_eq!(assertive_node.live(), Some(accesskit::Live::Assertive));
        assert_eq!(assertive_node.value(), Some("Export failed"));
    }

    #[gpui::test]
    fn gpui_reduce_motion_syncs_from_system_flag(cx: &mut TestAppContext) {
        // GPUI 0.3.0 defaults reduce_motion to false; platform glue must sync it on startup.
        cx.read(|app| assert!(!app.reduce_motion()));

        cx.update(|app| app.set_reduce_motion(true));
        cx.read(|app| assert!(app.reduce_motion()));

        #[cfg(target_os = "macos")]
        {
            let system = macos_a11y::read_display_accessibility();
            cx.update(|app| app.set_reduce_motion(system.reduce_motion));
            cx.read(|app| assert_eq!(app.reduce_motion(), system.reduce_motion));
        }
    }

    #[gpui::test]
    fn gpui_window_appearance_observer_registers_cleanly(cx: &mut TestAppContext) {
        let window = cx.add_window(KinoA11yAuditView::new);
        let seen = Rc::new(Cell::new(None));
        let _sub = window
            .update(cx, {
                let seen = seen.clone();
                move |_, window, _| {
                    let initial = window.appearance();
                    assert_eq!(initial, WindowAppearance::Light);
                    window.observe_window_appearance(move |window, _| {
                        seen.set(Some(window.appearance()));
                    })
                }
            })
            .unwrap();
        assert_eq!(seen.get(), None);
    }

    #[gpui::test]
    fn gpui_a11y_tree_exposes_buttons_toggles_timeline_and_status(cx: &mut TestAppContext) {
        let window = cx.add_window(KinoA11yAuditView::new);
        let mut vcx = VisualTestContext::from_window(window.into(), cx);

        // Before a screen reader connects, accessibility is enabled but inactive (zero overhead).
        vcx.update(|window, _| {
            assert!(window.is_a11y_enabled());
            assert!(!window.is_a11y_active());
        });

        // Simulate VoiceOver activating the AccessKit adapter and draw a frame.
        vcx.simulate_accessibility_activation();
        vcx.run_until_parked();

        let tree_json = vcx
            .update(|window, _| {
                assert!(window.is_a11y_active());
                window.debug_a11y_tree_json()
            })
            .expect("expected accessibility tree JSON after activation");

        // Buttons: role, label, description, shortcut, and auto-wired Click + Focus actions.
        assert!(tree_json.contains("\"role\": \"Button\""), "{tree_json}");
        assert!(tree_json.contains("\"label\": \"Play\""), "{tree_json}");
        assert!(
            tree_json.contains("\"description\": \"Start or pause preview playback\""),
            "{tree_json}"
        );
        assert!(
            tree_json.contains("\"keyboard_shortcut\": \"Space\""),
            "{tree_json}"
        );
        assert!(tree_json.contains("\"Click\""), "{tree_json}");
        assert!(tree_json.contains("\"Focus\""), "{tree_json}");

        // Toggle switch: Role::Switch + initial Toggled::False.
        assert!(tree_json.contains("\"role\": \"Switch\""), "{tree_json}");
        assert!(
            tree_json.contains("\"label\": \"Follow agent edits\""),
            "{tree_json}"
        );
        assert!(tree_json.contains("\"toggled\": \"False\""), "{tree_json}");

        // Scrubber slider: Role::Slider + numeric range + custom Increment/Decrement actions.
        assert!(tree_json.contains("\"role\": \"Slider\""), "{tree_json}");
        assert!(tree_json.contains("\"Increment\""), "{tree_json}");
        assert!(tree_json.contains("\"Decrement\""), "{tree_json}");
        assert!(tree_json.contains("\"numeric_value\": 1.5"), "{tree_json}");
        assert!(
            tree_json.contains("\"max_numeric_value\": 10.0"),
            "{tree_json}"
        );

        // Timeline list + rows: row count, position/size in set, selection, active descendant.
        assert!(tree_json.contains("\"role\": \"List\""), "{tree_json}");
        assert!(tree_json.contains("\"role\": \"ListItem\""), "{tree_json}");
        assert!(
            tree_json.contains("\"label\": \"Opening Title\""),
            "{tree_json}"
        );
        assert!(tree_json.contains("\"row_count\": 3"), "{tree_json}");
        assert!(tree_json.contains("\"size_of_set\": 3"), "{tree_json}");
        assert!(tree_json.contains("\"selected\": true"), "{tree_json}");
        assert!(
            !tree_json.contains("\"active_descendant_focus\": null"),
            "expected selected row to claim active_descendant_focus: {tree_json}"
        );

        // Status line + custom LiveRegionElement value.
        assert!(tree_json.contains("\"role\": \"Status\""), "{tree_json}");
        assert!(
            tree_json.contains("\"value\": \"Ready at 00:01.5\""),
            "{tree_json}"
        );
        assert!(
            tree_json.contains("\"value\": \"Agent updated title clip\""),
            "{tree_json}"
        );

        // Mutate state (toggle follow mode + step playhead) and verify the a11y tree updates.
        window
            .update(&mut vcx, |view, _, cx| {
                view.toggle_follow(cx);
                view.step_playhead(0.5, cx);
            })
            .unwrap();
        vcx.run_until_parked();

        let updated_json = vcx
            .update(|window, _| window.debug_a11y_tree_json())
            .expect("expected updated accessibility tree JSON");
        assert!(
            updated_json.contains("\"toggled\": \"True\""),
            "{updated_json}"
        );
        assert!(
            updated_json.contains("\"numeric_value\": 2.0"),
            "{updated_json}"
        );
        assert!(
            updated_json.contains("\"value\": \"Follow mode on\""),
            "{updated_json}"
        );
    }
}
