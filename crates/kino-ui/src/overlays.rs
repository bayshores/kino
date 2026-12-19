//! Lightweight Tahoe Liquid Glass overlays rendered above the active workspace without navigating away.
//!
//! Covers all 7 `OverlayState` variants: `Palette` (all 26 kino commands), `Shortcuts`,
//! `Share`, `ProjectSwitcher`, `RenderMenu`, `Confirm`, and `DropTarget`.
//! Every overlay renders as an optical `LiquidGlass` sheet with cast drop shadows, specular
//! top shoulder, click-outside backdrop dismissal, and clean alignment in Dark and Light modes.

use gpui::{
    App, Div, FontWeight, MouseButton, SharedString, Stateful, Window, div, hsla, prelude::*, px,
};

use crate::components::{
    ChipTone, CrystalTone, OpticalMaterial, badge_chip, compact_button, crystal_button,
    liquid_glass_sheet, machined_well, optical_surface_backdrop, segment_item, segmented_control,
    solid_button, top_button,
};
use crate::input::{FOCUS_RING, input_border_color, render_editable_line};
use crate::motion::{MotionSpec, mix, tween_on};
use crate::state::{
    AppState, ChatMessage, CloseOverlay, GoProjects, GoSettings, GoYourVideo, OpenTools,
    OverlayState, ProjectMeta, RewindScope, ShareLinkItem, StartRender, ToggleFollowAgent,
    ToggleShortcuts, ToggleTheme, format_short_time,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hexa};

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
            id: "project",
            words: "project",
            hint: "Brief, plan, stops, checks, media, and renders",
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
            hint: "Multi-agent controls or agent settings",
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
            hint: "Compare options for one moment",
            keys: None,
        },
        PaletteCommand {
            id: "variants",
            words: "variants",
            hint: "Compare and pick a visual variant",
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
            hint: "Stop the active export",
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
            hint: "Appearance, agents, stops, export, storage",
            keys: Some("Cmd+,"),
        },
        PaletteCommand {
            id: "shortcuts",
            words: "shortcuts",
            hint: "Every keyboard shortcut",
            keys: Some("?"),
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
    OpenProjectBrief,
    StartExport(String),
    ConfirmAction(String),
    RewindSelectMessage(String),
    RewindBack,
    RewindConfirm {
        message_id: String,
        scope: RewindScope,
    },
}

/// One action offered in step 2 of the Rewind dialog.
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

/// Shared optical Tahoe `LiquidGlass` sheet backing for every overlay surface.
/// Pairs `liquid_glass_sheet` (cast drop shadows + specular shoulder + refraction bounce + rim)
/// with a high-opacity ground so overlay text stays crisp over busy video or drawer layers.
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

/// The surface of a menu or dialog. `travel_y` is the open and close motion: the sheet sits
/// that many pixels off its resting place (0 at rest).
fn overlay_glass_sheet(theme: &KinoTheme, radius: f32, travel_y: f32) -> Div {
    let backing = if crate::theme::matte_look() {
        theme.bg2
    } else {
        match theme.mode {
            ThemeMode::Dark => hexa(0x080c15fb),
            ThemeMode::Light => hexa(0xf8fafefc),
        }
    };
    liquid_glass_sheet(theme, radius)
        .mt(px(travel_y))
        .bg(backing)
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
    render_overlay_with_fullscreen(
        state,
        theme,
        fonts,
        window_w,
        window_h,
        false,
        share_label,
        share_label_focused,
        palette_selected,
        0.0,
        on_event,
    )
}

