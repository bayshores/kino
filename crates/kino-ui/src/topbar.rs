//! What was the top bar. The editor has none: the video starts at the window's top left corner.
//!
//! - The editor: `render_panel_head`, the project's title (its menu holds the rest) and Export.
//!   It is the side panel's first row. While the panel is shut or stands under the stage, the
//!   same row floats over the video's top right corner.
//! - Home, Settings and the videos page: `render_page_strip`, a strip of a few plain buttons.
//! - The menu under the title is in `overlays.rs` (`render_project_switcher`); Pause and Stop are
//!   with the agent's state in `drawer.rs` (`render_panel_status`).

use gpui::{AnyElement, App, Div, Hsla, Window, div, prelude::*, px, relative};

use crate::cinema::{ButtonSize, button};
use crate::lettering::{CutInk, render_export_cut};
use crate::motion::{
    MotionSpec, SoftColor, hover_tween, mix, motion_reduced, presence_keep, presence_w, tween,
};
use crate::state::{ActiveRender, AppScreen, AppState, OverlayState, StageMode};
use crate::theme::{BundledFonts, Geometry, KinoTheme, hex, hexa};
use crate::ui_rules::{ControlRole, claim_control};

/// Events of the title, its menu, Export and the page strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TopbarEvent {
    GoYourVideo,
    /// Always the Home screen, with its videos page shut.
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
    OpenAppearanceSettings,
    OpenUpdates,
    OpenCrewActivity,
    ToggleRenderMenu,
    OpenRenders,
    ToggleRecorderPopover,
    StopRecording,
    OpenNeeds,
}

/// The project's title and Export. `alone` is true while the side panel is shut: what the panel
/// would show (a question that waits, Pause and Stop) then stands before the title.
pub fn render_panel_head<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    alone: bool,
    on_event: F,
) -> Div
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
            .children(crate::drawer::agent_can_pause(state).then(|| {
                render_agent_controls(AgentControls::of(state), theme, false, on_event.clone())
            }));
    }

    let recording = state.recorder_snapshot.active || state.recording;
    if recording {
        let on_rec = on_event.clone();
        row = row.child(crate::recorder_popover::render_topbar_record_pod(
            state,
            theme,
            fonts,
            move |_, window, cx| on_rec(TopbarEvent::ToggleRecorderPopover, window, cx),
        ));
    }

    claim_control(ControlRole::ExportVideo, "topbar-render");
    let running = state.voice.active_render.as_ref();
    row.child(
        div()
            .min_w(px(0.0))
            .map(|d| if alone { d } else { d.flex_1() })
            .flex()
            .flex_row()
            .items_center()
            .child(render_title_box(state, theme, alone, on_event.clone()))
            .child(ExportCut {
                accent: crate::drawer::state_ink(state).accent,
                dark: theme.mode.is_dark(),
                running: running.map(|render| render.progress_pct.min(100)),
                on_event,
            }),
    )
}

/// How many things wait for the person.
fn needs_count(state: &AppState) -> usize {
    if !state.needs_items.is_empty() {
        state.needs_items.len()
    } else {
        usize::from(state.decision.is_some())
    }
}

/// Room EXPORT and the title share, so their slants run side by side.
const CUT_OVERLAP: f32 = 14.0;

/// The project's title, in the slanted shape beside EXPORT. A click opens the menu with
/// everything the top bar used to hold.
fn render_title_box<F>(state: &AppState, theme: &KinoTheme, alone: bool, on_event: F) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    claim_control(ControlRole::ProjectPicker, "topbar-project-switcher");
    let open = matches!(state.overlay, OverlayState::ProjectSwitcher);
    let ink = crate::cinema::ink(theme);
    let shape = if theme.mode.is_dark() {
        hexa(0x00000052)
    } else {
        hexa(0xffffff99)
    };
    div()
        .min_w(px(0.0))
        .map(|d| if alone { d.w(px(186.0)) } else { d.flex_1() })
        .child(
            div()
                .id("topbar-project-switcher")
                .role(gpui::Role::Button)
                .aria_label(format!("{}, video menu", state.project.title))
                .aria_expanded(open)
                .tab_index(0)
                .relative()
                .h(px(44.0))
                .w_full()
                .pl(px(16.0))
                .pr(px(26.0))
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(14.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(ink)
                .focus_visible(|s| s.underline())
                .child(hover_tween("title-shape", move |t| {
                    let lift = mix(shape, ink.opacity(shape.a), t * 0.16);
                    div()
                        .absolute()
                        .inset_0()
                        .child(crate::lettering::title_cut_shape(lift))
                }))
                .child(
                    div()
                        .relative()
                        .min_w(px(0.0))
                        .truncate()
                        .child(crate::motion::text_swap(
                            "switcher-words",
                            state.project.title.clone(),
                        )),
                )
                .on_click(move |_, window, cx| {
                    on_event(TopbarEvent::ToggleProjectSwitcher, window, cx);
                }),
        )
}

/// EXPORT in drawn letters, lit in the color of what goes on. A click opens the export menu, or
/// the exports while one runs.
#[derive(IntoElement)]
struct ExportCut<F: Fn(TopbarEvent, &mut Window, &mut App) + 'static> {
    accent: Hsla,
    dark: bool,
    /// How far a running export is, in percent.
    running: Option<u8>,
    on_event: F,
}

