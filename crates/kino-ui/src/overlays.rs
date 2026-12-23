//! Menus and dialogs rendered above the active workspace without navigating away.
//!
//! Covers all 7 `OverlayState` variants: `Palette` (every kino command), `Shortcuts`,
//! `Share`, `ProjectSwitcher`, `RenderMenu`, `Confirm`, and `DropTarget`.
//! Every one stands on the same surface, `overlay_glass_sheet`, and a click outside closes it.

use gpui::{
    App, Div, FontWeight, Hsla, MouseButton, SharedString, Stateful, Window, div, prelude::*, px,
};

use crate::cinema::{self, ButtonSize, SlabTone, choice_row, ink, slab};
use crate::input::{FOCUS_RING, input_border_color, render_editable_line};
use crate::motion::{MotionSpec, tween_on};
use crate::reach::Reach;
use crate::state::{
    AppState, ChatMessage, CloseOverlay, GoProjects, GoSettings, GoYourVideo, OpenTools,
    OverlayState, ProjectMeta, RewindScope, ShareLinkItem, StartRender, ToggleFollowAgent,
    ToggleShortcuts, ToggleTheme, format_short_time,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};
use crate::topbar::TopbarEvent;
use crate::ui_rules::{ControlRole, claim_control};

/// Single searchable command in the `Cmd+K` / `:` Command Palette.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaletteCommand {
    pub id: &'static str,
    pub words: &'static str,
    pub hint: &'static str,
    pub keys: Option<&'static str>,
}

/// Returns all kino catalog commands reflecting live `held` and `follow_agent` state.
pub fn palette_commands(state: &AppState) -> Vec<PaletteCommand> {
    let comparing = (state.decision.as_ref()).is_some_and(|open| open.kind.compares_options());
    vec![
        PaletteCommand {
            id: "chat",
            words: "chat",
            hint: "Chat with your agent and inline work steps",
            keys: Some("2"),
        },
        PaletteCommand {
            id: "notes",
            words: "notes",
            hint: "Frame-pinned notes and share-link comments",
            keys: None,
        },
        PaletteCommand {
            id: "activity",
            words: "activity",
            hint: "Agent tool calls, edits, and inspected frames",
            keys: None,
        },
        PaletteCommand {
            id: "checks",
            words: "checks",
            hint: "Quality findings on your video",
            keys: None,
        },
        PaletteCommand {
            id: "seen",
            words: "seen",
            hint: "Frames the agent looked at",
            keys: None,
        },
        PaletteCommand {
            id: "transcript",
            words: "transcript",
            hint: "Every raw tool call",
            keys: Some("t"),
        },
        PaletteCommand {
            id: "agents",
            words: "agents",
            hint: "Your agents and their settings",
            keys: Some("F2"),
        },
        PaletteCommand {
            id: "references",
            words: "references",
            hint: "This video's saved references",
            keys: None,
        },
        PaletteCommand {
            id: "tools",
            words: "tools",
            hint: "Add a tool to your note",
            keys: Some("F4"),
        },
        PaletteCommand {
            id: "projects",
            words: "projects",
            hint: "Open, duplicate, or trash videos",
            keys: None,
        },
        PaletteCommand {
            id: "theme",
            words: "theme",
            hint: "Switch between dark and light themes",
            keys: None,
        },
        PaletteCommand {
            id: "storyboard",
            words: "storyboard",
            hint: "View the proportional shot storyboard",
            keys: None,
        },
        PaletteCommand {
            id: "try",
            words: "try options",
            hint: if comparing {
                "Compare options for one moment"
            } else {
                "No options to compare now"
            },
            keys: None,
        },
        PaletteCommand {
            id: "variants",
            words: "variants",
            hint: if comparing {
                "Compare and pick a visual variant"
            } else {
                "No options to compare now"
            },
            keys: None,
        },
        PaletteCommand {
            id: "render",
            words: "render",
            hint: "Export a final MP4 of this video",
            keys: Some("r"),
        },
        PaletteCommand {
            id: "draft",
            words: "export draft",
            hint: "Export a fast preview MP4",
            keys: None,
        },
        PaletteCommand {
            id: "cancel",
            words: "cancel render",
            hint: if state.voice.active_render.is_some() {
                "Stop the active export"
            } else {
                "No export is running now"
            },
            keys: Some("x"),
        },
        PaletteCommand {
            id: "shares",
            words: "shares",
            hint: "Create or revoke share links",
            keys: None,
        },
        PaletteCommand {
            id: "hold",
            words: if state.held { "release" } else { "hold" },
            hint: if state.held {
                "Allow agent edits again"
            } else {
                "Pause agent edits"
            },
            keys: Some("h"),
        },
        PaletteCommand {
            id: "auto",
            words: "auto",
            hint: "Ask less often",
            keys: None,
        },
        PaletteCommand {
            id: "ask",
            words: "ask",
            hint: "Ask before big steps",
            keys: None,
        },
        PaletteCommand {
            id: "follow",
            words: "follow",
            hint: if state.follow_agent {
                "Follow agent is on, turn off"
            } else {
                "Follow agent is off, turn on"
            },
            keys: Some("f"),
        },
        PaletteCommand {
            id: "settings",
            words: "settings",
            hint: "General, agents, video, approvals, advanced",
            keys: Some("Cmd+,"),
        },
        PaletteCommand {
            id: "shortcuts",
            words: "shortcuts",
            hint: "Every keyboard shortcut",
            keys: Some("?"),
        },
        PaletteCommand {
            id: "permissions",
            words: "permissions",
            hint: "Check and allow macOS permissions",
            keys: None,
        },
        PaletteCommand {
            id: "safe",
            words: "safe area",
            hint: "Toggle action and title safe guides",
            keys: Some("s"),
        },
        PaletteCommand {
            id: "grid",
            words: "grid",
            hint: "Toggle rule-of-thirds alignment grid",
            keys: Some("g"),
        },
        PaletteCommand {
            id: "boxes",
            words: "layer bounds",
            hint: "Toggle active layer bounding boxes",
            keys: Some("b"),
        },
        PaletteCommand {
            id: "rewind",
            words: "rewind",
            hint: "Roll back chat and video to an earlier note",
            keys: Some("Esc Esc"),
        },
    ]
}