/// Renders the active overlay with explicit fullscreen awareness (for pixel-accurate anchoring
/// of `ProjectSwitcher` beneath the macOS topbar pod).
#[allow(clippy::too_many_arguments)]
pub fn render_overlay_with_fullscreen<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    window_h: f32,
    fullscreen: bool,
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
            fonts,
            travel_y,
            on_event,
        )),
        OverlayState::Shortcuts => Some(render_shortcuts(
            window_w, window_h, theme, fonts, travel_y, on_event,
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
            state, window_w, fullscreen, theme, fonts, travel_y, on_event,
        )),
        OverlayState::RenderMenu => Some(render_render_menu(
            window_w, theme, fonts, travel_y, on_event,
        )),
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
        OverlayState::Rewind {
            target_message_id,
            selected,
            direct,
        } => Some(render_rewind_overlay(
            state,
            target_message_id.as_deref(),
            *selected,
            *direct,
            window_w,
            window_h,
            theme,
            fonts,
            travel_y,
            on_event,
        )),
        OverlayState::DropTarget => Some(render_drop_target(theme, fonts, travel_y, on_event)),
    }
}

/// How long the palette's highlight takes to move to another row (quick, for held arrow keys).
const PALETTE_PICK: std::time::Duration = std::time::Duration::from_millis(140);