impl<F: Fn(TopbarEvent, &mut Window, &mut App) + 'static> RenderOnce for ExportCut<F> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let still = motion_reduced(cx);
        let color = window.use_keyed_state("export-light", cx, |_, _| {
            SoftColor::new(self.accent, MotionSpec::LIGHT)
        });
        let accent = color.update(cx, |color, _| {
            color.set(self.accent, crate::motion::now());
            color.sample(window, still)
        });
        let ink = if self.dark {
            let letters = mix(hex(0xffffff), accent, 0.06);
            CutInk::on_dark(letters, mix(accent, hex(0xffffff), 0.22), accent)
        } else {
            CutInk::on_light(accent, accent)
        };
        let spoken = match self.running {
            Some(pct) => format!("Export, {pct}% saved"),
            None => "Export".to_string(),
        };
        let (busy, on_event) = (self.running.is_some(), self.on_event);
        render_export_cut("topbar-render", 44.0, ink, None)
            .aria_label(spoken)
            .tab_index(0)
            .cursor_pointer()
            .ml(px(-CUT_OVERLAP))
            .rounded(px(12.0))
            .focus_visible(move |s| s.bg(accent.opacity(0.3)))
            .on_click(move |_, window, cx| {
                let event = if busy {
                    TopbarEvent::OpenRenders
                } else {
                    TopbarEvent::ToggleRenderMenu
                };
                on_event(event, window, cx);
            })
    }
}

/// How far a running export is, on Home, Settings and the videos page. Its click opens the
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
        .rounded(px(12.0))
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
    glow: Hsla,
}

impl AgentControls {
    /// Call it once per screen that shows the buttons: it claims their job.
    pub fn of(state: &AppState) -> Self {
        claim_control(ControlRole::PauseAgent, "topbar-hold");
        Self {
            held: state.held,
            team: crate::panel_team::team_size(state) > 1,
            glow: crate::drawer::state_ink(state).accent,
        }
    }
}

/// Pause (or Resume) and Stop. They are on screen once: under the agent's state in the side
/// panel, or in the floating row while the panel is shut. With a team they act on everyone.
pub fn render_agent_controls<F>(
    controls: AgentControls,
    theme: &KinoTheme,
    wide: bool,
    on_event: F,
) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let ink = crate::cinema::ink(theme);
    let AgentControls { held, team, glow } = controls;
    let (word, mark, spoken) = match (held, team) {
        (true, false) => ("Resume", "M4 2 L22 12 L4 22 Z", "Resume agent"),
        (true, true) => ("Resume all", "", "Resume all agents"),
        (false, true) => ("Pause all", "", "Pause all agents"),
        (false, false) => (
            "Pause",
            "M4 2 L9 2 L9 22 L4 22 Z M15 2 L20 2 L20 22 L15 22 Z",
            "Pause agent",
        ),
    };
    let (stop_word, stop_spoken) = if team {
        ("Stop all", "Stop all agents")
    } else {
        ("Stop", "Stop agent")
    };
    let on_stop = on_event.clone();
    let shaped = |b: crate::cinema::Button, mark: &'static str| {
        let b = if wide { b.wide() } else { b };
        let b = b.glow(glow);
        if mark.is_empty() {
            b
        } else {
            b.mark(crate::cinema::path_mark(mark, 12.0, ink))
        }
    };
    let cell = |el: crate::cinema::Button| div().when(wide, |d| d.flex_1()).child(el);
    div()
        .flex()
        .flex_row()
        .flex_shrink_0()
        .gap(px(8.0))
        .when(wide, |d| d.w_full())
        .child(cell(
            shaped(button("topbar-hold", word, theme), mark)
                .spoken(spoken)
                .on_click(move |_, window, cx| on_event(TopbarEvent::ToggleHold, window, cx)),
        ))
        .child(cell(
            shaped(
                button("topbar-stop", stop_word, theme),
                if team {
                    ""
                } else {
                    "M3 3 L21 3 L21 21 L3 21 Z"
                },
            )
            .spoken(stop_spoken)
            .on_click(move |_, window, cx| on_stop(TopbarEvent::StopAgent, window, cx)),
        ))
}

/// The strip over Home, Settings and the videos page: a way Home at the left (not on Home
/// itself), and at the right a running export, the way back to the video and Settings.
pub fn render_page_strip<F>(
    state: &AppState,
    theme: &KinoTheme,
    window_w: f32,
    fullscreen: bool,
    on_event: F,
) -> AnyElement
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_home = state.screen == AppScreen::YourVideo && state.stage_mode == StageMode::NewVideo;
    let in_settings = matches!(state.screen, AppScreen::Settings(_));
    let on_brand = on_event.clone();
    let mut left = div().flex().flex_row();
    if !on_home || state.home_vault_open {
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
        let on_back = on_event.clone();
        right = right
            .child(presence_keep(
                "topbar-render-in",
                state.voice.active_render.clone(),
                move |render, t| {
                    render_export_progress(&render, &strip_theme, on_render).opacity(t)
                },
            ))
            .child(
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
        .pr(px(24.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(left)
        .child(right)
        .into_any_element()
}