/// Filters all kino catalog commands against `query` (case-insensitive substring match).
pub fn filter_palette_commands(state: &AppState, query: &str) -> Vec<PaletteCommand> {
    let q = query.trim().trim_start_matches(':').to_ascii_lowercase();
    palette_commands(state)
        .into_iter()
        .filter(|cmd| {
            q.is_empty()
                || cmd.words.to_ascii_lowercase().contains(&q)
                || cmd.hint.to_ascii_lowercase().contains(&q)
                || cmd.id.to_ascii_lowercase().contains(&q)
        })
        .collect()
}

/// The note in a typed "hold <note>" command ("hold keep the logo"), if the words are one.
pub fn hold_note(typed: &str) -> Option<String> {
    let typed = typed.trim().trim_start_matches(':').trim_start();
    let (word, rest) = typed.split_once(char::is_whitespace)?;
    let note = rest.trim();
    (word.eq_ignore_ascii_case("hold") && !note.is_empty()).then(|| note.to_string())
}

/// Interactive events emitted by active utility overlays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverlayEvent {
    Close,
    RunCommand(String),
    SelectShareRole(String),
    FocusShareLabel,
    CreateShareLink {
        role: String,
    },
    CopyShareLink(String),
    RevokeShareLink(String),
    SwitchProject(String),
    NewVideo,
    AllProjects,
    AddFiles,
    StartExport(String),
    ConfirmAction(String),
    RequestPermission(kino_platform::PermissionKind),
    OpenPermissionSettings(kino_platform::PermissionKind),
    RequestFolderAccess(kino_platform::FolderKind),
    OpenFolderSettings,
    RecheckPermissions,
    RelaunchApp,
    SkipPermissions,
    StartPermissionsAutopilot,
    AdvancePermissionsAutopilot,
    RevealAppBundle,
    /// A row of the title's menu that does what a button of the old top bar did.
    Topbar(TopbarEvent),
}

/// One action offered in step 2 of Rewind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindOption {
    pub scope: RewindScope,
    pub label: &'static str,
    pub detail: &'static str,
}

/// User notes that can be rewound to, newest first.
pub fn rewindable_messages(state: &AppState) -> Vec<&ChatMessage> {
    state
        .chat_messages
        .iter()
        .rev()
        .filter(|m| m.is_user && !m.id.starts_with("note-") && m.id != "streaming")
        .collect()
}

/// Available rewind options for `msg` given the project's current revision.
pub fn rewind_options_for(msg: &ChatMessage, current_rev: u64) -> Vec<RewindOption> {
    if msg.project_rev.is_some() {
        let mut options = vec![RewindOption {
            scope: RewindScope::VideoAndChat,
            label: "Restore video and chat",
            detail: "Undo video edits after this note and edit it.",
        }];
        if msg.project_rev != Some(current_rev) {
            options.push(RewindOption {
                scope: RewindScope::VideoOnly,
                label: "Restore video only",
                detail: "Undo video edits after this note, keep the chat.",
            });
        }
        options.push(RewindOption {
            scope: RewindScope::ChatOnly,
            label: "Rewind chat only",
            detail: "Keep the video as it is and edit this note.",
        });
        options
    } else {
        vec![RewindOption {
            scope: RewindScope::ChatOnly,
            label: "Rewind chat only",
            detail: "No video snapshot for this older note.",
        }]
    }
}

/// A menu row that fades and settles into place a moment after the row above it, so an
/// opening menu unfolds from the button instead of appearing whole.
fn menu_row_entrance<E: gpui::Styled + IntoElement + 'static>(
    id: impl Into<gpui::ElementId>,
    row_index: usize,
    row: E,
) -> crate::motion::Entrance<E> {
    let delay = std::time::Duration::from_millis(24 * row_index.min(8) as u64);
    crate::motion::entrance(id, row)
        .duration(std::time::Duration::from_millis(200))
        .rise(-6.0)
        .delay(delay)
}

/// A row or box that fades and rises a little when it first shows (a link just made, a row
/// added to a list).
fn item_entrance<E: gpui::Styled + IntoElement + 'static>(
    id: impl Into<gpui::ElementId>,
    item: E,
) -> crate::motion::Entrance<E> {
    crate::motion::entrance(id, item)
        .duration(MotionSpec::ITEM_ENTER)
        .rise(MotionSpec::ITEM_RISE_PX)
}

/// How much a small menu dims the app behind it. None in the matte look: the menu's own
/// surface and shadow separate it, and a dim flash on every menu click reads as heavy.
fn menu_dim() -> f32 {
    if crate::theme::matte_look() {
        0.0
    } else {
        0.28
    }
}

/// The fill of everything that stands over the page: nearly solid, so words stay crisp, with a
/// little of the window's light coming through.
pub(crate) fn sheet_fill(theme: &KinoTheme) -> Hsla {
    let fill = match theme.mode {
        ThemeMode::Dark => hexa(0x10161df8),
        ThemeMode::Light => hexa(0xf6f8faf8),
    };
    if theme.reduce_transparency {
        fill.opacity(1.0)
    } else {
        fill
    }
}

/// The keys of a shortcut, beside what it does.
fn key_cap(keys: impl Into<SharedString>, theme: &KinoTheme) -> Div {
    div()
        .flex_shrink_0()
        .h(px(24.0))
        .px(px(8.0))
        .rounded(px(7.0))
        .bg(cinema::soft_fill(theme))
        .flex()
        .items_center()
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(keys.into())
}

