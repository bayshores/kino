//! Guided macOS permissions sheet (`OverlayState::Permissions`): live detection of every
//! system permission kino uses (Screen Recording, Input Monitoring, Accessibility, Microphone,
//! Notifications) plus optional Desktop, Documents, and Downloads folder access.

use gpui::{
    App, Div, ElementId, FontWeight, MouseButton, SharedString, Stateful, Window, div, hsla,
    prelude::*, px, relative,
};
use kino_platform::{FolderKind, FolderStatus, PermissionKind, PermissionStatus};

use crate::components::{ChipTone, badge_chip, control_wash, solid_button};
use crate::overlays::{OverlayEvent, overlay_glass_sheet};
use crate::state::AppState;
use crate::theme::{BundledFonts, Geometry, KinoTheme};

/// Renders the centered macOS permissions setup and status sheet.
#[allow(clippy::too_many_arguments)]
pub fn render_permissions_overlay<F>(
    state: &AppState,
    window_w: f32,
    window_h: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    travel_y: f32,
    on_event: F,
) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let panel_w = (window_w - 32.0).clamp(360.0, 560.0);
    let max_body_h = (window_h - 176.0).clamp(220.0, 560.0);
    let perms = &state.permissions;
    let total = perms.core_total_count();
    let allowed = perms.core_allowed_count();
    let all_ready = perms.all_core_ready();
    let fill_fraction = if total == 0 {
        1.0
    } else {
        (allowed as f32 / total as f32).clamp(0.0, 1.0)
    };

    // Highlight the first still-missing permission as the primary next step.
    let next_to_allow = PermissionKind::ALL.into_iter().find(|&k| {
        perms.status(k) == PermissionStatus::NotAsked
            && !state.permissions_pending_restart.contains(&k)
    });

    let any_pending_restart = PermissionKind::ALL.into_iter().any(|k| {
        state.permissions_pending_restart.contains(&k)
            && perms.status(k) != PermissionStatus::Allowed
    });

    let progress_label: SharedString = if total == 0 || all_ready {
        "All set".into()
    } else {
        format!("{allowed}/{total}").into()
    };
    let progress_color = if total == 0 || all_ready {
        theme.ok
    } else {
        theme.fg0
    };
    let bar_fill_color = if total == 0 || all_ready {
        theme.ok
    } else {
        theme.accent
    };

    let mut core_list = div().w_full().flex().flex_col().gap(px(8.0));
    for kind in PermissionKind::ALL {
        let status = perms.status(kind);
        let pending_restart = state.permissions_pending_restart.contains(&kind)
            && status != PermissionStatus::Allowed;
        let is_next = next_to_allow == Some(kind);
        core_list = core_list.child(render_core_row(
            kind,
            status,
            pending_restart,
            is_next,
            theme,
            fonts,
            on_event.clone(),
        ));
    }

    let mut folder_cards = div().w_full().flex().flex_row().gap(px(8.0));
    for folder in FolderKind::ALL {
        folder_cards = folder_cards.child(render_folder_card(
            folder,
            perms.folder_status(folder),
            theme,
            fonts,
            on_event.clone(),
        ));
    }

    let folders_header = div()
        .w_full()
        .pt(px(16.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_ROW_TITLE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child("Folders"),
        )
        .child(
            div()
                .text_size(px(Geometry::TEXT_MONO_META))
                .text_color(theme.fg_mid)
                .child("Optional. Stops folder popups when importing or exporting."),
        );

    let footer_left: gpui::AnyElement = if any_pending_restart && state.permissions_can_relaunch {
        let on_relaunch = on_event.clone();
        solid_button("perm-relaunch", "Relaunch kino", false, theme)
            .on_click(move |_, window, cx| {
                on_relaunch(OverlayEvent::RelaunchApp, window, cx);
            })
            .into_any_element()
    } else if any_pending_restart {
        div()
            .text_size(px(Geometry::TEXT_MONO_META))
            .text_color(theme.fg_mid)
            .child("Quit and reopen kino to apply changes.")
            .into_any_element()
    } else {
        let on_recheck = on_event.clone();
        perm_button("perm-recheck", "Recheck", false, theme)
            .on_click(move |_, window, cx| {
                on_recheck(OverlayEvent::RecheckPermissions, window, cx);
            })
            .into_any_element()
    };

    let footer_right: gpui::AnyElement = if all_ready {
        let on_done = on_event.clone();
        solid_button("perm-done", "Done", false, theme)
            .on_click(move |_, window, cx| {
                on_done(OverlayEvent::SkipPermissions, window, cx);
            })
            .into_any_element()
    } else {
        let on_skip = on_event.clone();
        perm_button("perm-skip", "Skip for now", false, theme)
            .on_click(move |_, window, cx| {
                on_skip(OverlayEvent::SkipPermissions, window, cx);
            })
            .into_any_element()
    };

    let on_backdrop = on_event;
    div()
        .absolute()
        .inset_0()
        .bg(hsla(0.0, 0.0, 0.0, 0.48))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_backdrop(OverlayEvent::Close, window, cx);
        })
        .child(
            overlay_glass_sheet(theme, 20.0, travel_y)
                .w(px(panel_w))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    // Header + progress bar
                    div()
                        .w_full()
                        .px(px(20.0))
                        .pt(px(18.0))
                        .pb(px(14.0))
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .font_family(fonts.display.clone())
                                        .text_size(px(Geometry::TEXT_SECTION))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(theme.fg0)
                                        .child("Mac permissions"),
                                )
                                .child(
                                    div()
                                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                        .text_color(theme.fg_mid)
                                        .child(
                                            "Turn these on once so macOS stops interrupting your edits.",
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .h(px(4.0))
                                        .rounded(px(999.0))
                                        .bg(theme.line_soft)
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .h_full()
                                                .w(relative(fill_fraction))
                                                .rounded(px(999.0))
                                                .bg(bar_fill_color),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family(fonts.mono.clone())
                                        .text_size(px(Geometry::TEXT_MONO_META))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(progress_color)
                                        .child(progress_label),
                                ),
                        ),
                )
                .child(
                    // Scrollable middle body (fits without scroll at standard heights)
                    div()
                        .id("permissions-scroll")
                        .w_full()
                        .max_h(px(max_body_h))
                        .overflow_y_scroll()
                        .px(px(20.0))
                        .pb(px(16.0))
                        .flex()
                        .flex_col()
                        .child(core_list)
                        .child(folders_header)
                        .child(folder_cards),
                )
                .child(
                    // Pinned footer
                    div()
                        .w_full()
                        .px(px(20.0))
                        .py(px(14.0))
                        .border_t_1()
                        .border_color(theme.line_soft)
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

/// Framed button for permission actions: always clearly clickable with uniform 30px height and
/// crisp right-edge alignment in both dark and light matte themes.
fn perm_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let (bg, fg, border) = if primary {
        (theme.solid, theme.on_solid, theme.solid)
    } else {
        (theme.bg2, theme.fg0, theme.line)
    };
    div()
        .id(id)
        .h(px(30.0))
        .px(px(12.0))
        .rounded(px(7.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .whitespace_nowrap()
        .cursor_pointer()
        .child(control_wash(7.0, primary, theme))
        .child(label.into())
}

fn render_core_row<F>(
    kind: PermissionKind,
    status: PermissionStatus,
    pending_restart: bool,
    is_next: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let bar_color = if status.is_ready() {
        theme.ok
    } else if pending_restart || status == PermissionStatus::Denied {
        theme.needs_orange
    } else {
        theme.fg2
    };
    let title_color = if status == PermissionStatus::Unavailable {
        theme.fg_mid
    } else {
        theme.fg0
    };

    let right_control: gpui::AnyElement = match status {
        PermissionStatus::Allowed => {
            badge_chip("Allowed", ChipTone::Ok, theme, fonts).into_any_element()
        }
        PermissionStatus::NotRequired => {
            badge_chip("Ready", ChipTone::Ok, theme, fonts).into_any_element()
        }
        PermissionStatus::Unavailable => {
            badge_chip("Installed app", ChipTone::Neutral, theme, fonts).into_any_element()
        }
        PermissionStatus::Denied => {
            let id = format!("perm-open-{}", kind.id());
            perm_button(id, "Open Settings", false, theme)
                .on_click(move |_, window, cx| {
                    on_event(OverlayEvent::OpenPermissionSettings(kind), window, cx);
                })
                .into_any_element()
        }
        PermissionStatus::NotAsked if pending_restart => {
            let id = format!("perm-settings-{}", kind.id());
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(badge_chip("Restart kino", ChipTone::Yellow, theme, fonts))
                .child(
                    perm_button(id, "Settings", false, theme).on_click(move |_, window, cx| {
                        on_event(OverlayEvent::OpenPermissionSettings(kind), window, cx);
                    }),
                )
                .into_any_element()
        }
        PermissionStatus::NotAsked => {
            let id = format!("perm-allow-{}", kind.id());
            perm_button(id, "Allow", is_next, theme)
                .on_click(move |_, window, cx| {
                    on_event(OverlayEvent::RequestPermission(kind), window, cx);
                })
                .into_any_element()
        }
    };

    div()
        .w_full()
        .h(px(56.0))
        .px(px(12.0))
        .rounded(px(Geometry::RADIUS_CHROME))
        .bg(theme.bg1)
        .border_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(3.0))
                        .h(px(26.0))
                        .flex_shrink_0()
                        .rounded(px(999.0))
                        .bg(bar_color),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(Geometry::TEXT_ROW_TITLE))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(title_color)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(kind.title()),
                        )
                        .child(
                            div()
                                .text_size(px(Geometry::TEXT_MONO_META))
                                .text_color(theme.fg_mid)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(kind.description()),
                        ),
                ),
        )
        .child(div().flex_shrink_0().child(right_control))
}

