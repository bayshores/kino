//! What was the top bar. The editor has none: its controls stand on the light above the video.
//!
//! - The editor: `render_title_pill`, the project's title beside the window buttons (its menu
//!   holds the rest), and `render_panel_head`, Edits and Export at the window's top right. That
//!   row is the side panel's first; while the panel is shut or stands under the stage it floats.
//! - Home and Settings: `render_page_strip`, a strip of a few plain buttons.
//! - The menu under the title is in `overlays.rs` (`render_project_switcher`); Pause and Stop are
//!   with the agent's state in `drawer.rs` (`render_panel_status`).

use gpui::{AnyElement, App, Div, Window, div, prelude::*, px, relative};

use crate::cinema::{ButtonSize, button};
use crate::motion::{presence_keep, presence_w, tween};
use crate::state::{ActiveRender, AppScreen, AppState, FilmedVideo, OverlayState, StageMode};
use crate::theme::{Geometry, KinoTheme};
use crate::ui_rules::{ControlRole, claim_control};

/// Events of the title, its menu, Export and the page strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TopbarEvent {
    GoYourVideo,
    /// Opens the video kino films a page or an app for.
    ShowFilming,
    /// Always the Home screen, with its row of projects shut.
    GoHome,
    /// Opens and closes the menu under the project's title.
    ToggleProjectSwitcher,
    ToggleTimeline,
    ToggleDrawer,
    ToggleFollowAgent,
    ToggleHold,
    StopAgent,
    ToggleShare,
    OpenSettings,
    OpenUpdates,
    OpenCrewActivity,
    ToggleRenderMenu,
    OpenRenders,
    ToggleRecorderPopover,
    StopRecording,
    OpenNeeds,
    /// Shows the edit history in the side panel, or the chat again.
    ToggleEdits,
}

/// Edits and Export. `alone` is true while the side panel is shut: what the panel
/// would show (a question that waits, Pause and Stop) then stands before Export.
pub fn render_panel_head<F>(state: &AppState, theme: &KinoTheme, alone: bool, on_event: F) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut row = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .justify_end()
        .gap(px(8.0));

    if alone {
        let needs = needs_count(state);
        let label = if needs > 1 {
            format!("Needs you ({needs})")
        } else {
            "Needs you".to_string()
        };
        let on_needs = on_event.clone();
        let pill = button("topbar-needs-bar", label, theme)
            .on_click(move |_, window, cx| on_needs(TopbarEvent::OpenNeeds, window, cx));
        row = row
            .child(presence_w("topbar-needs-in", needs > 0, move |t| {
                div().opacity(t).child(pill)
            }))
            .children(
                (crate::drawer::agent_can_pause(state) && !state.films_on_stage()).then(|| {
                    render_agent_controls(AgentControls::of(state), theme, on_event.clone())
                }),
            );
    }

    if state.films_on_stage() {
        // There is no cut to save or to look back on while the page has the stage.
        return row;
    }

    row = row.child(filming_button(state, theme, on_event.clone()));

    let recording = state.recorder_snapshot.active || state.recording;
    if recording {
        let on_rec = on_event.clone();
        row = row.child(crate::recorder_popover::render_topbar_record_pod(
            state,
            theme,
            move |_, window, cx| on_rec(TopbarEvent::ToggleRecorderPopover, window, cx),
        ));
    }

    // In a narrow window the panel stands under the stage, open while the row floats.
    if !alone || state.drawer_open {
        let edits = crate::drawer::edits_toggle(state);
        let (count, open) = edits.unwrap_or_default();
        let on_edits = on_event.clone();
        let toggle = button("chat-toggle-edits", format!("Edits {count}"), theme)
            .lit(if open { 0.62 } else { 0.0 })
            .spoken(if open {
                "Close edit history".to_string()
            } else {
                format!("Open edit history ({count})")
            })
            .on_click(move |_, window, cx| on_edits(TopbarEvent::ToggleEdits, window, cx));
        row = row.child(presence_w("chat-edits-in", edits.is_some(), move |t| {
            div().opacity(t).child(toggle)
        }));
    }

    claim_control(ControlRole::ExportVideo, "topbar-render");
    row.child(export_button(state, theme, on_event))
}

