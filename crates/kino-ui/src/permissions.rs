//! Tactile macOS permissions sheet (`OverlayState::Permissions`): studio tile grid matching
//! kino's Settings language, with one-click Allow all autopilot, live TCC detection, and
//! single-restart ordering.

use gpui::{
    App, Div, ElementId, FontWeight, Hsla, MouseButton, SharedString, Stateful, Window, div, hsla,
    prelude::*, px,
};
use kino_platform::{FolderKind, FolderStatus, PermissionKind, PermissionStatus};

use crate::components::{control_wash, solid_button};
use crate::motion::{hover_tween, mix};
use crate::overlays::{OverlayEvent, overlay_glass_sheet};
use crate::settings::signal_blue;
use crate::settings_icons::{Icon, icon};
use crate::state::AppState;
use crate::theme::{BundledFonts, Geometry, KinoTheme, hex};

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

/// Visual state of one tactile permission tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TileTone {
    /// Granted and active in this process: kino Yellow.
    On,
    /// Toggled on in System Settings, waiting for one relaunch: Signal Blue.
    NeedsRelaunch,
    /// Explicitly denied in macOS; clicking opens System Settings.
    Denied,
    /// Unavailable in this build (e.g. Notifications outside a .app bundle).
    Unavailable,
    /// Not enabled yet; clicking prompts or opens System Settings.
    Off,
}

/// Renders the centered tactile macOS permissions sheet.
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
    let panel_w = (window_w - 32.0).clamp(380.0, 568.0);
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
            fonts,
            on_event.clone(),
        ))
        .child(render_perm_tile(
            PermissionKind::InputMonitoring,
            tone_of(PermissionKind::InputMonitoring),
            active_perm == Some(PermissionKind::InputMonitoring),
            106.0,
            theme,
            fonts,
            on_event.clone(),
        ))
        .child(render_perm_tile(
            PermissionKind::Accessibility,
            tone_of(PermissionKind::Accessibility),
            active_perm == Some(PermissionKind::Accessibility),
            106.0,
            theme,
            fonts,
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
            84.0,
            theme,
            fonts,
            on_event.clone(),
        ))
        .child(render_perm_tile(
            PermissionKind::Notifications,
            tone_of(PermissionKind::Notifications),
            active_perm == Some(PermissionKind::Notifications),
            84.0,
            theme,
            fonts,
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
            solid_button("perm-next", "Next step", false, theme).on_click(move |_, window, cx| {
                on_next(OverlayEvent::AdvancePermissionsAutopilot, window, cx);
            }),
        );
    } else if anything_left {
        let on_all = on_event.clone();
        footer_left = footer_left.child(
            solid_button("perm-allow-all", "Allow all", false, theme).on_click(
                move |_, window, cx| {
                    on_all(OverlayEvent::StartPermissionsAutopilot, window, cx);
                },
            ),
        );
    } else if any_pending_restart && state.permissions_can_relaunch {
        let on_relaunch = on_event.clone();
        footer_left = footer_left.child(
            solid_button("perm-relaunch", "Relaunch kino", false, theme).on_click(
                move |_, window, cx| {
                    on_relaunch(OverlayEvent::RelaunchApp, window, cx);
                },
            ),
        );
    } else {
        let on_done = on_event.clone();
        footer_left = footer_left.child(solid_button("perm-done", "Done", false, theme).on_click(
            move |_, window, cx| {
                on_done(OverlayEvent::SkipPermissions, window, cx);
            },
        ));
    }

    if any_pending_restart
        && state.permissions_can_relaunch
        && (anything_left || state.permissions_autopilot)
    {
        let on_relaunch = on_event.clone();
        footer_left = footer_left.child(
            quiet_button("perm-relaunch-alt", "Relaunch kino", theme).on_click(
                move |_, window, cx| {
                    on_relaunch(OverlayEvent::RelaunchApp, window, cx);
                },
            ),
        );
    }

    let mut footer_right = div().flex().flex_row().items_center().gap(px(8.0));
    if state.permissions_can_relaunch && (any_system_settings_off || any_pending_restart) {
        let on_reveal = on_event.clone();
        footer_right = footer_right.child(
            quiet_button("perm-reveal-app", "Reveal kino.app", theme).on_click(
                move |_, window, cx| {
                    on_reveal(OverlayEvent::RevealAppBundle, window, cx);
                },
            ),
        );
    }
    if anything_left || any_pending_restart {
        let on_skip = on_event.clone();
        footer_right = footer_right.child(quiet_button("perm-later", "Later", theme).on_click(
            move |_, window, cx| {
                on_skip(OverlayEvent::SkipPermissions, window, cx);
            },
        ));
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
                .text_size(px(Geometry::TEXT_SECTION))
                .font_weight(FontWeight::BOLD)
                .text_color(theme.fg0)
                .child("Permissions"),
        );

    if let Some(hint) = state.permissions_hint.as_deref() {
        header = header.child(
            div()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg1)
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(hint.to_string()),
        );
    }

    let sheet_bg = if crate::theme::matte_look() {
        theme.bg0
    } else {
        theme.bg2
    };

    let on_backdrop = on_event;
    div()
        .absolute()
        .inset_0()
        .bg(hsla(0.0, 0.0, 0.0, 0.52))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_backdrop(OverlayEvent::Close, window, cx);
        })
        .child(
            overlay_glass_sheet(theme, 18.0, travel_y)
                .w(px(panel_w))
                .bg(sheet_bg)
                .p(px(20.0))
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

fn quiet_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: &KinoTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(Geometry::BTN_H))
        .px(px(12.0))
        .rounded(px(7.0))
        .bg(theme.bg1)
        .border_1()
        .border_color(theme.line_soft)
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.fg1)
        .whitespace_nowrap()
        .cursor_pointer()
        .child(control_wash(7.0, false, theme))
        .child(label.into())
}