/// The light on the picked row of a menu, `t` of it (0 to 1).
pub(crate) fn picked_fill(theme: &KinoTheme, t: f32) -> Hsla {
    let strength = if theme.mode.is_dark() { 0.2 } else { 0.28 };
    cinema::rest_glow(theme).opacity(strength * t)
}

/// A box to type in.
fn field(theme: &KinoTheme) -> Div {
    slab(SlabTone::Shade, theme).rounded(px(12.0))
}

/// The soft shadow under a sheet, `t` of it (0 to 1).
pub(crate) fn sheet_shadow(theme: &KinoTheme, t: f32) -> Vec<gpui::BoxShadow> {
    let dark = theme.mode.is_dark();
    vec![gpui::BoxShadow {
        color: hex(0x000000).opacity(if dark { 0.55 } else { 0.18 } * t),
        offset: gpui::point(px(0.0), px(18.0)),
        blur_radius: px(48.0),
        spread_radius: px(-6.0),
        inset: false,
    }]
}

/// The surface of every menu, popover and dialog. `travel_y` is the open and close motion: the
/// sheet sits that many pixels off its resting place (0 at rest).
pub(crate) fn overlay_glass_sheet(theme: &KinoTheme, radius: f32, travel_y: f32) -> Div {
    div()
        .relative()
        .rounded(px(radius))
        .mt(px(travel_y))
        .bg(sheet_fill(theme))
        .shadow(sheet_shadow(theme, 1.0))
        .text_color(ink(theme))
        .overflow_hidden()
        .flex()
        .flex_col()
}

/// Renders the active overlay with default GPUI action dispatch, or `None` when closed.
pub fn render_overlay(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    window_h: f32,
) -> Option<Div> {
    render_overlay_with(
        state,
        theme,
        fonts,
        window_w,
        window_h,
        |event, window, cx| match event {
            OverlayEvent::Close => window.dispatch_action(Box::new(CloseOverlay), cx),
            OverlayEvent::NewVideo | OverlayEvent::SwitchProject(_) => {
                window.dispatch_action(Box::new(GoYourVideo), cx);
            }
            OverlayEvent::AllProjects => window.dispatch_action(Box::new(GoProjects), cx),
            OverlayEvent::StartExport(_) => window.dispatch_action(Box::new(StartRender), cx),
            OverlayEvent::RunCommand(cmd) => match cmd.as_str() {
                "theme" => window.dispatch_action(Box::new(ToggleTheme), cx),
                "projects" => window.dispatch_action(Box::new(GoProjects), cx),
                "tools" => window.dispatch_action(Box::new(OpenTools), cx),
                "settings" | "agents" => window.dispatch_action(Box::new(GoSettings), cx),
                "shortcuts" => window.dispatch_action(Box::new(ToggleShortcuts), cx),
                "render" | "draft" => window.dispatch_action(Box::new(StartRender), cx),
                "follow" => window.dispatch_action(Box::new(ToggleFollowAgent), cx),
                _ => window.dispatch_action(Box::new(CloseOverlay), cx),
            },
            _ => window.dispatch_action(Box::new(CloseOverlay), cx),
        },
    )
}

/// Renders the active overlay and routes interactive clicks through `on_event`.
pub fn render_overlay_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    window_h: f32,
    on_event: F,
) -> Option<Div>
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    render_overlay_interactive(
        state,
        theme,
        fonts,
        window_w,
        window_h,
        "",
        false,
        state.palette_selected_index,
        on_event,
    )
}

/// Renders the active overlay with live Share label text, focus, and palette selection index.
#[allow(clippy::too_many_arguments)]
pub fn render_overlay_interactive<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    window_h: f32,
    share_label: &str,
    share_label_focused: bool,
    palette_selected: usize,
    on_event: F,
) -> Option<Div>
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    render_overlay_moving(
        state,
        theme,
        fonts,
        window_w,
        window_h,
        share_label,
        share_label_focused,
        palette_selected,
        0.0,
        on_event,
    )
}

/// Renders the active overlay, `travel_y` pixels on its way in or out.
#[allow(clippy::too_many_arguments)]
pub fn render_overlay_moving<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    window_h: f32,
    share_label: &str,
    share_label_focused: bool,
    palette_selected: usize,
    travel_y: f32,
    on_event: F,
) -> Option<Div>
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    match &state.overlay {
        OverlayState::None => None,
        OverlayState::Palette { query } => Some(render_palette(
            state,
            query,
            palette_selected,
            window_w,
            window_h,
            theme,
            travel_y,
            on_event,
        )),
        OverlayState::Shortcuts => Some(render_shortcuts(
            window_w, window_h, theme, fonts, travel_y, on_event,
        )),
        OverlayState::Permissions => Some(crate::permissions::render_permissions_overlay(
            state, window_w, window_h, theme, fonts, travel_y, on_event,
        )),
        OverlayState::Share => Some(render_share_popover(
            state,
            share_label,
            share_label_focused,
            window_w,
            window_h,
            theme,
            fonts,
            travel_y,
            on_event,
        )),
        OverlayState::ProjectSwitcher => Some(render_project_switcher(
            state, window_w, theme, travel_y, on_event,
        )),
        OverlayState::RenderMenu => Some(render_render_menu(window_w, theme, travel_y, on_event)),
        OverlayState::Confirm {
            title,
            detail,
            confirm_label,
            action_id,
        } => Some(render_confirm_dialog(
            title,
            detail,
            confirm_label,
            action_id,
            window_w,
            theme,
            fonts,
            travel_y,
            on_event,
        )),
        // Rewind shows in the chat, in place of the note box (`rewind_inline`).
        OverlayState::Rewind { .. } => None,
        OverlayState::DropTarget => Some(render_drop_target(theme, fonts, travel_y, on_event)),
    }
}