/// While kino films for a video that is out of sight, the way there.
fn filming_button<F>(state: &AppState, theme: &KinoTheme, on_event: F) -> AnyElement
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let words = |filmed: &FilmedVideo| match filmed.signs_in {
        true => "Waiting for your sign-in",
        false => "Filming",
    };
    let words = state.films_out_of_sight().map(words);
    let theme = *theme;
    presence_keep("topbar-filming-in", words, move |words, t| {
        let on_event = on_event.clone();
        let show = button("topbar-filming", words, &theme)
            .lit(0.62)
            .spoken(format!("{words}. Show it"))
            .on_click(move |_, window, cx| on_event(TopbarEvent::ShowFilming, window, cx));
        div()
            .debug_selector(|| "topbar-filming".into())
            .opacity(t)
            .child(show)
    })
    .into_any_element()
}

/// How many things wait for the person.
fn needs_count(state: &AppState) -> usize {
    if !state.needs_items.is_empty() {
        state.needs_items.len()
    } else {
        usize::from(state.decision.is_some())
    }
}

/// The `motion::remember_place` key of the title: its menu opens under it.
pub const TITLE_PLACE: &str = "title-pill";

/// How wide the title is in a window `window_w` wide: the row's other buttons keep their room.
pub fn title_w(window_w: f32) -> f32 {
    (window_w * 0.2).clamp(110.0, 204.0)
}

/// The project's title, at most `width` wide. A click opens the menu with everything the top bar used to
/// hold.
pub fn render_title_pill<F>(state: &AppState, theme: &KinoTheme, width: f32, on_event: F) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    claim_control(ControlRole::ProjectPicker, "topbar-project-switcher");
    let open = matches!(state.overlay, OverlayState::ProjectSwitcher);
    let title = button(
        "topbar-project-switcher",
        state.project.title.clone(),
        theme,
    )
    .menu(open)
    .spoken(format!("{}, video menu", state.project.title))
    .on_click(move |_, window, cx| on_event(TopbarEvent::ToggleProjectSwitcher, window, cx));
    div()
        .relative()
        .max_w(px(width))
        .child(crate::motion::remember_place(TITLE_PLACE))
        .child(title)
}

/// Export, the main button of the row. A click opens the export menu, or the exports while
/// one runs.
fn export_button<F>(state: &AppState, theme: &KinoTheme, on_event: F) -> crate::cinema::Button
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + 'static,
{
    let running = state.voice.active_render.as_ref();
    let spoken = match running {
        Some(render) => format!("Export, {}% saved", render.progress_pct.min(100)),
        None => "Export".to_string(),
    };
    let busy = running.is_some();
    button("topbar-render", "Export", theme)
        .lit(0.62)
        .spoken(spoken)
        .on_click(move |_, window, cx| {
            let event = if busy {
                TopbarEvent::OpenRenders
            } else {
                TopbarEvent::ToggleRenderMenu
            };
            on_event(event, window, cx);
        })
}

/// How far a running export is, on Home and Settings. Its click opens the
/// exports.
fn render_export_progress<F>(render: &ActiveRender, theme: &KinoTheme, on_event: F) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let pct = render.progress_pct.min(100);
    let bar = theme.accent;
    div()
        .relative()
        .flex_shrink_0()
        .rounded(px(22.0))
        .overflow_hidden()
        .child(
            button("topbar-render", format!("Export {pct}%"), theme)
                .size(ButtonSize::Large)
                .on_click(move |_, window, cx| on_event(TopbarEvent::OpenRenders, window, cx)),
        )
        // The bar glides between progress steps instead of jumping 1% at a time.
        .child(tween(
            "topbar-render-fill",
            f32::from(pct) / 100.0,
            move |fill| {
                div()
                    .absolute()
                    .left(px(0.0))
                    .bottom(px(0.0))
                    .h(px(3.0))
                    .w(relative(fill))
                    .bg(bar)
            },
        ))
}

/// What Pause and Stop stand for now, kept while they leave.
#[derive(Clone, Copy)]
pub struct AgentControls {
    held: bool,
    /// They act on everyone in the team.
    team: bool,
}