fn render_perm_tile<F>(
    kind: PermissionKind,
    tone: TileTone,
    active_step: bool,
    height: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let theme = *theme;
    let dark = theme.mode.is_dark();
    let blue = signal_blue(&theme);
    let ring_color = if dark { theme.yellow } else { blue };
    let key = kind.id();
    let title = kind.title();
    let mark = permission_icon(kind);
    let clickable = !matches!(tone, TileTone::On | TileTone::Unavailable);
    let fonts = fonts.clone();

    let (base_bg, title_ink, sub_ink, icon_ink, status_word): (
        Hsla,
        Hsla,
        Hsla,
        Hsla,
        &'static str,
    ) = match tone {
        TileTone::On => (
            theme.yellow,
            theme.on_yellow,
            theme.on_yellow.opacity(0.68),
            theme.on_yellow,
            "On",
        ),
        TileTone::NeedsRelaunch => (
            blue,
            hex(0xffffff),
            hex(0xffffff).opacity(0.80),
            hex(0xffffff),
            "Relaunch",
        ),
        TileTone::Denied => (
            theme.bg1,
            theme.fg0,
            theme.needs_orange,
            theme.needs_orange,
            "Settings",
        ),
        TileTone::Unavailable => (theme.bg1, theme.fg1, theme.fg2, theme.fg2, "App only"),
        TileTone::Off => (theme.bg1, theme.fg0, theme.fg2, theme.fg1, "Off"),
    };

    div()
        .flex_1()
        .min_w(px(0.0))
        .h(px(height))
        .child(hover_tween(
            sid(format!("perm-tile-hover-{key}")),
            move |h| {
                let hover = if clickable { h } else { 0.0 };
                let fill = match tone {
                    TileTone::On | TileTone::NeedsRelaunch => base_bg,
                    _ => mix(base_bg, theme.bg2, hover * if dark { 0.7 } else { 0.45 }),
                };
                let rim = if active_step {
                    ring_color
                } else {
                    match tone {
                        TileTone::On | TileTone::NeedsRelaunch => hex(0x000000).opacity(0.0),
                        _ => mix(theme.line_soft, theme.line, hover),
                    }
                };
                let on_click_ev = on_event.clone();

                let mut top_row = div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(icon(mark, 20.0, icon_ink));
                if tone == TileTone::On {
                    top_row = top_row.child(icon(Icon::Check, 16.0, icon_ink));
                }

                let mut card = div()
                    .id(sid(format!("perm-tile-{key}")))
                    .size_full()
                    .p(px(14.0))
                    .rounded(px(14.0))
                    .bg(fill)
                    .border_2()
                    .border_color(rim)
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(top_row)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .font_family(fonts.display.clone())
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(title_ink)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(sub_ink)
                                    .whitespace_nowrap()
                                    .child(status_word),
                            ),
                    );

                if clickable {
                    card = card.cursor_pointer().on_click(move |_, window, cx| {
                        let event = match tone {
                            TileTone::Denied | TileTone::NeedsRelaunch => {
                                OverlayEvent::OpenPermissionSettings(kind)
                            }
                            _ => OverlayEvent::RequestPermission(kind),
                        };
                        on_click_ev(event, window, cx);
                    });
                }
                card
            },
        ))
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
    let theme = *theme;
    let dark = theme.mode.is_dark();
    let ring_color = if dark {
        theme.yellow
    } else {
        signal_blue(&theme)
    };
    let key = folder.id();
    let label = folder.label();
    let is_on = matches!(status, FolderStatus::Allowed | FolderStatus::NotRequired);
    let is_denied = status == FolderStatus::Denied;
    let clickable = !matches!(
        status,
        FolderStatus::Allowed | FolderStatus::NotRequired | FolderStatus::Missing
    );

    let (base_bg, ink, icon_ink) = if is_on {
        (theme.yellow, theme.on_yellow, theme.on_yellow)
    } else if is_denied {
        (theme.bg1, theme.fg0, theme.needs_orange)
    } else {
        (theme.bg1, theme.fg0, theme.fg1)
    };

    div().flex_1().min_w(px(0.0)).h(px(50.0)).child(hover_tween(
        sid(format!("perm-folder-hover-{key}")),
        move |h| {
            let hover = if clickable { h } else { 0.0 };
            let fill = if is_on {
                base_bg
            } else {
                mix(base_bg, theme.bg2, hover * if dark { 0.7 } else { 0.45 })
            };
            let rim = if active_step {
                ring_color
            } else if is_on {
                hex(0x000000).opacity(0.0)
            } else if is_denied {
                theme.needs_orange.opacity(0.65)
            } else {
                mix(theme.line_soft, theme.line, hover)
            };
            let on_click_ev = on_event.clone();

            let mut row = div()
                .id(sid(format!("perm-folder-{key}")))
                .size_full()
                .px(px(12.0))
                .rounded(px(12.0))
                .bg(fill)
                .border_2()
                .border_color(rim)
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(icon(Icon::Folder, 16.0, icon_ink))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(ink)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(label),
                        ),
                );

            if is_on {
                row = row.child(icon(Icon::Check, 15.0, icon_ink));
            }

            if clickable {
                row = row.cursor_pointer().on_click(move |_, window, cx| {
                    let event = if is_denied {
                        OverlayEvent::OpenFolderSettings
                    } else {
                        OverlayEvent::RequestFolderAccess(folder)
                    };
                    on_click_ev(event, window, cx);
                });
            }
            row
        },
    ))
}