/// How long the palette's highlight takes to move to another row (quick, for held arrow keys).
pub(crate) const PALETTE_PICK: std::time::Duration = std::time::Duration::from_millis(140);

#[allow(clippy::too_many_arguments)]
fn render_palette<F>(
    state: &AppState,
    query: &str,
    palette_selected: usize,
    window_w: f32,
    window_h: f32,
    theme: &KinoTheme,
    travel_y: f32,
    on_event: F,
) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let matches = filter_palette_commands(state, query);
    let total_matches = matches.len();
    let active_idx = if total_matches == 0 {
        0
    } else {
        palette_selected.min(total_matches - 1)
    };
    let panel_w = (window_w - 32.0).clamp(300.0, 640.0);
    let row_h = 40.0_f32;
    let visible_rows = ((window_h - 240.0) / (row_h + 2.0))
        .floor()
        .clamp(6.0, 11.0);
    let max_list_h = visible_rows * (row_h + 2.0) + 10.0;

    let mut list = div()
        .id("palette-commands-scroll")
        .w_full()
        .h(px(max_list_h))
        .flex_shrink_0()
        .overflow_y_scroll()
        .px(px(8.0))
        .py(px(6.0))
        .flex()
        .flex_col()
        .gap(px(2.0));

    if matches.is_empty() {
        list = list.child(
            div()
                .w_full()
                .px(px(12.0))
                .py(px(20.0))
                .text_size(px(16.0))
                .child(format!("No commands match \"{query}\".")),
        );
    } else {
        for (idx, cmd) in matches.into_iter().enumerate() {
            let cmd_id = cmd.id.to_string();
            let on_run = on_event.clone();
            let selected = idx == active_idx;
            let hover_wash =
                (!selected).then(|| crate::components::control_wash(10.0, false, theme));
            let keys = cmd.keys.map(|keys| key_cap(keys, theme));
            let row_theme = *theme;
            let row_id = SharedString::from(format!("palette-cmd-{}", cmd.id));
            let name = format!("{}, {}", cmd.words, cmd.hint);
            // The highlight fades from the old row to the new one (arrow keys or pointer).
            let eased_row = tween_on("palette-pick", selected, move |t| {
                let row = div()
                    .id(row_id)
                    .role(gpui::Role::ListBoxOption)
                    .aria_label(name)
                    .aria_selected(selected)
                    .relative()
                    .w_full()
                    .h(px(row_h))
                    .flex_shrink_0()
                    .px(px(12.0))
                    .rounded(px(10.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .cursor_pointer()
                    .bg(picked_fill(&row_theme, t))
                    .on_click(move |_, window, cx| {
                        on_run(OverlayEvent::RunCommand(cmd_id.clone()), window, cx);
                    })
                    .children(hover_wash);
                row.child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.0))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(16.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(cmd.words),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(px(14.0))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(cmd.hint),
                        ),
                )
                .children(keys)
            })
            .duration(PALETTE_PICK);
            // A row that newly matches the typed words fades in; rows that stay keep still.
            list = list.child(
                crate::motion::entrance(
                    SharedString::from(format!("palette-enter-{}", cmd.id)),
                    div().w_full().flex_shrink_0().child(eased_row),
                )
                .rise(0.0)
                .duration(MotionSpec::ITEM_ENTER),
            );
        }
    }

    let on_backdrop = on_event.clone();
    let on_close = on_event;
    div()
        .absolute()
        .inset_0()
        .bg(theme.modal_backdrop())
        .flex()
        .items_start()
        .justify_center()
        .pt(px(72.0))
        .px(px(16.0))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_backdrop(OverlayEvent::Close, window, cx);
        })
        .child(
            crate::reach::dialog(overlay_glass_sheet(theme, 20.0, travel_y), "Search")
                .w(px(panel_w))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div().w_full().p(px(10.0)).child(
                        field(theme)
                            .w_full()
                            .h(px(52.0))
                            .pl(px(16.0))
                            .pr(px(9.0))
                            .text_size(px(18.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(div().flex_1().min_w(px(0.0)).child(render_editable_line(
                                query,
                                "What do you want to do?",
                                true,
                                ink(theme),
                                theme,
                            )))
                            .child(
                                cinema::button("palette-close", "Esc", theme)
                                    .size(ButtonSize::Small)
                                    .spoken("Close")
                                    .on_click(move |_, window, cx| {
                                        on_close(OverlayEvent::Close, window, cx);
                                    }),
                            ),
                    ),
                )
                .child(list)
                // Where the open palette sits, for the steady check in `tests/headless_render.rs`.
                .child(crate::motion::remember_place("steady:Palette")),
        )
}

