//! The Mac permissions dialog (`OverlayState::Permissions`): a tile per permission, one button
//! that asks for all of them in turn, live checks, and a single restart at the end.

use gpui::{
    App, Div, ElementId, FontWeight, MouseButton, SharedString, Window, div, prelude::*, px,
};
use kino_platform::{FolderKind, FolderStatus, PermissionKind, PermissionStatus};

use crate::cinema::{self, ButtonSize, SlabTone, ink, slab};
use crate::overlays::{OverlayEvent, overlay_glass_sheet};
use crate::settings_icons::{Icon, icon};
use crate::state::AppState;
use crate::theme::{BundledFonts, KinoTheme};

fn sid(text: String) -> ElementId {
    ElementId::Name(SharedString::from(text))
}

fn permission_icon(kind: PermissionKind) -> Icon {
    match kind {
        PermissionKind::ScreenRecording => Icon::Display,
        PermissionKind::InputMonitoring => Icon::Keyboard,
        PermissionKind::Accessibility => Icon::Cursor,
        PermissionKind::Microphone => Icon::Mic,
        PermissionKind::Notifications => Icon::Bell,
    }
}

/// Where one permission stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TileTone {
    /// Granted and active in this process.
    On,
    /// Toggled on in System Settings, waiting for one relaunch.
    NeedsRelaunch,
    /// Explicitly denied in macOS; clicking opens System Settings.
    Denied,
    /// Unavailable in this build (e.g. Notifications outside a .app bundle).
    Unavailable,
    /// Not enabled yet; clicking prompts or opens System Settings.
    Off,
}