#[allow(clippy::too_many_arguments)]
fn render_palette<F>(
    state: &AppState,
    query: &str,
    palette_selected: usize,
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
    let matches = filter_palette_commands(state, query);
    let total_matches = matches.len();
    let active_idx = if total_matches == 0 {
        0
    } else {
        palette_selected.min(total_matches - 1)
    };
    let panel_w = (window_w - 32.0).clamp(300.0, 580.0);
    let row_h = 36.0_f32;
    let visible_rows = ((window_h - 240.0) / (row_h + 2.0))
        .floor()
        .clamp(6.0, 11.0);
    let max_list_h = visible_rows * (row_h + 2.0) + 12.0;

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
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(theme.fg1)
                .child(format!("No commands match \"{query}\".")),
        );
    } else {
        for (idx, cmd) in matches.into_iter().enumerate() {
            let cmd_id = cmd.id.to_string();
            let on_run = on_event.clone();
            let selected = idx == active_idx;
            // Pieces of both looks, so the row can ease between them.
            let lit_fill = optical_surface_backdrop(
                OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                10.0,
                theme,
            );
            let hover_wash =
                (!selected).then(|| crate::components::control_wash(10.0, false, theme));
            let surface = crate::components::surface_wash(10.0, theme);
            let quiet_keys = cmd
                .keys
                .map(|keys| badge_chip(keys, ChipTone::Neutral, theme, fonts));
            let (ink, lit_ink, hint, keys_font) = (
                theme.fg0,
                theme.sapphire_ink,
                theme.fg1,
                fonts.display.clone(),
            );
            let row_id = SharedString::from(format!("palette-cmd-{}", cmd.id));
            // The highlight fades from the old row to the new one (arrow keys or pointer).
            let eased_row = tween_on("palette-pick", selected, move |t| {
                let mut row = div()
                    .id(row_id)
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
                    .child(surface)
                    .on_click(move |_, window, cx| {
                        on_run(OverlayEvent::RunCommand(cmd_id.clone()), window, cx);
                    })
                    .when(t > 0.001, |row| {
                        row.child(div().absolute().inset_0().opacity(t).child(lit_fill))
                    })
                    .children(hover_wash);
                row = row.child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            // The words go bold without changing width.
                            crate::components::steady_words(
                                cmd.words,
                                crate::components::picked_weight(
                                    t,
                                    (FontWeight::MEDIUM, FontWeight::SEMIBOLD),
                                ),
                                FontWeight::SEMIBOLD,
                            )
                            .text_size(px(Geometry::TEXT_BODY))
                            .text_color(mix(ink, lit_ink, t)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                .text_color(mix(hint, lit_ink.opacity(0.84), t))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(cmd.hint),
                        ),
                );
                // The quiet chip always holds the room; the lit one fades in over it, so the
                // shortcut never changes size when the row lights up.
                match (cmd.keys, quiet_keys) {
                    (Some(keys), Some(chip)) => {
                        let spread = if crate::theme::matte_look() { 8.0 } else { 0.0 };
                        row.child(
                            div()
                                .relative()
                                .flex_shrink_0()
                                .child(chip.opacity(1.0 - t))
                                .child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .bottom_0()
                                        .left(px(-spread))
                                        .right(px(-spread))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(999.0))
                                        .bg(hsla(0.0, 0.0, 1.0, 0.16 * t))
                                        .border_1()
                                        .border_color(hsla(0.0, 0.0, 1.0, 0.28 * t))
                                        .font_family(keys_font)
                                        .text_size(px(Geometry::TEXT_MONO_CHIP))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(lit_ink.opacity(lit_ink.a * t))
                                        .whitespace_nowrap()
                                        .child(keys),
                                ),
                        )
                    }
                    _ => row,
                }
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
            overlay_glass_sheet(theme, 20.0, travel_y)
                .w(px(panel_w))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div().w_full().p(px(10.0)).child(
                        machined_well(theme, 12.0)
                            .w_full()
                            .h(px(42.0))
                            .px(px(12.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .font_family(fonts.display.clone())
                                            .text_size(px(Geometry::TEXT_MONO_CLOCK))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(theme.accent)
                                            .child(":"),
                                    )
                                    .child(render_editable_line(
                                        query,
                                        "Type a command or filter...",
                                        true,
                                        theme.fg2,
                                        theme,
                                    )),
                            )
                            .child(
                                compact_button("palette-close", "Esc", false, theme).on_click(
                                    move |_, window, cx| {
                                        on_close(OverlayEvent::Close, window, cx);
                                    },
                                ),
                            ),
                    ),
                )
                .child(list)
                .child(
                    div()
                        .w_full()
                        .h(px(34.0))
                        .px(px(16.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(Geometry::TEXT_MONO_META))
                                .text_color(theme.fg1)
                                .child("Enter to run, Esc to close"),
                        )
                        .child(
                            div()
                                .font_family(fonts.display.clone())
                                .text_size(px(Geometry::TEXT_MONO_CHIP))
                                .text_color(theme.fg2)
                                .child(format!("{total_matches} commands")),
                        ),
                )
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
    let panel_w = (window_w - 32.0).clamp(320.0, 720.0);
    let max_body_h = (window_h - 140.0).clamp(220.0, 660.0);
    let two_cols = panel_w >= 580.0;

    let groups: [(&str, &[(&str, &str)]); 5] = [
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
                ("Hold or release agent", "h"),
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
                ("Mark timeline changes seen", "l"),
                ("Review older or newer turn", "[ / ]"),
                ("Zoom or restore stage", "+ / _"),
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
            .gap(px(14.0));
        let mut right = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(14.0));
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
            .gap(px(24.0))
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
            overlay_glass_sheet(theme, 20.0, travel_y)
                .w(px(panel_w))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w_full()
                        .px(px(20.0))
                        .pt(px(18.0))
                        .pb(px(12.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_family(fonts.display.clone())
                                .text_size(px(Geometry::TEXT_SECTION))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.fg0)
                                .child("Keyboard shortcuts"),
                        )
                        .child(
                            compact_button("shortcuts-close", "Close", false, theme).on_click(
                                move |_, window, cx| {
                                    on_event(OverlayEvent::Close, window, cx);
                                },
                            ),
                        ),
                )
                .child(
                    div()
                        .id("shortcuts-scroll")
                        .w_full()
                        .max_h(px(max_body_h))
                        .overflow_y_scroll()
                        .px(px(20.0))
                        .pb(px(16.0))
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
    let mut group = div().w_full().flex().flex_col().gap(px(2.0)).child(
        div()
            .pb(px(2.0))
            .font_family(fonts.display.clone())
            .text_size(px(Geometry::TEXT_ROW_TITLE))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.fg0)
            .child(title),
    );

    for &(desc, key) in rows {
        group = group.child(
            div()
                .w_full()
                .h(px(28.0))
                .flex_shrink_0()
                .px(px(8.0))
                .rounded(px(8.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(crate::components::control_wash(8.0, false, theme))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .text_color(theme.fg_mid)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(desc),
                )
                .child(badge_chip(key, ChipTone::Neutral, theme, fonts)),
        );
    }

    group
}