fn render_shortcuts<F>(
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
    let panel_w = (window_w - 32.0).clamp(320.0, 860.0);
    let max_body_h = (window_h - 140.0).clamp(220.0, 660.0);
    let two_cols = panel_w >= 580.0;

    let groups: [(&str, &[(&str, &str)]); 6] = [
        (
            "Playback",
            &[
                ("Play or pause", "Space"),
                ("Step one frame", ", / ."),
                ("Jump to start", "0"),
                ("Render final MP4", "r"),
                ("Cancel active render", "x"),
            ],
        ),
        (
            "Stage",
            &[
                ("Follow agent", "f"),
                ("Pause or resume agent", "h"),
                ("Toggle safe area", "s"),
                ("Toggle alignment grid", "g"),
                ("Toggle layer bounds", "b"),
                ("Previous or next scene", "{ / }"),
                ("Full quality frame", "o"),
            ],
        ),
        (
            "Panels",
            &[
                ("Focus stage", "1"),
                ("Show or hide notes", "2"),
                ("Focus timeline", "3"),
                ("Raw tool calls", "t"),
                ("Mark changes as seen", "l"),
                ("Review older or newer turn", "[ / ]"),
                ("Zoom video", "+ / _"),
                ("Filter the log", "/"),
                ("Zoom the timeline", "< / >"),
            ],
        ),
        (
            "Navigation",
            &[
                ("Return to your video", "F1"),
                ("Agents", "F2"),
                ("Add a tool", "F4"),
                ("Command palette", "Cmd+K / :"),
            ],
        ),
        (
            "Editing",
            &[
                ("Undo last edit", "Cmd+Z / u"),
                ("Stop agent", "Esc"),
                ("Rewind to an earlier note", "Esc Esc"),
                ("Approve decision", "a"),
                ("Redo decision", "d"),
                ("Close overlay", "Esc"),
                ("Toggle shortcuts", "?"),
            ],
        ),
        (
            "Timeline",
            &[
                ("Select multiple", "Cmd+Click / Shift+Click / Drag"),
                ("Select all clips", "Cmd+A"),
                ("Delete selected", "Backspace"),
                ("Split at playhead", "S / Cmd+B"),
                ("Duplicate selected", "Cmd+D"),
                ("Mute or hide", "M"),
            ],
        ),
    ];

    let group_cards: Vec<Div> = groups
        .into_iter()
        .map(|(title, rows)| render_shortcut_group(title, rows, theme, fonts))
        .collect();

    let body = if two_cols {
        let mut left = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(22.0));
        let mut right = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(22.0));
        for (i, card) in group_cards.into_iter().enumerate() {
            if i % 2 == 0 {
                left = left.child(card);
            } else {
                right = right.child(card);
            }
        }
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(40.0))
            .child(left)
            .child(right)
    } else {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .children(group_cards)
    };

    let on_backdrop = on_event.clone();
    div()
        .absolute()
        .inset_0()
        .bg(theme.modal_backdrop())
        .flex()
        .items_center()
        .justify_center()
        .p(px(16.0))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_backdrop(OverlayEvent::Close, window, cx);
        })
        .child(
            crate::reach::dialog(overlay_glass_sheet(theme, 20.0, travel_y), "Shortcuts")
                .w(px(panel_w))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w_full()
                        .px(px(32.0))
                        .pt(px(26.0))
                        .pb(px(18.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_family(fonts.display.clone())
                                .text_size(px(30.0))
                                .font_weight(FontWeight::BOLD)
                                .child(crate::reach::says("Shortcuts")),
                        )
                        .child(
                            cinema::button("shortcuts-close", "Done", theme)
                                .size(ButtonSize::Medium)
                                .on_click(move |_, window, cx| {
                                    on_event(OverlayEvent::Close, window, cx);
                                }),
                        ),
                )
                .child(
                    div()
                        .id("shortcuts-scroll")
                        .w_full()
                        .max_h(px(max_body_h))
                        .overflow_y_scroll()
                        .px(px(32.0))
                        .pb(px(28.0))
                        .child(body),
                ),
        )
}

fn render_shortcut_group(
    title: &'static str,
    rows: &[(&'static str, &'static str)],
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let rows = rows.iter().map(|&(what, keys)| {
        div()
            .id(what)
            .role(gpui::Role::Label)
            .aria_value(format!("{what}: {keys}"))
            .w_full()
            .min_h(px(32.0))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(15.0))
                    .child(what),
            )
            .child(key_cap(keys, theme))
    });
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .pb(px(4.0))
                .font_family(fonts.display.clone())
                .text_size(px(20.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(crate::reach::says(title)),
        )
        .children(rows)
}