/// Renders the permissions dialog in the middle of the window.
#[allow(clippy::too_many_arguments)]
pub fn render_permissions_overlay<F>(
    state: &AppState,
    window_w: f32,
    _window_h: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    travel_y: f32,
    on_event: F,
) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let panel_w = (window_w - 32.0).clamp(380.0, 680.0);
    let perms = &state.permissions;
    let all_core_ready = perms.all_core_ready();
    let any_folder_unchecked = FolderKind::ALL
        .into_iter()
        .any(|f| perms.folder_status(f) == FolderStatus::NotChecked);
    let anything_left = !all_core_ready || any_folder_unchecked;

    let any_pending_restart = PermissionKind::ALL.into_iter().any(|k| {
        state.permissions_pending_restart.contains(&k)
            && perms.status(k) != PermissionStatus::Allowed
    });
    let any_system_settings_off = [
        PermissionKind::ScreenRecording,
        PermissionKind::InputMonitoring,
        PermissionKind::Accessibility,
    ]
    .into_iter()
    .any(|k| perms.status(k).is_actionable());

    let tone_of = |kind: PermissionKind| -> TileTone {
        match perms.status(kind) {
            PermissionStatus::Allowed | PermissionStatus::NotRequired => TileTone::On,
            PermissionStatus::Unavailable => TileTone::Unavailable,
            PermissionStatus::Denied => TileTone::Denied,
            PermissionStatus::NotAsked => {
                if state.permissions_pending_restart.contains(&kind) {
                    TileTone::NeedsRelaunch
                } else {
                    TileTone::Off
                }
            }
        }
    };

    let active_perm = state.permissions_active_step;
    let active_folder = state.permissions_active_folder;

    // Row 1: the three System Settings privacy toggles.
    let system_row = div()
        .w_full()
        .flex()
        .flex_row()
        .gap(px(10.0))
        .child(render_perm_tile(
            PermissionKind::ScreenRecording,
            tone_of(PermissionKind::ScreenRecording),
            active_perm == Some(PermissionKind::ScreenRecording),
            106.0,
            theme,
            on_event.clone(),
        ))
        .child(render_perm_tile(
            PermissionKind::InputMonitoring,
            tone_of(PermissionKind::InputMonitoring),
            active_perm == Some(PermissionKind::InputMonitoring),
            106.0,
            theme,
            on_event.clone(),
        ))
        .child(render_perm_tile(
            PermissionKind::Accessibility,
            tone_of(PermissionKind::Accessibility),
            active_perm == Some(PermissionKind::Accessibility),
            106.0,
            theme,
            on_event.clone(),
        ));

    // Row 2: the two instant macOS dialog permissions.
    let instant_row = div()
        .w_full()
        .flex()
        .flex_row()
        .gap(px(10.0))
        .child(render_perm_tile(
            PermissionKind::Microphone,
            tone_of(PermissionKind::Microphone),
            active_perm == Some(PermissionKind::Microphone),
            106.0,
            theme,
            on_event.clone(),
        ))
        .child(render_perm_tile(
            PermissionKind::Notifications,
            tone_of(PermissionKind::Notifications),
            active_perm == Some(PermissionKind::Notifications),
            106.0,
            theme,
            on_event.clone(),
        ));

    // Row 3: Desktop, Documents, Downloads folder tiles.
    let folder_row = div()
        .w_full()
        .flex()
        .flex_row()
        .gap(px(10.0))
        .child(render_folder_tile(
            FolderKind::Desktop,
            perms.folder_status(FolderKind::Desktop),
            active_folder == Some(FolderKind::Desktop),
            theme,
            on_event.clone(),
        ))
        .child(render_folder_tile(
            FolderKind::Documents,
            perms.folder_status(FolderKind::Documents),
            active_folder == Some(FolderKind::Documents),
            theme,
            on_event.clone(),
        ))
        .child(render_folder_tile(
            FolderKind::Downloads,
            perms.folder_status(FolderKind::Downloads),
            active_folder == Some(FolderKind::Downloads),
            theme,
            on_event.clone(),
        ));

    // Primary footer CTA: one obvious next action at every point in the flow.
    let mut footer_left = div().flex().flex_row().items_center().gap(px(8.0));
    if state.permissions_autopilot {
        let on_next = on_event.clone();
        footer_left = footer_left.child(
            cinema::button("perm-next", "Next step", theme)
                .size(ButtonSize::Large)
                .lit(0.75)
                .on_click(move |_, window, cx| {
                    on_next(OverlayEvent::AdvancePermissionsAutopilot, window, cx);
                }),
        );
    } else if anything_left {
        let on_all = on_event.clone();
        footer_left = footer_left.child(
            cinema::button("perm-allow-all", "Allow all", theme)
                .size(ButtonSize::Large)
                .lit(0.75)
                .on_click(move |_, window, cx| {
                    on_all(OverlayEvent::StartPermissionsAutopilot, window, cx);
                }),
        );
    } else if any_pending_restart && state.permissions_can_relaunch {
        let on_relaunch = on_event.clone();
        footer_left = footer_left.child(
            cinema::button("perm-relaunch", "Relaunch kino", theme)
                .size(ButtonSize::Large)
                .lit(0.75)
                .on_click(move |_, window, cx| {
                    on_relaunch(OverlayEvent::RelaunchApp, window, cx);
                }),
        );
    } else {
        let on_done = on_event.clone();
        footer_left = footer_left.child(
            cinema::button("perm-done", "Done", theme)
                .size(ButtonSize::Large)
                .lit(0.75)
                .on_click(move |_, window, cx| {
                    on_done(OverlayEvent::SkipPermissions, window, cx);
                }),
        );
    }

    if any_pending_restart
        && state.permissions_can_relaunch
        && (anything_left || state.permissions_autopilot)
    {
        let on_relaunch = on_event.clone();
        footer_left = footer_left.child(
            cinema::button("perm-relaunch-alt", "Relaunch kino", theme)
                .size(ButtonSize::Large)
                .on_click(move |_, window, cx| {
                    on_relaunch(OverlayEvent::RelaunchApp, window, cx);
                }),
        );
    }

    let mut footer_right = div().flex().flex_row().items_center().gap(px(8.0));
    if state.permissions_can_relaunch && (any_system_settings_off || any_pending_restart) {
        let on_reveal = on_event.clone();
        footer_right = footer_right.child(
            cinema::button("perm-reveal-app", "Reveal kino.app", theme)
                .size(ButtonSize::Large)
                .on_click(move |_, window, cx| {
                    on_reveal(OverlayEvent::RevealAppBundle, window, cx);
                }),
        );
    }
    if anything_left || any_pending_restart {
        let on_skip = on_event.clone();
        footer_right = footer_right.child(
            cinema::button("perm-later", "Later", theme)
                .size(ButtonSize::Large)
                .on_click(move |_, window, cx| {
                    on_skip(OverlayEvent::SkipPermissions, window, cx);
                }),
        );
    }

    let mut header = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(30.0))
                .font_weight(FontWeight::BOLD)
                .child(crate::reach::says("Mac permissions")),
        );

    if let Some(hint) = state.permissions_hint.as_deref() {
        header = header.child(
            div()
                .text_size(px(15.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(crate::reach::says(hint.to_string())),
        );
    }

    let on_backdrop = on_event;
    div()
        .absolute()
        .inset_0()
        .bg(theme.modal_backdrop())
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_backdrop(OverlayEvent::Close, window, cx);
        })
        .child(
            crate::reach::dialog(
                overlay_glass_sheet(theme, 24.0, travel_y),
                "Mac permissions",
            )
            .w(px(panel_w))
            .p(px(28.0))
            .gap(px(10.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().pb(px(4.0)).child(header))
            .child(system_row)
            .child(instant_row)
            .child(folder_row)
            .child(
                div()
                    .w_full()
                    .pt(px(8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(footer_left)
                    .child(footer_right),
            ),
        )
}

/// One thing kino may ask for: its picture, its name and where it stands. Lit when it is on, with
/// a ring while it is the one being asked for; `event` is what a click sends.
struct AccessTile {
    key: String,
    height: f32,
    title: &'static str,
    mark: Icon,
    word: &'static str,
    on: bool,
    active_step: bool,
    event: Option<OverlayEvent>,
}

fn access_tile<F>(tile: AccessTile, theme: &KinoTheme, on_event: F) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    const RADIUS: f32 = 14.0;
    let color = ink(theme);
    let light = cinema::rest_glow(theme).opacity(if theme.mode.is_dark() { 0.2 } else { 0.28 });
    let marks = div()
        .flex()
        .items_center()
        .justify_between()
        .child(icon(tile.mark, 20.0, color))
        .when(tile.on, |el| el.child(icon(Icon::Check, 16.0, color)));
    let words = div()
        .flex()
        .flex_col()
        .whitespace_nowrap()
        .child(
            div()
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .overflow_hidden()
                .text_ellipsis()
                .child(tile.title),
        )
        .child(div().text_size(px(14.0)).child(tile.word));
    let inner = div()
        .size_full()
        .p(px(14.0))
        .rounded(px(RADIUS))
        .when(tile.on, |el| el.bg(light))
        .flex()
        .flex_col()
        .justify_between()
        .child(marks)
        .child(words)
        .child(crate::motion::presence(
            sid(format!("{}-asking", tile.key)),
            tile.active_step,
            move |t| {
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(RADIUS))
                    .border_2()
                    .border_color(color.opacity(t))
            },
        ));
    let el = slab(SlabTone::Shade, theme)
        .id(sid(tile.key.clone()))
        .size_full()
        .rounded(px(RADIUS));
    let place = div().flex_1().min_w(px(0.0)).h(px(tile.height));
    let Some(event) = tile.event else {
        return place.child(el.relative().child(inner));
    };
    let el = el
        .role(gpui::Role::Button)
        .aria_label(tile.title)
        .on_click(move |_, window, cx| on_event(event.clone(), window, cx));
    place.child(cinema::lit_box(
        sid(format!("{}-light", tile.key)),
        el,
        RADIUS,
        cinema::rest_glow(theme),
        0.0,
        theme,
        inner,
    ))
}