impl AgentControls {
    /// Call it once per screen that shows the buttons: it claims their job.
    pub fn of(state: &AppState) -> Self {
        claim_control(ControlRole::PauseAgent, "topbar-hold");
        Self {
            held: state.held,
            team: crate::panel_team::team_size(state) > 1,
        }
    }
}

/// Pause (or Resume) and Stop. They are on screen once: under the agent's state in the side
/// panel, or in the floating row while the panel is shut. With a team they act on everyone.
pub fn render_agent_controls<F>(controls: AgentControls, theme: &KinoTheme, on_event: F) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let AgentControls { held, team } = controls;
    let (word, spoken) = match (held, team) {
        (true, false) => ("Resume", "Resume agent"),
        (true, true) => ("Resume all", "Resume all agents"),
        (false, true) => ("Pause all", "Pause all agents"),
        (false, false) => ("Pause", "Pause agent"),
    };
    let (stop_word, stop_spoken) = if team {
        ("Stop all", "Stop all agents")
    } else {
        ("Stop", "Stop agent")
    };
    let on_stop = on_event.clone();
    let small = |b: crate::cinema::Button| b.size(ButtonSize::Small);
    div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .gap(px(6.0))
        .child(
            small(button("topbar-hold", word, theme))
                .lit(if held { 0.6 } else { 0.0 })
                .spoken(spoken)
                .on_click(move |_, window, cx| on_event(TopbarEvent::ToggleHold, window, cx)),
        )
        .child(
            small(button("topbar-stop", stop_word, theme))
                .spoken(stop_spoken)
                .on_click(move |_, window, cx| on_stop(TopbarEvent::StopAgent, window, cx)),
        )
}

/// The strip over Home and Settings: a way Home at the left (not on Home
/// itself), and at the right a running export, the way back to the video and Settings. Home has a
/// way back only when the person came from a video (`from_video`).
pub fn render_page_strip<F>(
    state: &AppState,
    theme: &KinoTheme,
    window_w: f32,
    fullscreen: bool,
    from_video: bool,
    on_event: F,
) -> AnyElement
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_home = state.screen == AppScreen::YourVideo && state.stage_mode == StageMode::NewVideo;
    let in_settings = matches!(state.screen, AppScreen::Settings(_));
    let on_brand = on_event.clone();
    let mut left = div().flex().flex_row();
    if !on_home {
        left = left.child(
            button("topbar-home", "Home", theme)
                .on_click(move |_, window, cx| on_brand(TopbarEvent::GoHome, window, cx)),
        );
    }

    let mut right = div().flex().flex_row().items_center().gap(px(8.0));
    if !on_home {
        if state.voice.active_render.is_some() {
            claim_control(ControlRole::ExportVideo, "topbar-render");
        }
        // The progress eases in and out, so Back to video slides instead of jumping.
        let (strip_theme, on_render) = (*theme, on_event.clone());
        right = right.child(presence_keep(
            "topbar-render-in",
            state.voice.active_render.clone(),
            move |render, t| render_export_progress(&render, &strip_theme, on_render).opacity(t),
        ));
    }
    right = right.child(filming_button(state, theme, on_event.clone()));
    let filmed = state.films_out_of_sight();
    let leads_back = filmed.is_some_and(|filmed| filmed.project == state.project.id);
    if (!on_home || from_video) && !leads_back {
        let on_back = on_event.clone();
        right = right.child(
            button("topbar-your-video", "Back to video", theme)
                .on_click(move |_, window, cx| on_back(TopbarEvent::GoYourVideo, window, cx)),
        );
    }
    if !in_settings {
        claim_control(ControlRole::SettingsAccess, "topbar-settings");
        right =
            right
                .child(button("topbar-settings", "Settings", theme).on_click(
                    move |_, window, cx| on_event(TopbarEvent::OpenSettings, window, cx),
                ));
    }

    div()
        .w_full()
        .h(px(Geometry::TOPBAR_H))
        .flex_shrink_0()
        .pl(px(Geometry::mac_left_pad_for_width(window_w, fullscreen)))
        .pr(px(crate::stage::FILM_SIDE))
        // In line with the window buttons, as in the editor.
        .pt(px(Geometry::PANEL_PAD))
        .flex()
        .flex_row()
        .items_start()
        .justify_between()
        .child(left)
        .child(right)
        .into_any_element()
}