/// Share video sheet: centered Tahoe `LiquidGlass` sheet with backdrop dim scrim so it never
/// collides over the right drawer controls (`Chat | Activity | Project` / `Stop`), single
/// recessed `BrushedMetal` link label trough, `AuroFlow(Sapphire)` `Create link` CTA, and
/// bounded scrollable links list.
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
    let pop_w = (window_w - 32.0).clamp(300.0, 440.0);
    let max_links_h = (window_h - 340.0).clamp(120.0, 260.0);
    let active_role = if state.share_role.eq_ignore_ascii_case("comment") {
        "Comment"
    } else {
        "Watch"
    };
    let on_backdrop = on_event.clone();
    let on_close = on_event.clone();
    let on_watch = on_event.clone();
    let on_comment = on_event.clone();
    let on_focus_label = on_event.clone();
    let on_create = on_event.clone();
    let create_role = active_role.to_string();

    let role_switcher = segmented_control(
        vec![
            segment_item("share-role-watch", "Watch", active_role == "Watch", theme).on_click(
                move |_, window, cx| {
                    on_watch(
                        OverlayEvent::SelectShareRole("Watch".to_string()),
                        window,
                        cx,
                    );
                },
            ),
            segment_item(
                "share-role-comment",
                "Comment",
                active_role == "Comment",
                theme,
            )
            .on_click(move |_, window, cx| {
                on_comment(
                    OverlayEvent::SelectShareRole("Comment".to_string()),
                    window,
                    cx,
                );
            }),
        ],
        theme,
    );

    let mut panel = overlay_glass_sheet(theme, 20.0, travel_y)
        .w(px(pop_w))
        .p(px(18.0))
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
                        .text_size(px(Geometry::TEXT_CHOICE_TITLE))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.fg0)
                        .child("Share video"),
                )
                .child(
                    compact_button("share-close", "Close", false, theme).on_click(
                        move |_, window, cx| {
                            on_close(OverlayEvent::Close, window, cx);
                        },
                    ),
                ),
        )
        .child(
            div()
                .w_full()
                .mt(px(14.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg_mid)
                        .child("Link access"),
                )
                .child(role_switcher),
        )
        // Single recessed BrushedMetal trough + AuroFlow(Sapphire) Create link CTA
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
                    machined_well(theme, 12.0)
                        .id("share-label-input")
                        .relative()
                        .w_full()
                        .h(px(38.0))
                        .px(px(12.0))
                        .flex()
                        .items_center()
                        .cursor_text()
                        .on_click(move |_, window, cx| {
                            on_focus_label(OverlayEvent::FocusShareLabel, window, cx);
                        })
                        .child(render_editable_line(
                            &label,
                            "Label (optional, for example Client review)",
                            share_label_focused,
                            theme.fg2,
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
                    crystal_button(
                        "share-create-link",
                        "Create link",
                        CrystalTone::Sapphire,
                        Geometry::BTN_PRIMARY_H,
                        theme,
                    )
                    .w_full()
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
        let (theme, fonts, on_event) = (*theme, fonts.clone(), on_event.clone());
        panel = panel.child(crate::motion::presence_keep_h(
            "share-created",
            state.share_last_created_url.clone(),
            move |created_url, t| {
                let copy_url = created_url.clone();
                let on_copy_new = on_event.clone();
                div().w_full().pt(px(14.0)).opacity(t).child(item_entrance(
                    SharedString::from(format!("share-created-{created_url}")),
                    machined_well(&theme, 12.0)
                        .w_full()
                        .p(px(12.0))
                        .border_1()
                        .border_color(theme.auro_sapphire_rim)
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(Geometry::TEXT_MONO_META))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .child("New share link (shown once)"),
                        )
                        .child(
                            div()
                                .w_full()
                                .font_family(fonts.display.clone())
                                .text_size(px(Geometry::TEXT_MONO_CHIP))
                                .text_color(theme.fg1)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(created_url),
                        )
                        .child(
                            crystal_button(
                                "share-copy-created",
                                "Copy link",
                                CrystalTone::Sapphire,
                                Geometry::BTN_COMPACT_H,
                                &theme,
                            )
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
        let (theme, fonts, on_event) = (*theme, fonts.clone(), on_event.clone());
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
                        render_share_link_row(link, &theme, &fonts, on_event.clone()),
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

fn render_share_link_row<F>(
    link: &ShareLinkItem,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let copy_url = link.url.clone();
    let revoke_id = link.id.clone();
    let on_copy = on_event.clone();
    let on_revoke = on_event;

    div()
        .w_full()
        .p(px(10.0))
        .rounded(px(12.0))
        .bg(theme.dock_pill_bg)
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg0)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(link.label.clone()),
                )
                .child(badge_chip(
                    link.role_label.clone(),
                    ChipTone::Neutral,
                    theme,
                    fonts,
                )),
        )
        .child(
            div()
                .w_full()
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(theme.fg1)
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(link.url.clone()),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(Geometry::GAP))
                .child(
                    compact_button(
                        SharedString::from(format!("share-copy-{}", link.id)),
                        "Copy",
                        false,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_copy(OverlayEvent::CopyShareLink(copy_url.clone()), window, cx);
                    }),
                )
                .child(
                    compact_button(
                        SharedString::from(format!("share-revoke-{}", link.id)),
                        "Revoke",
                        false,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_revoke(OverlayEvent::RevokeShareLink(revoke_id.clone()), window, cx);
                    }),
                ),
        )
}