/// The Share dialog: who may do what with a link, a label, and the links made so far.
#[allow(clippy::too_many_arguments)]
fn render_share_popover<F>(
    state: &AppState,
    share_label: &str,
    share_label_focused: bool,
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
    let pop_w = (window_w - 32.0).clamp(300.0, 520.0);
    let max_links_h = (window_h - 340.0).clamp(120.0, 260.0);
    let can_comment = state.share_role.eq_ignore_ascii_case("comment");
    let role_name = |comment: bool| if comment { "Comment" } else { "Watch" };
    let on_backdrop = on_event.clone();
    let on_close = on_event.clone();
    let on_role = on_event.clone();
    let on_focus_label = on_event.clone();
    let on_create = on_event.clone();
    let create_role = role_name(can_comment).to_string();

    let role_switcher = div().w_full().mt(px(18.0)).child(
        choice_row(
            "share-role",
            "What a link lets people do",
            ["Watch", "Watch and comment"],
            usize::from(can_comment),
            theme,
        )
        .on_pick(move |i, window, cx| {
            let role = role_name(i == 1).to_string();
            on_role(OverlayEvent::SelectShareRole(role), window, cx);
        }),
    );

    let mut panel = crate::reach::dialog(overlay_glass_sheet(theme, 20.0, travel_y), "Share")
        .w(px(pop_w))
        .p(px(28.0))
        // No flex gap: rows that ease in carry their own top space (`.mt` / `.pt` of 14).
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(30.0))
                        .font_weight(FontWeight::BOLD)
                        .child(crate::reach::says("Share")),
                )
                .child(
                    cinema::button("share-close", "Done", theme)
                        .size(ButtonSize::Medium)
                        .on_click(move |_, window, cx| {
                            on_close(OverlayEvent::Close, window, cx);
                        }),
                ),
        )
        .child(role_switcher)
        .child(
            div()
                .w_full()
                .mt(px(14.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child({
                    let label = share_label.to_string();
                    // The focus rim eases in and out over the field and takes no room.
                    let rim = input_border_color(true, theme);
                    field(theme)
                        .id("share-label-input")
                        .relative()
                        .w_full()
                        .h(px(52.0))
                        .px(px(16.0))
                        .text_size(px(16.0))
                        .flex()
                        .items_center()
                        .cursor_text()
                        .on_click(move |_, window, cx| {
                            on_focus_label(OverlayEvent::FocusShareLabel, window, cx);
                        })
                        .child(render_editable_line(
                            &label,
                            "Name this link, if you like",
                            share_label_focused,
                            ink(theme),
                            theme,
                        ))
                        .child(
                            crate::components::steady_rim(
                                "share-label-rim",
                                share_label_focused,
                                12.0,
                                rim,
                            )
                            .duration(FOCUS_RING),
                        )
                })
                .child(
                    cinema::button("share-create-link", "Create link", theme)
                        .size(ButtonSize::Large)
                        .lit(0.75)
                        .wide()
                        .on_click(move |_, window, cx| {
                            on_create(
                                OverlayEvent::CreateShareLink {
                                    role: create_role.clone(),
                                },
                                window,
                                cx,
                            );
                        }),
                ),
        );

    // The new link's box grows in (and the panel with it) instead of popping in. It keeps its
    // words while it eases away.
    {
        let (theme, on_event) = (*theme, on_event.clone());
        panel = panel.child(crate::motion::presence_keep_h(
            "share-created",
            state.share_last_created_url.clone(),
            move |created_url, t| {
                let copy_url = created_url.clone();
                let on_copy_new = on_event.clone();
                div().w_full().pt(px(14.0)).opacity(t).child(item_entrance(
                    SharedString::from(format!("share-created-{created_url}")),
                    field(&theme)
                        .w_full()
                        .p(px(16.0))
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_size(px(16.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Your new link. It is shown only once."),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_size(px(14.0))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(created_url),
                        )
                        .child(
                            cinema::button("share-copy-created", "Copy link", &theme)
                                .size(ButtonSize::Medium)
                                .on_click(move |_, window, cx| {
                                    on_copy_new(
                                        OverlayEvent::CopyShareLink(copy_url.clone()),
                                        window,
                                        cx,
                                    );
                                }),
                        ),
                ))
            },
        ));
    }

    // The saved links list grows in the same way.
    {
        let links = state.settings.share_links.clone();
        let (theme, on_event) = (*theme, on_event.clone());
        panel = panel.child(crate::motion::presence_keep_h(
            "share-links",
            (!links.is_empty()).then_some(links),
            move |links, t| {
                let mut links_col = div()
                    .id("share-links-scroll")
                    .w_full()
                    .max_h(px(max_links_h))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(8.0));
                for link in &links {
                    // A link added to the list settles in; the others keep still.
                    links_col = links_col.child(item_entrance(
                        SharedString::from(format!("share-link-{}", link.id)),
                        render_share_link_row(link, &theme, on_event.clone()),
                    ));
                }
                div().w_full().pt(px(14.0)).opacity(t).child(links_col)
            },
        ));
    }

    div()
        .absolute()
        .inset_0()
        .bg(theme.modal_backdrop().opacity(0.65))
        .flex()
        .items_start()
        .justify_center()
        .pt(px(72.0))
        .px(px(16.0))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_backdrop(OverlayEvent::Close, window, cx);
        })
        .child(panel)
}

fn render_share_link_row<F>(link: &ShareLinkItem, theme: &KinoTheme, on_event: F) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let copy_url = link.url.clone();
    let revoke_id = link.id.clone();
    let on_copy = on_event.clone();
    let on_revoke = on_event;
    let line = |size: f32, words: String| {
        div()
            .w_full()
            .text_size(px(size))
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .child(crate::reach::says(words))
    };

    div()
        .w_full()
        .px(px(16.0))
        .py(px(12.0))
        .rounded(px(12.0))
        .bg(cinema::soft_fill(theme))
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .child(
                    line(16.0, format!("{}, {}", link.label, link.role_label))
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(line(14.0, link.url.clone())),
        )
        .child(
            cinema::button(
                SharedString::from(format!("share-copy-{}", link.id)),
                "Copy",
                theme,
            )
            .on_click(move |_, window, cx| {
                on_copy(OverlayEvent::CopyShareLink(copy_url.clone()), window, cx);
            }),
        )
        .child(
            cinema::button(
                SharedString::from(format!("share-revoke-{}", link.id)),
                "Turn off",
                theme,
            )
            .quiet()
            .on_click(move |_, window, cx| {
                on_revoke(OverlayEvent::RevokeShareLink(revoke_id.clone()), window, cx);
            }),
        )
}