fn render_folder_card<F>(
    folder: FolderKind,
    status: FolderStatus,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let bar_color = match status {
        FolderStatus::Allowed | FolderStatus::NotRequired => theme.ok,
        FolderStatus::Denied => theme.needs_orange,
        FolderStatus::NotChecked | FolderStatus::Missing => theme.fg2,
    };

    let action: gpui::AnyElement = match status {
        FolderStatus::Allowed => {
            badge_chip("Allowed", ChipTone::Ok, theme, fonts).into_any_element()
        }
        FolderStatus::NotRequired => {
            badge_chip("Ready", ChipTone::Ok, theme, fonts).into_any_element()
        }
        FolderStatus::Missing => {
            badge_chip("Missing", ChipTone::Neutral, theme, fonts).into_any_element()
        }
        FolderStatus::Denied => {
            let id = format!("perm-folder-settings-{}", folder.id());
            perm_button(id, "Settings", false, theme)
                .on_click(move |_, window, cx| {
                    on_event(OverlayEvent::OpenFolderSettings, window, cx);
                })
                .into_any_element()
        }
        FolderStatus::NotChecked => {
            let id = format!("perm-folder-allow-{}", folder.id());
            perm_button(id, "Allow", false, theme)
                .on_click(move |_, window, cx| {
                    on_event(OverlayEvent::RequestFolderAccess(folder), window, cx);
                })
                .into_any_element()
        }
    };

    div()
        .flex_1()
        .min_w(px(0.0))
        .h(px(78.0))
        .px(px(12.0))
        .py(px(10.0))
        .rounded(px(Geometry::RADIUS_CHROME))
        .bg(theme.bg1)
        .border_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_col()
        .justify_between()
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(3.0))
                        .h(px(14.0))
                        .flex_shrink_0()
                        .rounded(px(999.0))
                        .bg(bar_color),
                )
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg0)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(folder.label()),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(30.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .child(action),
        )
}