fn render_project_switcher<F>(
    state: &AppState,
    window_w: f32,
    fullscreen: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    travel_y: f32,
    on_event: F,
) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let pop_w = (window_w - 16.0).clamp(248.0, 304.0);
    // Align flush with the left edge of the `[kino Context v]` topbar pod.
    let left_edge = Geometry::mac_left_pad_for_width(window_w, fullscreen)
        .min((window_w - pop_w - Geometry::POPOVER_EDGE).max(Geometry::POPOVER_EDGE));

    let recent: Vec<&ProjectMeta> = state
        .projects
        .iter()
        .filter(|p| !p.trashed)
        .take(6)
        .collect();

    let mut list = div().w_full().p(px(6.0)).flex().flex_col().gap(px(2.0));

    for (row_index, project) in recent.into_iter().enumerate() {
        let is_current = project.id == state.project.id;
        let proj_id = project.id.clone();
        let on_pick = on_event.clone();
        let title_fg = if is_current {
            theme.sapphire_ink
        } else {
            theme.fg0
        };
        let dur_fg = if is_current {
            theme.sapphire_ink.opacity(0.84)
        } else {
            theme.fg1
        };

        let mut row = div()
            .id(SharedString::from(format!("switcher-proj-{}", project.id)))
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
            .child(crate::components::surface_wash(10.0, theme))
            .on_click(move |_, window, cx| {
                on_pick(OverlayEvent::SwitchProject(proj_id.clone()), window, cx);
            });

        if is_current {
            row = row.child(optical_surface_backdrop(
                OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                10.0,
                theme,
            ));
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
                    .text_size(px(Geometry::TEXT_BODY))
                    // steady-layout: allow the current project is fixed while the list is open and this cell is flex_1 (its width never depends on the words)
                    .font_weight(if is_current {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(title_fg)
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(project.title.clone()),
            )
            .child(
                div()
                    .font_family(fonts.display.clone())
                    .text_size(px(Geometry::TEXT_MONO_CHIP))
                    .text_color(dur_fg)
                    .child(format_short_time(project.duration_secs)),
            ),
        ));
    }

    let on_backdrop = on_event.clone();
    let on_new = on_event.clone();
    let on_all = on_event.clone();
    let on_brief = on_event;
    let footer = div()
        .w_full()
        .px(px(6.0))
        .pb(px(6.0))
        .pt(px(2.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(switcher_action_row(
            "switcher-new-video",
            "New video",
            None,
            theme,
            fonts,
            move |w, cx| on_new(OverlayEvent::NewVideo, w, cx),
        ))
        .child(switcher_action_row(
            "switcher-brief",
            "Brief & files",
            None,
            theme,
            fonts,
            move |w, cx| on_brief(OverlayEvent::OpenProjectBrief, w, cx),
        ))
        .child(switcher_action_row(
            "switcher-all-projects",
            "All projects",
            None,
            theme,
            fonts,
            move |w, cx| on_all(OverlayEvent::AllProjects, w, cx),
        ));

    div()
        .absolute()
        .inset_0()
        .bg(theme.modal_backdrop().opacity(menu_dim()))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            on_backdrop(OverlayEvent::Close, window, cx);
        })
        // The menu unfolds from its top left corner, under the control that opened it.
        .child(crate::motion::unfold(
            "switcher-unfold",
            overlay_glass_sheet(theme, 18.0, travel_y)
                .absolute()
                .top(px(Geometry::TOPBAR_H + Geometry::POPOVER_GAP))
                .left(px(left_edge))
                .w(px(pop_w))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(list)
                .child(div().mx(px(12.0)).h(px(1.0)).bg(theme.line_soft))
                .child(footer),
        ))
}