fn render_project_switcher<F>(
    state: &AppState,
    window_w: f32,
    theme: &KinoTheme,
    travel_y: f32,
    on_event: F,
) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let pop_w = (window_w - 2.0 * Geometry::PANEL_PAD).clamp(248.0, 320.0);
    let left = crate::motion::place_on_screen(crate::topbar::TITLE_PLACE)
        .map_or(Geometry::MAC_LEFT_PAD, |place| f32::from(place.left()))
        .min(window_w - pop_w - Geometry::PANEL_PAD)
        .max(Geometry::PANEL_PAD);

    let mut recent: Vec<&ProjectMeta> = state
        .projects
        .iter()
        .filter(|p| !p.trashed)
        .take(6)
        .collect();
    // Always keep the currently open active project visible in the switcher even if you opened
    // an older project beyond the top 6 most recently updated ones.
    if !recent.iter().any(|p| p.id == state.project.id)
        && let Some(current) = state
            .projects
            .iter()
            .find(|p| !p.trashed && p.id == state.project.id)
    {
        if recent.len() >= 6 {
            recent.pop();
        }
        recent.insert(0, current);
    }

    let mut list = div().w_full().p(px(6.0)).flex().flex_col().gap(px(2.0));

    for (row_index, project) in recent.into_iter().enumerate() {
        let is_current = project.id == state.project.id;
        let proj_id = project.id.clone();
        let on_pick = on_event.clone();
        let mut row = div()
            .id(SharedString::from(format!("switcher-proj-{}", project.id)))
            .control(
                gpui::Role::MenuItem,
                format!("Open {}", project.title),
                theme,
            )
            .aria_selected(is_current)
            .relative()
            .w_full()
            .h(px(38.0))
            .flex_shrink_0()
            .px(px(12.0))
            .rounded(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                on_pick(OverlayEvent::SwitchProject(proj_id.clone()), window, cx);
            });

        if is_current {
            row = row.bg(picked_fill(theme, 1.0));
        } else {
            row = row.child(crate::components::control_wash(10.0, false, theme));
        }

        list = list.child(menu_row_entrance(
            SharedString::from(format!("switcher-row-in-{}", project.id)),
            row_index,
            row.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(project.title.clone()),
            )
            .child(
                div()
                    .text_size(px(15.0))
                    .child(format_short_time(project.duration_secs)),
            ),
        ));
    }

    let on_backdrop = on_event.clone();
    let on_new = on_event.clone();
    let on_all = on_event.clone();
    let on_brief = on_event.clone();
    let topbar_row = |id, label, key, event: TopbarEvent| {
        let on_event = on_event.clone();
        switcher_action_row(id, label, key, theme, move |w, cx| {
            on_event(OverlayEvent::Topbar(event.clone()), w, cx);
        })
    };
    // What the top bar's buttons over the video did.
    claim_control(ControlRole::FollowAgent, "topbar-follow");
    claim_control(ControlRole::ToggleTimeline, "topbar-timeline");
    claim_control(ControlRole::ToggleNotes, "topbar-notes");
    claim_control(ControlRole::SettingsAccess, "topbar-settings");
    let mut stage_views = vec![topbar_row(
        "topbar-follow",
        if state.follow_agent {
            "Stop following edits"
        } else {
            "Follow edits"
        },
        Some("F"),
        TopbarEvent::ToggleFollowAgent,
    )];
    if state.timeline_ready() {
        stage_views.push(topbar_row(
            "topbar-timeline",
            if state.timeline_open {
                "Hide timeline"
            } else {
                "Show timeline"
            },
            Some("3"),
            TopbarEvent::ToggleTimeline,
        ));
    }
    let panel_shown = state.drawer_open && (!state.drawer_idle_rail || state.drawer_pinned);
    stage_views.push(topbar_row(
        "topbar-notes",
        if panel_shown {
            "Hide the side panel"
        } else {
            "Show the side panel"
        },
        Some("2"),
        TopbarEvent::ToggleDrawer,
    ));
    if !(state.recorder_snapshot.active || state.recording) {
        claim_control(ControlRole::ScreenRecorder, "topbar-record");
        stage_views.push(topbar_row(
            "topbar-record",
            "Record your screen",
            None,
            TopbarEvent::ToggleRecorderPopover,
        ));
    }
    let footer = div()
        .w_full()
        .px(px(6.0))
        .pb(px(6.0))
        .pt(px(8.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .children(stage_views)
        .child(switcher_action_row(
            "switcher-new-video",
            "New video",
            None,
            theme,
            move |w, cx| on_new(OverlayEvent::NewVideo, w, cx),
        ))
        .child(switcher_action_row(
            "switcher-add-files",
            "Add files",
            None,
            theme,
            move |w, cx| on_brief(OverlayEvent::AddFiles, w, cx),
        ))
        .child(switcher_action_row(
            "switcher-all-projects",
            "All videos",
            None,
            theme,
            move |w, cx| on_all(OverlayEvent::AllProjects, w, cx),
        ))
        .child(topbar_row("topbar-home", "Home", None, TopbarEvent::GoHome))
        .child(topbar_row(
            "topbar-settings",
            "Settings",
            None,
            TopbarEvent::OpenSettings,
        ));

    div()
        .absolute()
        .inset_0()
        .bg(theme.modal_backdrop().opacity(menu_dim()))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_backdrop(OverlayEvent::Close, window, cx);
        })
        // The menu unfolds under the title.
        .child(crate::motion::unfold(
            "switcher-unfold",
            crate::reach::dialog(overlay_glass_sheet(theme, 18.0, travel_y), "Projects")
                .absolute()
                .top(px(Geometry::HEAD_MENU_TOP))
                .left(px(left))
                .w(px(pop_w))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(list)
                .child(footer),
        ))
}