fn render_perm_tile<F>(
    kind: PermissionKind,
    tone: TileTone,
    active_step: bool,
    height: f32,
    theme: &KinoTheme,
    on_event: F,
) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let (word, event) = match tone {
        TileTone::On => ("On", None),
        TileTone::NeedsRelaunch => (
            "On after a restart",
            Some(OverlayEvent::OpenPermissionSettings(kind)),
        ),
        TileTone::Denied => (
            "Off in System Settings",
            Some(OverlayEvent::OpenPermissionSettings(kind)),
        ),
        TileTone::Unavailable => ("Installed app only", None),
        TileTone::Off => ("Off", Some(OverlayEvent::RequestPermission(kind))),
    };
    let tile = AccessTile {
        key: format!("perm-tile-{}", kind.id()),
        height,
        title: kind.title(),
        mark: permission_icon(kind),
        word,
        on: tone == TileTone::On,
        active_step,
        event,
    };
    access_tile(tile, theme, on_event)
}

fn render_folder_tile<F>(
    folder: FolderKind,
    status: FolderStatus,
    active_step: bool,
    theme: &KinoTheme,
    on_event: F,
) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let (word, on, event) = match status {
        FolderStatus::Allowed | FolderStatus::NotRequired => ("On", true, None),
        FolderStatus::Missing => ("No such folder", false, None),
        FolderStatus::Denied => (
            "Off in System Settings",
            false,
            Some(OverlayEvent::OpenFolderSettings),
        ),
        _ => (
            "Off",
            false,
            Some(OverlayEvent::RequestFolderAccess(folder)),
        ),
    };
    let tile = AccessTile {
        key: format!("perm-folder-{}", folder.id()),
        height: 106.0,
        title: folder.label(),
        mark: Icon::Folder,
        word,
        on,
        active_step,
        event,
    };
    access_tile(tile, theme, on_event)
}