fn switcher_action_row<F>(
    id: &'static str,
    label: &'static str,
    key_hint: Option<&'static str>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_click: F,
) -> Stateful<Div>
where
    F: Fn(&mut Window, &mut App) + 'static,
{
    let mut row = div()
        .id(id)
        .w_full()
        .h(px(Geometry::BTN_H))
        .px(px(12.0))
        .rounded(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.fg0)
        .cursor_pointer()
        .child(crate::components::control_wash(10.0, false, theme))
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(label);

    if let Some(key) = key_hint {
        row = row.child(badge_chip(key, ChipTone::Neutral, theme, fonts));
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

fn render_render_menu<F>(
    window_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    travel_y: f32,
    on_event: F,
) -> Div
where
    F: Fn(OverlayEvent, &mut Window, &mut App) + Clone + 'static,
{
    let pop_w = (window_w - 16.0).clamp(248.0, 296.0);
    // Align cleanly under the `[Export]` pod (left of the 70px `[Theme | Settings]` capsule + 8px gap).
    let right_edge = (Geometry::gutter_for_width(window_w).max(Geometry::POPOVER_EDGE) + 78.0)
        .min((window_w - pop_w - Geometry::POPOVER_EDGE).max(Geometry::POPOVER_EDGE));

    let options = EXPORT_CHOICES;

    let mut list = div().w_full().p(px(6.0)).flex().flex_col().gap(px(2.0));
    for (row_index, (id, label, detail)) in options.iter().copied().enumerate() {
        let on_pick = on_event.clone();
        list = list.child(menu_row_entrance(
            ("render-row-in", row_index),
            row_index,
            div()
                .id(SharedString::from(format!("render-opt-{id}")))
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
                        .font_family(fonts.ui_sans.clone())
                        .text_size(px(Geometry::TEXT_BODY))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg0)
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_MONO_META))
                        .text_color(theme.fg1)
                        .child(detail),
                ),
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
                overlay_glass_sheet(theme, 18.0, travel_y)
                    .absolute()
                    .top(px(Geometry::TOPBAR_H + Geometry::POPOVER_GAP))
                    .right(px(right_edge))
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
    let dialog_w = (window_w - 32.0).clamp(288.0, 424.0);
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
            overlay_glass_sheet(theme, 20.0, travel_y)
                .w(px(dialog_w))
                .p(px(22.0))
                .gap(px(12.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(Geometry::TEXT_CHOICE_TITLE))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.fg0)
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_BODY))
                        .text_color(theme.fg_mid)
                        .child(detail.to_string()),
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
                            top_button("confirm-cancel", "Cancel", false, theme).on_click(
                                move |_, window, cx| {
                                    on_cancel(OverlayEvent::Close, window, cx);
                                },
                            ),
                        )
                        .child(
                            solid_button("confirm-accept", confirm_label.to_string(), false, theme)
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

#[allow(clippy::too_many_arguments)]
fn render_rewind_overlay<F>(
    state: &AppState,
    target_message_id: Option<&str>,
    selected: usize,
    direct: bool,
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
    let panel_w = (window_w - 32.0).clamp(320.0, 560.0);
    let checkpoints = rewindable_messages(state);
    let on_backdrop = on_event.clone();
    let on_cancel = on_event.clone();
    let on_back = on_event.clone();

    let (title, subtitle, body, footer_left, show_back) = match target_message_id
        .and_then(|id| checkpoints.iter().copied().find(|m| m.id == id))
    {
        None => {
            let row_h = 36.0_f32;
            let max_list_h =
                ((window_h - 240.0) / (row_h + 2.0)).floor().clamp(4.0, 9.0) * (row_h + 2.0) + 12.0;
            let active_idx = if checkpoints.is_empty() {
                0
            } else {
                selected.min(checkpoints.len() - 1)
            };
            let mut list = div()
                .id("rewind-messages-scroll")
                .w_full()
                .max_h(px(max_list_h))
                .overflow_y_scroll()
                .px(px(8.0))
                .py(px(6.0))
                .flex()
                .flex_col()
                .gap(px(2.0));
            if checkpoints.is_empty() {
                list = list.child(
                    div()
                        .w_full()
                        .px(px(12.0))
                        .py(px(20.0))
                        .text_size(px(Geometry::TEXT_BODY))
                        .text_color(theme.fg1)
                        .child("No earlier notes to rewind to."),
                );
            } else {
                for (idx, msg) in checkpoints.iter().enumerate() {
                    let msg_id = msg.id.clone();
                    let on_pick = on_event.clone();
                    let is_selected = idx == active_idx;
                    let video_changed = msg.project_rev.is_some_and(|rev| rev != state.project.rev);
                    let row_surface = if is_selected {
                        Some(optical_surface_backdrop(
                            OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                            10.0,
                            theme,
                        ))
                    } else {
                        None
                    };
                    let row_ink = if is_selected {
                        theme.sapphire_ink
                    } else {
                        theme.fg0
                    };
                    let row_meta = if is_selected {
                        theme.sapphire_ink.opacity(0.8)
                    } else {
                        theme.fg2
                    };
                    let preview = msg.text.replace('\n', " ");
                    let mut row = div()
                        .id(SharedString::from(format!("rewind-msg-{}", msg.id)))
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
                        .children(row_surface)
                        .when(!is_selected, |d| {
                            d.child(crate::components::control_wash(10.0, false, theme))
                        })
                        .on_click(move |_, window, cx| {
                            on_pick(
                                OverlayEvent::RewindSelectMessage(msg_id.clone()),
                                window,
                                cx,
                            );
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_size(px(Geometry::TEXT_BODY))
                                .font_weight(if is_selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(row_ink)
                                .child(preview),
                        );
                    let mut right = div()
                        .flex_shrink_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0));
                    if video_changed {
                        right = right.child(badge_chip(
                            "Video changed",
                            ChipTone::Neutral,
                            theme,
                            fonts,
                        ));
                    }
                    right = right.child(
                        div()
                            .font_family(fonts.display.clone())
                            .text_size(px(Geometry::TEXT_MONO_CHIP))
                            .text_color(row_meta)
                            .child(msg.timestamp_label.clone()),
                    );
                    row = row.child(right);
                    list = list.child(row);
                }
            }
            (
                "Rewind",
                "Pick a note to roll back to.",
                list.into_any_element(),
                "Up/Down to pick, Enter to continue, Esc to close",
                false,
            )
        }
        Some(target) => {
            let options = rewind_options_for(target, state.project.rev);
            let active_idx = selected.min(options.len().saturating_sub(1));
            let mut body = div()
                .w_full()
                .px(px(14.0))
                .py(px(10.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .w_full()
                        .px(px(12.0))
                        .py(px(10.0))
                        .rounded(px(10.0))
                        .bg(theme.well)
                        .border_1()
                        .border_color(theme.line_soft)
                        .text_size(px(Geometry::TEXT_BODY))
                        .text_color(theme.fg0)
                        .child(target.text.clone()),
                );
            let mut list = div().w_full().flex().flex_col().gap(px(4.0));
            for (idx, opt) in options.iter().enumerate() {
                let msg_id = target.id.clone();
                let scope = opt.scope;
                let on_confirm = on_event.clone();
                let is_selected = idx == active_idx;
                let row_surface = if is_selected {
                    Some(optical_surface_backdrop(
                        OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                        10.0,
                        theme,
                    ))
                } else {
                    None
                };
                let label_ink = if is_selected {
                    theme.sapphire_ink
                } else {
                    theme.fg0
                };
                let detail_ink = if is_selected {
                    theme.sapphire_ink.opacity(0.85)
                } else {
                    theme.fg1
                };
                list = list.child(
                    div()
                        .id(SharedString::from(format!("rewind-scope-{idx}")))
                        .relative()
                        .w_full()
                        .min_h(px(52.0))
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(10.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .cursor_pointer()
                        .children(row_surface)
                        .when(!is_selected, |d| {
                            d.child(crate::components::control_wash(10.0, false, theme))
                        })
                        .on_click(move |_, window, cx| {
                            on_confirm(
                                OverlayEvent::RewindConfirm {
                                    message_id: msg_id.clone(),
                                    scope,
                                },
                                window,
                                cx,
                            );
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(Geometry::TEXT_BODY))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(label_ink)
                                        .child(opt.label),
                                )
                                .child(
                                    div()
                                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                        .text_color(detail_ink)
                                        .child(opt.detail),
                                ),
                        )
                        .child(
                            div()
                                .font_family(fonts.display.clone())
                                .text_size(px(Geometry::TEXT_MONO_CHIP))
                                .text_color(detail_ink)
                                .child(format!("{}", idx + 1)),
                        ),
                );
            }
            body = body.child(list);
            (
                "Rewind to this note?",
                "Choose what to roll back.",
                body.into_any_element(),
                if direct {
                    "Press 1-3 or Enter, Esc to close"
                } else {
                    "Press 1-3 or Enter, Esc to go back"
                },
                !direct && checkpoints.len() > 1,
            )
        }
    };

    let mut actions = div().flex().flex_row().items_center().gap(px(8.0));
    if show_back {
        actions = actions.child(top_button("rewind-back", "Back", false, theme).on_click(
            move |_, window, cx| {
                on_back(OverlayEvent::RewindBack, window, cx);
            },
        ));
    }
    actions = actions.child(
        top_button("rewind-cancel", "Cancel", false, theme).on_click(move |_, window, cx| {
            on_cancel(OverlayEvent::Close, window, cx);
        }),
    );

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
            overlay_glass_sheet(theme, 20.0, travel_y)
                .w(px(panel_w))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w_full()
                        .px(px(18.0))
                        .pt(px(16.0))
                        .pb(px(10.0))
                        .border_b_1()
                        .border_color(theme.line_soft)
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .font_family(fonts.display.clone())
                                .text_size(px(Geometry::TEXT_CHOICE_TITLE))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.fg0)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                .text_color(theme.fg1)
                                .child(subtitle),
                        ),
                )
                .child(body)
                .child(
                    div()
                        .w_full()
                        .px(px(18.0))
                        .py(px(12.0))
                        .border_t_1()
                        .border_color(theme.line_soft)
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .child(
                            div()
                                .text_size(px(Geometry::TEXT_MONO_CHIP))
                                .text_color(theme.fg2)
                                .child(footer_left),
                        )
                        .child(actions),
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
                .border_2()
                .border_color(theme.auro_sapphire_rim)
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .px(px(24.0))
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(Geometry::TEXT_SECTION))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.fg0)
                        .child("Drop video, audio, image, or animated vector (.riv)"),
                )
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_BODY))
                        .text_color(theme.fg_mid)
                        .child("Release to attach files to your project."),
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