fn switcher_action_row<F>(
    id: &'static str,
    label: &'static str,
    key_hint: Option<&'static str>,
    theme: &KinoTheme,
    on_click: F,
) -> Stateful<Div>
where
    F: Fn(&mut Window, &mut App) + 'static,
{
    let mut row = div()
        .id(id)
        .control(gpui::Role::MenuItem, label, theme)
        .w_full()
        .h(px(38.0))
        .px(px(12.0))
        .rounded(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .text_size(px(15.0))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .child(crate::components::control_wash(10.0, false, theme))
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(label);

    if let Some(key) = key_hint {
        row = row.child(key_cap(key, theme));
    }

    row
}

/// The Export menu's rows: id, name, one-line detail.
const EXPORT_CHOICES: [(&str, &str, &str); 6] = [
    ("final-mp4", "Final MP4", "Full quality video"),
    ("draft-mp4", "Draft MP4", "Fast preview export"),
    ("final-gif", "Final GIF", "Looping animation"),
    ("final-webm", "Final WebM", "Web video with alpha"),
    ("final-mov", "Final MOV", "Studio master file"),
    (
        "vector-lottie",
        "Animated vector (.json)",
        "Lightweight vector export",
    ),
];

/// The name the Export menu shows for one of its row ids ("final-mp4" gives "Final MP4").
pub fn export_choice_label(id: &str) -> &str {
    EXPORT_CHOICES
        .iter()
        .find(|(choice, _, _)| *choice == id)
        .map_or(id, |(_, label, _)| *label)
}

fn render_render_menu<F>(window_w: f32, theme: &KinoTheme, travel_y: f32, on_event: F) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let pop_w = (window_w - 16.0).clamp(248.0, 320.0);

    let options = EXPORT_CHOICES;

    let mut list = div().w_full().p(px(6.0)).flex().flex_col().gap(px(2.0));
    for (row_index, (id, label, detail)) in options.iter().copied().enumerate() {
        let on_pick = on_event.clone();
        list = list.child(menu_row_entrance(
            ("render-row-in", row_index),
            row_index,
            div()
                .id(SharedString::from(format!("render-opt-{id}")))
                .control(gpui::Role::MenuItem, format!("{label}, {detail}"), theme)
                .w_full()
                .min_h(px(46.0))
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(10.0))
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(2.0))
                .cursor_pointer()
                .child(crate::components::control_wash(10.0, false, theme))
                .on_click(move |_, window, cx| {
                    on_pick(OverlayEvent::StartExport(id.to_string()), window, cx);
                })
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .child(div().text_size(px(14.0)).child(detail)),
        ));
    }

    let on_backdrop = on_event;
    div()
        .absolute()
        .inset_0()
        .bg(theme.modal_backdrop().opacity(menu_dim()))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_backdrop(OverlayEvent::Close, window, cx);
        })
        // The Export menu unfolds from its top right corner, under the Export button.
        .child(
            crate::motion::unfold(
                "render-menu-unfold",
                crate::reach::dialog(overlay_glass_sheet(theme, 18.0, travel_y), "Export")
                    .absolute()
                    .top(px(Geometry::HEAD_MENU_TOP))
                    .right(px(Geometry::PANEL_PAD))
                    .w(px(pop_w))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(list),
            )
            .corner(crate::motion::MenuCorner::TopRight),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_confirm_dialog<F>(
    title: &str,
    detail: &str,
    confirm_label: &str,
    action_id: &str,
    window_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    travel_y: f32,
    on_event: F,
) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let dialog_w = (window_w - 32.0).clamp(288.0, 480.0);
    let on_backdrop = on_event.clone();
    let on_cancel = on_event.clone();
    let on_confirm = on_event;
    let action_owned = action_id.to_string();

    div()
        .absolute()
        .inset_0()
        .bg(theme.modal_backdrop())
        .flex()
        .items_center()
        .justify_center()
        .p(px(16.0))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_backdrop(OverlayEvent::Close, window, cx);
        })
        .child(
            crate::reach::dialog(
                overlay_glass_sheet(theme, 20.0, travel_y),
                title.to_string(),
            )
            .w(px(dialog_w))
            .p(px(28.0))
            .gap(px(12.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .font_family(fonts.display.clone())
                    .text_size(px(28.0))
                    .line_height(gpui::relative(1.2))
                    .font_weight(FontWeight::BOLD)
                    .child(crate::reach::says(title.to_string())),
            )
            .child(
                div()
                    .text_size(px(17.0))
                    .child(crate::reach::says(detail.to_string())),
            )
            .child(
                div()
                    .w_full()
                    .pt(px(8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        cinema::button("confirm-cancel", "Cancel", theme)
                            .size(ButtonSize::Large)
                            .on_click(move |_, window, cx| {
                                on_cancel(OverlayEvent::Close, window, cx);
                            }),
                    )
                    .child(
                        cinema::button("confirm-accept", confirm_label.to_string(), theme)
                            .size(ButtonSize::Large)
                            .lit(0.75)
                            .on_click(move |_, window, cx| {
                                on_confirm(
                                    OverlayEvent::ConfirmAction(action_owned.clone()),
                                    window,
                                    cx,
                                );
                            }),
                    ),
            ),
        )
}

fn render_drop_target<F>(theme: &KinoTheme, fonts: &BundledFonts, travel_y: f32, on_event: F) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    div()
        .absolute()
        .inset_0()
        .bg(theme.modal_backdrop())
        .pt(px(Geometry::TOPBAR_H + 16.0))
        .pb(px(28.0))
        .px(px(28.0))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_event(OverlayEvent::Close, window, cx);
        })
        .child(
            overlay_glass_sheet(theme, 24.0, travel_y)
                .size_full()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .px(px(24.0))
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(44.0))
                        .font_weight(FontWeight::BOLD)
                        .child(crate::reach::says("Drop it here")),
                )
                .child(
                    div()
                        .text_size(px(18.0))
                        .child("Film, sound, pictures and .riv drawings go into your video."),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_catalog_has_all_23_commands_and_filters_cleanly() {
        let state = AppState::demo_populated();
        let all = palette_commands(&state);
        assert!(all.len() >= 23);

        for cmd in &all {
            assert!(!cmd.words.contains('\u{2014}'));
            assert!(!cmd.hint.contains('\u{2014}'));
            assert!(!cmd.hint.contains(" \u{00b7} "));
        }

        let filtered = filter_palette_commands(&state, ":render");
        assert!(filtered.iter().any(|c| c.id == "render"));
        assert!(filtered.iter().any(|c| c.id == "cancel"));
        assert!(filtered.len() < all.len());

        let mut held_state = state.clone();
        held_state.held = true;
        let held_cmds = palette_commands(&held_state);
        let hold_cmd = held_cmds.iter().find(|c| c.id == "hold").expect("hold cmd");
        assert_eq!(hold_cmd.words, "release");
    }

    #[test]
    fn hold_with_a_note_is_typed_after_the_word_hold() {
        // No command matches, so Enter runs the words as typed and the note goes with the hold.
        let state = AppState::demo_populated();
        assert!(filter_palette_commands(&state, "hold keep the logo").is_empty());
        assert_eq!(
            hold_note(":Hold  keep the logo "),
            Some("keep the logo".to_string())
        );
        assert_eq!(hold_note("hold"), None);
        assert_eq!(hold_note("holder thing"), None);
    }
}
