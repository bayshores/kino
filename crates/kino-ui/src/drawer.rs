//! The Director notes panel beside the stage, plus its quiet `36px` idle edge rail.
//!
//! Three views share one header: notes (the conversation), Activity and Project. The open view's
//! name is the title; the other two are quiet links beside it.
//! - Automatic `Crew` control strip inside `Activity` only when 2 or more agents run.
//! - Strictly omits every empty section inside `Project` (never draws a heading over empty text).
//! - No duplicate Render button inside `Project`.

use gpui::{
    AnyElement, App, Div, FontWeight, Hsla, SharedString, Stateful, Window, div, prelude::*, px,
};

use crate::components::{
    ChipTone, CrystalTone, OpticalMaterial, badge_chip, compact_button, crystal_button,
    hairline_divider, liquid_glass_sheet, lock_clamp_mark, machined_well, optical_drop_shadows,
    optical_surface_backdrop, start_shutter_mark,
};
use crate::input::render_editable_multiline;
use crate::live_bridge::NoteActionKind;
use crate::state::{
    ActivityTurn, AppState, ChatMessage, CheckSeverity, CrewMember, DrawerTab, FoundRef,
    InspectedFrame, MaterialNeed, MediaItem, NeedsItem, NoteRow, NoteStatus, QualityCheck,
    RenderRecord, StopCheckpoint, StoppedEdit, StudyingView, ToggleDrawer, ToolCallItem, UndoTurn,
    ViewerComment, WorkStep, format_agent_label, format_short_time,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};
use crate::tool_browser::{BrowserView, render_tool_browser, render_tool_chips};

/// Live interactive composer state passed into `render_drawer_with`.
#[derive(Clone, Copy, Debug, Default)]
pub struct DrawerInputState<'a> {
    pub composer_text: &'a str,
    pub composer_focused: bool,
    pub comment_on_frame: bool,
    /// The tool browser over the chat box. `None` shows it at rest, as the state says.
    pub tools: Option<&'a BrowserView>,
    /// Fade (0 to 1) and rise in pixels of the view under the tabs while it changes; the tabs
    /// themselves stay still. `None` shows the view at rest.
    pub body_reveal: Option<(f32, f32)>,
    /// The caret is in the Activity log's filter (`/`).
    pub activity_filter_focused: bool,
}

/// One left and right edge for everything in the panel.
const PANEL_INSET: f32 = 20.0;

thread_local! {
    /// Where the Notes feed is scrolled to.
    static CHAT_SCROLL: gpui::ScrollHandle = gpui::ScrollHandle::new();
    /// What the feed held when last drawn, so a new message or step can follow it down.
    static CHAT_FEED_KEY: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Follows the Notes feed down when a message or step arrives, unless the person has scrolled
/// up to read (more than a line from the end).
fn follow_chat_feed(state: &AppState) -> gpui::ScrollHandle {
    let scroll = CHAT_SCROLL.with(|handle| handle.clone());
    let key = text_key(&format!(
        "{}|{}|{}|{}",
        state.chat_messages.len(),
        state
            .chat_messages
            .last()
            .map(|m| m.id.as_str())
            .unwrap_or(""),
        state.live_steps.len(),
        state.live_steps.iter().filter(|s| s.done).count(),
    ));
    if CHAT_FEED_KEY.with(|last| last.replace(key)) != key {
        let from_end = f32::from(scroll.max_offset().y) + f32::from(scroll.offset().y);
        if from_end.abs() < 48.0 {
            scroll.scroll_to_bottom();
        }
    }
    scroll
}

/// Interactive events emitted by controls inside the 3-View Drawer.
#[derive(Clone, Debug, PartialEq)]
pub enum DrawerEvent {
    ExpandRail,
    SelectTab(DrawerTab),
    SetChatNotesOnly(bool),
    /// Opens a step list in full, or folds it again (a message id, or the live list's id).
    ToggleWorkSteps(String),
    FocusComposer,
    SendChat,
    ToggleCommentOnFrame,
    /// The + button: opens or closes the tool browser.
    ToggleTools,
    CloseTools,
    FocusToolSearch,
    /// Adds a tool to the note, or takes it off.
    ToggleTool(&'static str),
    /// The pointer came over a tool's card (true) or left it.
    HoverTool(&'static str, bool),
    OpenNeedsItem(String),
    /// The person's answer on a note, a stopped edit or a material need.
    NoteAnswer(crate::live_bridge::NoteActionKind),
    AskToFixCheck(String),
    ReopenStop(String),
    SendCommentToAgent(String),
    StopAgent,
    /// Start the agent app again on the last note (it was not found before).
    RetryAgent,
    /// Open Settings > Agents to set up the agent app.
    OpenAgentSettings,
    /// Open the rewind dialog directly on a user note.
    OpenRewind(String),
    ToggleRawCalls,
    UndoTurn,
    /// Opens a turn for review (marks what it changed), or closes the review.
    ReviewTurn(String),
    /// Reverts the reviewed turn, newest or older.
    RevertTurn(String),
    /// A frame the agent looked at was clicked: show that scene at that time.
    SeeLooked {
        scene_id: String,
        time_secs: f64,
    },
    SeeCall(String),
    CrewWatch(String),
    CrewHold(String),
    CrewStop(String),
    AddFiles,
    SeekToTime(f64),
    RevealRender(String),
    /// The Activity log's filter line was clicked.
    FocusActivityFilter,
    /// A found sound effect marked use (true) or no (false).
    MarkSound {
        id: String,
        used: bool,
    },
}

/// Whether a turn matches the Activity log's filter: every word, in its summary or a call.
pub fn turn_matches_filter(turn: &ActivityTurn, filter: &str) -> bool {
    let words: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return true;
    }
    let mut text = turn.summary.to_lowercase();
    for call in &turn.calls {
        text.push(' ');
        text.push_str(&call.summary.to_lowercase());
        text.push(' ');
        text.push_str(&call.tool_name.to_lowercase());
        text.push(' ');
        text.push_str(&call.detail.to_lowercase());
    }
    words.iter().all(|word| text.contains(word.as_str()))
}

/// Renders the 3-view drawer or its slim `36px` idle-folded edge rail with default action dispatch.
pub fn render_drawer(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
) -> AnyElement {
    render_drawer_with(
        state,
        theme,
        fonts,
        width,
        DrawerInputState::default(),
        |event, window, cx| match event {
            DrawerEvent::ExpandRail => window.dispatch_action(Box::new(ToggleDrawer), cx),
            DrawerEvent::UndoTurn => window.dispatch_action(Box::new(UndoTurn), cx),
            _ => {}
        },
    )
}

/// Renders the 3-view drawer or its slim `36px` idle-folded edge rail, routing every click through `on_event`.
pub fn render_drawer_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
    input: DrawerInputState<'_>,
    on_event: F,
) -> AnyElement
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    if (state.drawer_idle_rail && !state.drawer_pinned) || width <= Geometry::DRAWER_RAIL_W + 4.0 {
        return render_drawer_rail_with(state, theme, fonts, on_event);
    }

    let body = match state.drawer_tab {
        DrawerTab::Chat => render_chat_view(state, theme, fonts, width, input, on_event.clone()),
        DrawerTab::Activity => render_activity_view(
            state,
            theme,
            fonts,
            input.activity_filter_focused,
            on_event.clone(),
        ),
        DrawerTab::Project => render_project_view(state, theme, fonts, on_event.clone()),
    };

    let dark = theme.mode == ThemeMode::Dark;
    let mut shell = div()
        .w_full()
        .h_full()
        .min_h(px(0.0))
        .rounded(px(crate::theme::panel_radius()))
        .bg(crate::theme::panel_base(theme))
        .border_1()
        .border_color(if dark {
            hexa(0xffffff1e)
        } else {
            hexa(0x12161f1f)
        })
        .when(crate::theme::matte_look(), |d| {
            d.border_0().border_l_1().border_color(theme.line_soft)
        })
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(render_tab_bar(state, theme, fonts, on_event.clone()));

    // The card fades and rises in when a new item needs the person, and its height eases open
    // and shut, so the panel below slides instead of jumping.
    let first_need = state
        .needs_items
        .first()
        .map(|item| (item.clone(), state.needs_items.len()));
    let (need_theme, need_fonts) = (*theme, fonts.clone());
    shell = shell.child(crate::motion::presence_keep_h(
        "needs-you-room",
        first_need,
        move |(item, count), t| {
            crate::motion::entrance(
                SharedString::from(format!("needs-you-{}", item.id)),
                render_needs_you_card(&item, count, &need_theme, &need_fonts, on_event).opacity(t),
            )
            .duration(crate::motion::MotionSpec::ITEM_ENTER)
            .rise(crate::motion::MotionSpec::ITEM_RISE_PX)
        },
    ));

    let (body_alpha, body_rise) = input.body_reveal.unwrap_or((1.0, 0.0));
    shell
        .child(
            div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .flex()
                .flex_col()
                .opacity(body_alpha)
                .mt(px(body_rise))
                .child(body),
        )
        .into_any_element()
}

fn render_needs_you_card<F>(
    item: &NeedsItem,
    total_count: usize,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let id = item.id.clone();
    let count_badge = if total_count > 1 {
        format!("{total_count} waiting")
    } else {
        "Needs you".to_string()
    };
    let card_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };
    let pill_mat = OpticalMaterial::AuroFlow(CrystalTone::Amber);

    div()
        .w_full()
        .flex_shrink_0()
        .px(px(12.0))
        .pt(px(6.0))
        .child(
            div()
                .w_full()
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(14.0))
                .relative()
                .border_1()
                .border_color(theme.auro_tungsten_rim.opacity(0.65))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(optical_surface_backdrop(card_mat, 14.0, theme))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .px(px(8.0))
                                        .py(px(2.0))
                                        .rounded(px(999.0))
                                        .relative()
                                        .text_color(theme.redo_ink)
                                        .font_family(fonts.display.clone())
                                        .text_size(px(Geometry::TEXT_MONO_CHIP))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(optical_surface_backdrop(pill_mat, 999.0, theme))
                                        .child(count_badge),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg0)
                                        .child(item.label.clone()),
                                ),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                .text_color(theme.fg1)
                                .child(item.detail.clone()),
                        ),
                )
                .child(
                    compact_button("drawer-needs-open", "Open", false, theme).on_click(
                        move |_, window, cx| {
                            on_event(DrawerEvent::OpenNeedsItem(id.clone()), window, cx);
                        },
                    ),
                ),
        )
}

/// Renders the quiet `DRAWER_RAIL_W` (`36px`) idle edge rail when the drawer is auto-folded.
pub fn render_drawer_rail(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> AnyElement {
    render_drawer_rail_with(state, theme, fonts, |_, window, cx| {
        window.dispatch_action(Box::new(ToggleDrawer), cx);
    })
}

fn render_drawer_rail_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> AnyElement
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let open_checks = state.open_check_count();
    let dot_color = if state.held {
        theme.needs_orange
    } else if state.voice.working {
        theme.accent
    } else {
        theme.ok
    };

    let mut rail = liquid_glass_sheet(theme, 20.0)
        .id("drawer-idle-rail")
        .w(px(Geometry::DRAWER_RAIL_W))
        .h_full()
        .flex_shrink_0()
        .py(px(12.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_between()
        .cursor_pointer()
        .child(crate::components::control_wash(999.0, false, theme))
        .on_click(move |_, window, cx| on_event(DrawerEvent::ExpandRail, window, cx))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_end()
                        .gap(px(2.0))
                        .h(px(10.0))
                        .child(div().w(px(2.0)).h(px(5.0)).rounded(px(1.0)).bg(dot_color))
                        .child(div().w(px(2.0)).h(px(10.0)).rounded(px(1.0)).bg(dot_color))
                        .child(div().w(px(2.0)).h(px(7.0)).rounded(px(1.0)).bg(dot_color)),
                )
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(Geometry::TEXT_MONO_CHIP))
                        .text_color(theme.fg_mid)
                        .child("‹"),
                ),
        );

    if open_checks > 0 {
        rail = rail.child(badge_chip(
            open_checks.to_string(),
            ChipTone::Yellow,
            theme,
            fonts,
        ));
    }

    rail.into_any_element()
}

/// Quiet label color used for section labels and inactive view names.
fn quiet_ink(theme: &KinoTheme) -> Hsla {
    if theme.mode == ThemeMode::Dark {
        hex(0x8593a8)
    } else {
        theme.fg2
    }
}

/// Small pill used in the panel header rows. `tone`: 0 neutral, 1 selected, 2 sea-glass, 3 amber.
fn note_chip(tone: u8, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let dark = theme.mode == ThemeMode::Dark;
    let (bg, rim, fg) = match (tone, dark) {
        (1, true) => (hexa(0xffffff1e), hexa(0xffffff66), hex(0xf4f7fc)),
        (1, false) => (hexa(0x12161f14), hexa(0x12161f55), theme.fg0),
        (2, true) => (hexa(0x11372b99), hexa(0x58e4b555), hex(0xc9fdec)),
        (2, false) => (hexa(0x167a561e), hexa(0x167a5655), hex(0x0f5e42)),
        (3, true) => (hexa(0x5c3d1a80), hexa(0xf5b87466), hex(0xffe6c7)),
        (3, false) => (hexa(0xbd64181f), hexa(0xbd641866), hex(0x9a4b0b)),
        (_, true) => (hexa(0xffffff0a), hexa(0xffffff1c), hex(0xaeb8c8)),
        (_, false) => (hexa(0x12161f0a), hexa(0x12161f1c), theme.fg_mid),
    };
    if crate::theme::matte_look() {
        // No pill: plain words. A selected filter gets a quiet fill; tone lives in the ink.
        let fg = match tone {
            1 => theme.fg0,
            2 => theme.ok,
            3 => theme.needs_orange,
            _ => theme.fg1,
        };
        return div()
            .h(px(26.0))
            .rounded(px(6.0))
            .when(tone == 1, |d| d.bg(theme.fg0.opacity(0.10)))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(7.0))
            .font_family(fonts.ui_sans.clone())
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .whitespace_nowrap();
    }
    div()
        .h(px(26.0))
        .px(px(10.0))
        .rounded(px(999.0))
        .bg(bg)
        .border_1()
        .border_color(rim)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .font_family(fonts.ui_sans.clone())
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .whitespace_nowrap()
}

/// Panel header: the three views, always in the same order and the same place. The open one
/// is bright and carries a line that slides to the next pick.
fn render_tab_bar<F>(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts, on_event: F) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let open_checks = state.open_check_count();
    let has_error = state
        .checks
        .iter()
        .any(|c| c.severity == CheckSeverity::Error);
    let quiet = quiet_ink(theme);
    let hover_fg = theme.fg0;
    let line_color = theme.fg0;
    let tab_line = move || {
        div()
            .flex()
            .flex_col()
            .justify_end()
            .child(div().w_full().h(px(2.0)).bg(line_color))
    };
    let (thumb, collector) = crate::motion::sliding_thumb("drawer-tab-line", move |size| {
        tab_line().w(size.width).h(size.height).into_any_element()
    });

    let mut tabs = div()
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(22.0))
        .child(thumb);

    for tab in DrawerTab::ALL {
        let active = state.drawer_tab == tab;
        let label = match tab {
            DrawerTab::Chat => "Notes",
            _ => tab.label(),
        };
        let on_tab = on_event.clone();
        let mut item = div()
            .id(SharedString::from(format!("drawer-tab-{}", tab.label())))
            .relative()
            .h(px(34.0))
            .flex()
            .flex_row()
            .items_center()
            .font_family(fonts.display.clone())
            .text_size(px(14.0))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .cursor_pointer()
            .when(!active, |el| el.hover(move |s| s.text_color(hover_fg)))
            .on_click(move |_, window, cx| on_tab(DrawerEvent::SelectTab(tab), window, cx))
            .child(label);

        let count = if tab == DrawerTab::Project && open_checks > 0 {
            Some((open_checks, if has_error { 2_u8 } else { 1 }))
        } else if tab == DrawerTab::Activity && state.show_crew_bar() {
            Some((state.crew.len(), 0))
        } else {
            None
        };
        // The count eases its room in and out and its digits ease their width, so the tab
        // words and the tabs beside it do not jump when a check opens or an agent joins.
        let inks = (theme.err, theme.needs_orange, theme.fg2);
        item = item.child(crate::motion::presence_keep(
            SharedString::from(format!("drawer-tab-count-{}", tab.label())),
            count,
            move |(n, tone), t| {
                let ink = match tone {
                    2 => inks.0,
                    1 => inks.1,
                    _ => inks.2,
                };
                crate::motion::ease_size(
                    "drawer-tab-count-room",
                    crate::motion::SizeAxis::Width,
                    t,
                    div()
                        .ml(px(5.0))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(ink)
                        .opacity(t)
                        .child(crate::motion::text_swap(
                            "drawer-tab-count-words",
                            n.to_string(),
                        )),
                )
            },
        ));
        if active {
            item = item.child(crate::motion::slide_probe(tab_line().absolute().inset_0()));
        }
        // The open tab's ink eases up and the one left behind eases down.
        let lit = theme.fg0;
        tabs = tabs.child(crate::motion::tween_on(
            SharedString::from(format!("drawer-tab-ink-{}", tab.label())),
            active,
            move |t| item.text_color(crate::motion::mix(quiet, lit, t)),
        ));
    }

    div()
        .w_full()
        .flex_shrink_0()
        .px(px(PANEL_INSET))
        .pt(px(10.0))
        .pb(px(6.0))
        .flex()
        .flex_row()
        .items_center()
        .child(tabs.child(collector))
}

// ============================================================================
// View 1: Chat (messages + inline frame-pinned notes + composer)
// ============================================================================

fn render_chat_view<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
    input: DrawerInputState<'_>,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let _ = width;
    let any_working = state.voice.working || state.crew.iter().any(|c| c.working);

    // Nothing can work on the note: the agent app was not found on this Mac.
    let no_agent = !state.held && !any_working && state.agent_missing.is_some();
    // State of the work, and how many beats are locked.
    let (status_text, dot) = if state.held {
        ("Paused", theme.auro_tungsten_rim)
    } else if any_working {
        ("Working", theme.ok)
    } else if no_agent {
        ("No agent", theme.needs_orange)
    } else {
        ("Ready", quiet_ink(theme))
    };
    let matte = crate::theme::matte_look();
    let status_mark = if matte {
        let mode = if state.held {
            crate::components::MeterMode::Paused
        } else if any_working {
            crate::components::MeterMode::Working
        } else {
            crate::components::MeterMode::Ready
        };
        crate::components::status_meter(mode, dot)
    } else {
        div().w(px(6.0)).h(px(6.0)).rounded(px(999.0)).bg(dot)
    };
    let row_gap = if matte { 16.0 } else { 4.0 };
    // An idle panel says nothing: the status shows only while working, paused or stuck.
    let show_status = state.held || any_working || no_agent;
    // The status chip fades in and out, and its words cross-fade between Working and Paused.
    // The gap after it travels with it, so an empty slot adds no space.
    let status_gap = if state.locked_beats.is_empty() {
        0.0
    } else {
        row_gap
    };
    let status_chip = note_chip(0, theme, fonts)
        .when(matte, |d| d.text_color(theme.fg_mid))
        .mr(px(status_gap))
        .child(status_mark)
        .child(crate::motion::text_swap("chat-status-words", status_text));
    let mut header_left = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(row_gap))
        .child(
            div()
                .flex()
                .mr(px(-status_gap))
                .child(crate::motion::presence_w(
                    "chat-status",
                    show_status,
                    move |t| status_chip.opacity(t),
                )),
        );
    {
        let sea_fg = if matte {
            theme.ok
        } else if theme.mode == ThemeMode::Dark {
            hex(0xc9fdec)
        } else {
            hex(0x0f5e42)
        };
        // The chip's room glides in as the first beat locks, and its count words ease their
        // width when the number grows.
        let locked = (!state.locked_beats.is_empty()).then_some(state.locked_beats.len());
        let (lock_theme, lock_fonts) = (*theme, fonts.clone());
        header_left = header_left.child(crate::motion::presence_keep(
            "chat-locked",
            locked,
            move |count, t| {
                crate::motion::ease_size(
                    "chat-locked-room",
                    crate::motion::SizeAxis::Width,
                    t,
                    note_chip(2, &lock_theme, &lock_fonts)
                        .opacity(t)
                        .child(lock_clamp_mark(sea_fg, true))
                        .child(crate::motion::text_swap(
                            "chat-locked-words",
                            format!("{count} locked"),
                        )),
                )
            },
        ));
    }

    let on_notes = on_event.clone();
    let notes_only = state.chat_notes_only;
    // The filter is offered only when there is a frame note to filter to.
    let show_filter = notes_only || state.chat_messages.iter().any(|m| m.is_frame_note);
    // Each chip here eases its room in and out, with the 4 px before it inside that room, so the
    // others glide instead of jumping.
    let filter_chip = note_chip(if notes_only { 1 } else { 0 }, theme, fonts)
        .id("chat-filter-notes")
        .when(matte, |d| d.px(px(8.0)))
        .cursor_pointer()
        .child(crate::components::control_wash(6.0, false, theme))
        .on_click(move |_, window, cx| {
            on_notes(DrawerEvent::SetChatNotesOnly(!notes_only), window, cx);
        })
        .child("Frame notes");
    let mut header_right = div()
        .flex()
        .flex_row()
        .items_center()
        .child(crate::motion::presence_w(
            "chat-frame-notes",
            show_filter,
            move |t| filter_chip.ml(px(4.0)).opacity(t),
        ));
    // Stop stays in the header only while the user is typing (when the composer button is Send).
    // While the composer is empty and working, the primary Stop button sits right in the composer.
    // It eases its room in and out, so the chips beside it glide.
    let show_header_stop = any_working && !input.composer_text.trim().is_empty();
    let on_stop = on_event.clone();
    let stop_chip = note_chip(0, theme, fonts)
        .id("chat-stop-agent")
        .when(matte, |d| d.px(px(8.0)))
        .text_color(theme.fg0)
        .cursor_pointer()
        .child(crate::components::control_wash(6.0, false, theme))
        .on_click(move |_, window, cx| on_stop(DrawerEvent::StopAgent, window, cx))
        .child("Stop");
    header_right = header_right.child(crate::motion::presence_w(
        "chat-stop",
        show_header_stop,
        move |t| stop_chip.ml(px(4.0)).opacity(t),
    ));

    // No agent: try again, or set the agent app up in Settings.
    let on_retry = on_event.clone();
    let on_setup = on_event.clone();
    let agent_name = state.agent_missing.clone().unwrap_or_default();
    let retry_chip = note_chip(0, theme, fonts)
        .id("chat-retry-agent")
        .when(matte, |d| d.px(px(8.0)))
        .cursor_pointer()
        .child(crate::components::control_wash(6.0, false, theme))
        .on_click(move |_, window, cx| on_retry(DrawerEvent::RetryAgent, window, cx))
        .child("Try again");
    let setup_chip = note_chip(0, theme, fonts)
        .id("chat-setup-agent")
        .when(matte, |d| d.px(px(8.0)))
        .cursor_pointer()
        .child(crate::components::control_wash(6.0, false, theme))
        .on_click(move |_, window, cx| on_setup(DrawerEvent::OpenAgentSettings, window, cx))
        .child(format!("Set up {agent_name}"));
    header_right = header_right.child(crate::motion::presence_w(
        "chat-no-agent",
        no_agent,
        move |t| {
            div()
                .flex()
                .flex_row()
                .gap(px(4.0))
                .ml(px(4.0))
                .opacity(t)
                .child(retry_chip)
                .child(setup_chip)
        },
    ));

    let header_has_content =
        show_status || show_filter || any_working || no_agent || !state.locked_beats.is_empty();
    let header = div()
        .w_full()
        .flex_shrink_0()
        .px(px(PANEL_INSET))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(4.0))
        .child(header_left.flex_shrink_0())
        .child(header_right.when(matte, |d| d.mr(px(-8.0))).flex_shrink_0());
    // The header's padding eases open and shut as its chips come and go.
    let header = crate::motion::tween_on("chat-header-pad", header_has_content, move |t| {
        header.pt(px(10.0 * t)).pb(px(8.0 * t))
    });

    let visible: Vec<&ChatMessage> = state
        .chat_messages
        .iter()
        .filter(|m| !state.chat_notes_only || m.is_frame_note)
        .collect();

    let mut list = div()
        .id("drawer-chat-scroll")
        .track_scroll(&follow_chat_feed(state))
        .flex_1()
        .min_h(px(72.0))
        .w_full()
        .overflow_y_scroll()
        .px(px(PANEL_INSET))
        .py(px(8.0))
        .flex()
        .flex_col()
        .gap(px(10.0));

    // Stopped edits and material needs wait for an answer above the conversation.
    for item in &state.notes_view.stopped {
        list = list.child(
            crate::motion::entrance(
                SharedString::from(format!("stopped-{}", item.id)),
                render_stopped_card(item, theme, fonts, on_event.clone()),
            )
            .duration(crate::motion::MotionSpec::ITEM_ENTER)
            .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
        );
    }
    for need in &state.notes_view.needs {
        list = list.child(
            crate::motion::entrance(
                SharedString::from(format!("need-{}", need.id)),
                render_need_card(need, theme, fonts, on_event.clone()),
            )
            .duration(crate::motion::MotionSpec::ITEM_ENTER)
            .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
        );
    }

    if visible.is_empty() {
        let empty_copy = if state.chat_notes_only {
            "No frame notes on this cut yet."
        } else {
            "Ask for a cut, drop a file, or leave a note on any frame."
        };
        list = list.child(
            div()
                .py(px(12.0))
                .text_size(px(13.5))
                .text_color(theme.fg1)
                .child(empty_copy),
        );
    } else {
        // A new message fades and rises in once; all of them arrive together, never one by one.
        for msg in visible {
            list = list.child(
                crate::motion::entrance(
                    SharedString::from(format!("chat-msg-{}", msg.id)),
                    render_chat_message(
                        msg,
                        state.notes_view.note_for(&msg.id),
                        &state.open_steps,
                        theme,
                        fonts,
                        on_event.clone(),
                    ),
                )
                .duration(crate::motion::MotionSpec::ITEM_ENTER)
                .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
            );
        }
    }

    // What the agent is doing now, or what it suggests next, closes the feed.
    // The idle line ("Ready when you are.") and the pause notice (already shown as `Paused`
    // in the header) are not next steps, so they are left out here.
    let headline = state.voice.headline.trim();
    let idle_line = !any_working && headline == "Ready when you are.";
    let hold_line = state.held && !any_working && headline.starts_with("On hold.");
    // While the agent works, each kino call it made this turn is a row, the running one last.
    let live_list = any_working && !state.live_steps.is_empty();
    if !state.chat_notes_only && live_list {
        let mut label_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .font_family(fonts.display.clone())
            .text_size(px(11.5))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(quiet_ink(theme))
                    .child("Now"),
            );
        if let Some(plan) = state.plan_progress.as_ref().filter(|p| p.total > 0) {
            let step_no = (plan.done + 1).min(plan.total);
            let words = if plan.current.is_empty() {
                format!("Step {step_no} of {}", plan.total)
            } else {
                format!("Step {step_no} of {} · {}", plan.total, plan.current)
            };
            label_row = label_row.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_color(theme.fg2)
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(words),
            );
        }
        list = list.child(
            div()
                .w_full()
                .py(px(6.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(label_row)
                .child(render_step_rows(
                    &state.live_steps,
                    crate::state::LIVE_STEPS_ID,
                    state.open_steps.contains(crate::state::LIVE_STEPS_ID),
                    theme,
                    fonts,
                    on_event.clone(),
                )),
        );
    }
    let shown_headline =
        (!live_list && !state.chat_notes_only && !headline.is_empty() && !idle_line && !hold_line)
            .then(|| (headline.to_string(), any_working));
    let (headline_ink, headline_words, headline_font) =
        (quiet_ink(theme), theme.fg_mid, fonts.display.clone());
    // The line's room eases open and shut, so the messages above it never jump.
    list = list.child(crate::motion::presence_keep_h(
        "chat-headline-block",
        shown_headline,
        move |(headline, working), t| {
            div()
                .w_full()
                .py(px(6.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .opacity(t)
                .child(
                    div()
                        .font_family(headline_font)
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(headline_ink)
                        .child(crate::motion::text_swap(
                            "chat-headline-label",
                            if working { "Now" } else { "Next up" },
                        )),
                )
                // New words fade in when the line changes; the line wraps, so no cross-fade.
                .child(
                    crate::motion::entrance(
                        SharedString::from(format!("chat-headline-{}", text_key(&headline))),
                        div()
                            .text_size(px(13.0))
                            .text_color(headline_words)
                            .child(headline),
                    )
                    .duration(crate::motion::MotionSpec::ITEM_ENTER)
                    .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
                )
        },
    ));

    div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .flex()
        .flex_col()
        .child(header)
        .child(list)
        .child(render_chat_composer(
            state, theme, fonts, width, input, on_event,
        ))
}

/// A list of steps, one line each: the mark (a bar when done, an orange dot when it failed, the
/// meter while it runs), the plain words with the agent's reason, and what the call did. Past
/// `WORK_STEPS_SHOWN`, older steps fold into a "+N earlier" chip until `open`.
fn render_step_rows<F>(
    steps: &[WorkStep],
    list_id: &str,
    open: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let shown = crate::state::WORK_STEPS_SHOWN;
    let hidden = if open {
        0
    } else {
        steps.len().saturating_sub(shown)
    };
    let mut rows = div().w_full().flex().flex_col().gap(px(5.0));
    if hidden > 0 || (open && steps.len() > shown) {
        let id = list_id.to_string();
        let words = if open {
            "Fewer".to_string()
        } else {
            format!("+{hidden} earlier")
        };
        rows = rows.child(
            div().flex().child(
                note_chip(0, theme, fonts)
                    .id(SharedString::from(format!("steps-more-{list_id}")))
                    .cursor_pointer()
                    .child(crate::components::control_wash(6.0, false, theme))
                    .on_click(move |_, window, cx| {
                        on_event(DrawerEvent::ToggleWorkSteps(id.clone()), window, cx);
                    })
                    .child(words),
            ),
        );
    }
    for (ix, step) in steps.iter().enumerate().skip(hidden) {
        let mark = if !step.done {
            crate::components::status_meter(crate::components::MeterMode::Working, theme.ok)
        } else if step.failed {
            div()
                .w(px(6.0))
                .h(px(6.0))
                .mx(px(2.0))
                .rounded(px(999.0))
                .bg(theme.needs_orange)
        } else {
            div().w(px(10.0)).h(px(2.5)).rounded(px(999.0)).bg(theme.ok)
        };
        // The words stay whole; the reason after them gives way with an ellipsis.
        let mut line = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_row()
            .text_size(px(12.5))
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(if step.done { theme.fg_mid } else { theme.fg0 })
                    .child(step.summary.clone()),
            );
        if !step.detail.is_empty() {
            line = line.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(quiet_ink(theme))
                    .child(format!(" · {}", step.detail)),
            );
        }
        let mut row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .w(px(12.0))
                    .flex()
                    .flex_shrink_0()
                    .justify_center()
                    .child(mark),
            )
            .child(line);
        if !step.result.is_empty() {
            row = row.child(
                div()
                    .flex_shrink_0()
                    .font_family(fonts.display.clone())
                    .text_size(px(Geometry::TEXT_MONO_CHIP))
                    .text_color(quiet_ink(theme))
                    .child(step.result.clone()),
            );
        }
        // A new step fades and rises in once.
        rows = rows.child(
            crate::motion::entrance(SharedString::from(format!("step-{list_id}-{ix}")), row)
                .duration(crate::motion::MotionSpec::ITEM_ENTER)
                .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
        );
    }
    rows
}

/// A short key for a line of words, so an element can be told apart when its words change.
fn text_key(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn render_chat_message<F>(
    msg: &ChatMessage,
    note: Option<&NoteRow>,
    open_steps: &std::collections::HashSet<String>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let note_line = note.map(|n| render_note_line(n, theme, fonts, on_event.clone()));
    let sender = if msg.is_user { "You" } else { "kino" };
    let sender_color = if !msg.is_user {
        quiet_ink(theme)
    } else if theme.mode == ThemeMode::Dark {
        hex(0x80c8ff)
    } else {
        theme.accent
    };

    let mut left_meta = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(Geometry::GAP))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(11.5))
                .font_weight(FontWeight::BOLD)
                .text_color(sender_color)
                .child(sender),
        );

    if let Some(secs) = msg.frame_time_secs {
        let on_seek = on_event.clone();
        let chip = if crate::theme::matte_look() {
            div()
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if msg.is_frame_note {
                    theme.accent
                } else {
                    theme.fg1
                })
                .whitespace_nowrap()
                .child(format!("at {}", format_short_time(secs)))
        } else if msg.is_frame_note {
            div()
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(Geometry::RADIUS_PILL))
                .bg(theme.sapphire_glow.opacity(0.65))
                .border_1()
                .border_color(theme.sapphire_rim)
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if theme.mode == ThemeMode::Dark {
                    theme.sapphire_ink
                } else {
                    theme.accent
                })
                .whitespace_nowrap()
                .child(format_short_time(secs))
        } else {
            badge_chip(format_short_time(secs), ChipTone::Neutral, theme, fonts)
        };
        left_meta = left_meta.child(
            div()
                .id(SharedString::from(format!("chat-time-{}", msg.id)))
                .cursor_pointer()
                .child(crate::components::control_wash(8.0, false, theme))
                .on_click(move |_, window, cx| on_seek(DrawerEvent::SeekToTime(secs), window, cx))
                .child(chip),
        );
    }

    let mut right_meta = div().flex().flex_row().items_center().gap(px(8.0));
    // Quiet rewind trigger on persisted user notes (matches Claude Code CLI rewind).
    if msg.is_user && !msg.id.starts_with("note-") && msg.id != "streaming" {
        let on_rewind = on_event.clone();
        let rewind_id = msg.id.clone();
        right_meta = right_meta.child(
            div()
                .id(SharedString::from(format!("chat-rewind-{}", msg.id)))
                .role(gpui::Role::Button)
                .aria_label("Rewind to this note")
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(6.0))
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(theme.fg2)
                .cursor_pointer()
                .child(crate::components::control_wash(6.0, false, theme))
                .on_click(move |_, window, cx| {
                    on_rewind(DrawerEvent::OpenRewind(rewind_id.clone()), window, cx);
                })
                .child("Rewind"),
        );
    }
    right_meta = right_meta.child(
        div()
            .font_family(fonts.display.clone())
            .text_size(px(Geometry::TEXT_MONO_CHIP))
            .text_color(theme.fg2)
            .child(msg.timestamp_label.clone()),
    );

    let meta_row = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(Geometry::GAP))
        .child(left_meta)
        .child(right_meta);

    // Non-ChatGPT Director Notes turn (F4 luminous sapphire bar for user, F9 cue-sheet for agent)
    let mut inner = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(meta_row)
        .child(
            div()
                .text_size(px(13.5))
                .text_color(if msg.is_user { theme.fg0 } else { theme.fg_mid })
                .child(msg.text.clone()),
        );

    if !msg.work_steps.is_empty() {
        // A finished reply folds its steps into one chip ("14 steps · 3 min"); a click opens them.
        let open = open_steps.contains(&msg.id);
        let total = msg.work_steps.len();
        let mut words = format!("{total} {}", if total == 1 { "step" } else { "steps" });
        let times: Vec<i64> = msg.work_steps.iter().filter_map(|s| s.at_ms).collect();
        if let (Some(first), Some(last)) = (times.iter().min(), times.iter().max()) {
            let mins = (last - first) / 60_000;
            if mins >= 1 {
                words.push_str(&format!(" · {mins} min"));
            }
        }
        let failed = msg.work_steps.iter().filter(|s| s.failed).count();
        if failed > 0 {
            words.push_str(&format!(" · {failed} failed"));
        }
        let msg_id = msg.id.clone();
        let on_toggle = on_event.clone();
        let chip = note_chip(if open { 1 } else { 0 }, theme, fonts)
            .id(SharedString::from(format!("steps-chip-{}", msg.id)))
            .cursor_pointer()
            .child(crate::components::control_wash(6.0, false, theme))
            .on_click(move |_, window, cx| {
                on_toggle(DrawerEvent::ToggleWorkSteps(msg_id.clone()), window, cx);
            })
            .child(words);
        let mut steps_box = div()
            .w_full()
            .mt(px(4.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(div().flex().child(chip));
        if open {
            steps_box = steps_box.child(render_step_rows(
                &msg.work_steps,
                &msg.id,
                true,
                theme,
                fonts,
                on_event.clone(),
            ));
        }
        inner = inner.child(steps_box);
    }

    if let Some(line) = note_line {
        inner = inner.child(line);
    }

    if msg.is_user {
        // A note's bar eases from blue to green once the person says it is done.
        let done = note.is_some_and(|n| n.status == NoteStatus::Done);
        let (open_col, done_col) = (theme.accent, theme.ok);
        let bar = crate::motion::tween_on(
            SharedString::from(format!("chat-bar-{}", msg.id)),
            done,
            move |t| {
                div()
                    .w(px(2.5))
                    .h_full()
                    .rounded(px(999.0))
                    .bg(crate::motion::mix(open_col, done_col, t))
            },
        );
        div()
            .w_full()
            .py(px(6.0))
            .flex()
            .flex_row()
            .items_stretch()
            .gap(px(10.0))
            .child(div().flex().flex_shrink_0().child(bar))
            .child(inner)
    } else {
        div().w_full().py(px(6.0)).flex().flex_col().child(inner)
    }
}

/// A frame note's state under its words: one word that cross-fades as it changes, the always
/// switch, and the answers the state allows ("Looks good" / "Not yet" once fixed, else "Done").
fn render_note_line<F>(note: &NoteRow, theme: &KinoTheme, fonts: &BundledFonts, on_event: F) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let id = note.id.clone();
    let word_ink = match note.status {
        NoteStatus::Fixed => theme.accent,
        NoteStatus::Done => theme.ok,
        _ => quiet_ink(theme),
    };
    let mut row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .id(SharedString::from(format!("note-status-{id}")))
                .role(gpui::Role::Status)
                .aria_label(format!("Note {}", note.status.word()))
                .font_family(fonts.display.clone())
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(word_ink)
                .mr(px(4.0))
                .child(crate::motion::text_swap(
                    SharedString::from(format!("note-word-{id}")),
                    note.status.word(),
                )),
        );

    let on_always = on_event.clone();
    let (always_id, always) = (id.clone(), note.always);
    row = row.child(
        note_chip(if always { 1 } else { 0 }, theme, fonts)
            .id(SharedString::from(format!("note-always-{id}")))
            .role(gpui::Role::Switch)
            .aria_label("Always")
            .aria_description("Keep this note for every later edit")
            .aria_toggled(if always {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .cursor_pointer()
            .child(crate::components::control_wash(6.0, false, theme))
            .on_click(move |_, window, cx| {
                on_always(
                    DrawerEvent::NoteAnswer(NoteActionKind::Always {
                        id: always_id.clone(),
                        on: !always,
                    }),
                    window,
                    cx,
                );
            })
            .child("Always"),
    );

    let answer = |key: &str, label: &'static str, primary: bool, action: NoteActionKind| {
        let on_answer = on_event.clone();
        compact_button(
            SharedString::from(format!("note-{key}-{id}")),
            label,
            primary,
            theme,
        )
        .role(gpui::Role::Button)
        .aria_label(label)
        .on_click(move |_, window, cx| {
            on_answer(DrawerEvent::NoteAnswer(action.clone()), window, cx);
        })
    };
    match note.status {
        NoteStatus::Fixed => {
            row = row
                .child(answer(
                    "good",
                    "Looks good",
                    true,
                    NoteActionKind::Resolve { id: id.clone() },
                ))
                .child(answer(
                    "notyet",
                    "Not yet",
                    false,
                    NoteActionKind::Reopen { id: id.clone() },
                ));
        }
        NoteStatus::Done => {}
        _ => {
            row = row.child(answer(
                "done",
                "Done",
                false,
                NoteActionKind::Resolve { id: id.clone() },
            ));
        }
    }
    row
}

/// A small quiet label over a card ("Stopped", "Material").
fn card_label(text: &'static str, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    div()
        .font_family(fonts.display.clone())
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(quiet_ink(theme))
        .child(text)
}

/// The frame shared by the stopped-edit and material-need cards.
fn answer_card(theme: &KinoTheme) -> Div {
    div()
        .w_full()
        .px(px(12.0))
        .py(px(10.0))
        .rounded(px(14.0))
        .border_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_col()
        .gap(px(6.0))
}

/// An agent edit stopped by an always note: keep what it would remove, or let the agent.
fn render_stopped_card<F>(
    item: &StoppedEdit,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let let_label = SharedString::from(format!("Let {}", item.agent));
    let button = |key: &str, label: SharedString, keep: bool| {
        let on_answer = on_event.clone();
        let id = item.id.clone();
        compact_button(
            SharedString::from(format!("stopped-{key}-{id}")),
            label.clone(),
            keep,
            theme,
        )
        .role(gpui::Role::Button)
        .aria_label(label)
        .on_click(move |_, window, cx| {
            on_answer(
                DrawerEvent::NoteAnswer(NoteActionKind::Stopped {
                    id: id.clone(),
                    keep,
                }),
                window,
                cx,
            );
        })
    };
    answer_card(theme)
        .child(card_label("Stopped", theme, fonts))
        .child(
            div()
                .text_size(px(13.5))
                .text_color(theme.fg0)
                .child(item.summary.clone()),
        )
        .when_some(item.note_text.clone(), |d, text| {
            d.child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.fg_mid)
                    .child(format!("\u{201c}{text}\u{201d}")),
            )
        })
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(6.0))
                .child(button("keep", "Keep it".into(), true))
                .child(button("let", let_label, false)),
        )
}

/// What the material cannot give the video: ready answers (the recommended one first),
/// "I have it" and "Do without"; once answered, the answer as a chip.
fn render_need_card<F>(
    need: &MaterialNeed,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut card = answer_card(theme)
        .child(card_label("Material", theme, fonts))
        .child(
            div()
                .text_size(px(13.5))
                .text_color(theme.fg0)
                .child(need.ask.clone()),
        );
    if let Some(answer) = &need.answered {
        return card.child(
            div().flex().child(
                crate::motion::entrance(
                    SharedString::from(format!("need-answer-{}", need.id)),
                    note_chip(2, theme, fonts).child(answer.clone()),
                )
                .duration(crate::motion::MotionSpec::ITEM_ENTER),
            ),
        );
    }
    let send = |answer: String| {
        let on_answer = on_event.clone();
        let id = need.id.clone();
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            on_answer(
                DrawerEvent::NoteAnswer(NoteActionKind::Need {
                    id: id.clone(),
                    answer: answer.clone(),
                }),
                window,
                cx,
            );
        }
    };
    for option in &need.options {
        let spoken = if option.recommended {
            format!("{}, recommended", option.label)
        } else {
            option.label.clone()
        };
        card = card.child(
            div()
                .id(SharedString::from(format!(
                    "need-option-{}-{}",
                    need.id, option.number
                )))
                .role(gpui::Role::Button)
                .aria_label(spoken)
                .aria_description(option.cost.clone())
                .w_full()
                .relative()
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(if option.recommended {
                    theme.accent.opacity(0.55)
                } else {
                    theme.line_soft
                })
                .cursor_pointer()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(crate::components::control_wash(10.0, false, theme))
                .on_click(send(format!("option {}", option.number)))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.fg0)
                        .child(option.label.clone()),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(8.0))
                        .text_size(px(11.5))
                        .text_color(quiet_ink(theme))
                        .child(option.cost.clone())
                        .when(option.recommended, |d| {
                            d.child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.accent)
                                    .child("Recommended"),
                            )
                        }),
                ),
        );
    }
    let plain = |key: &str, label: &'static str, answer: &str| {
        compact_button(
            SharedString::from(format!("need-{key}-{}", need.id)),
            label,
            false,
            theme,
        )
        .role(gpui::Role::Button)
        .aria_label(label)
        .on_click(send(answer.to_string()))
    };
    card.child(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(6.0))
            .child(plain("have", "I have it", "have"))
            .child(plain("drop", "Do without", "drop")),
    )
}

fn render_chat_composer<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
    input: DrawerInputState<'_>,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    // A range pointed at on the timeline names the stretch the note is about.
    let frame_label = match state.pointed_range {
        Some((start, end)) if input.comment_on_frame => crate::timeline::range_label(start, end),
        // A spot clicked on the picture: the note is pinned there.
        _ if input.comment_on_frame && state.pointed_spot.is_some() => {
            format!("{} pin", format_short_time(state.playhead_secs))
        }
        _ => format_short_time(state.playhead_secs),
    };
    let on_focus = on_event.clone();
    let on_toggle_picker = on_event.clone();
    let on_comment = on_event.clone();
    let on_send = on_event.clone();

    let browser = input
        .tools
        .cloned()
        .unwrap_or_else(|| BrowserView::at_rest(state));
    let composer = div()
        .relative()
        .w_full()
        .flex_shrink_0()
        .px(px(COMPOSER_INSET))
        .pt(px(8.0))
        .pb(px(16.0))
        .flex()
        .flex_col()
        .child(render_tool_browser(
            browser,
            COMPOSER_INSET,
            theme,
            fonts,
            on_event.clone(),
        ));

    // One capsule: tools, the frame-time chip, the text, Send.
    let dark = theme.mode == ThemeMode::Dark;
    let at_active = input.comment_on_frame;
    let matte = crate::theme::matte_look();
    let clear = gpui::hsla(0.0, 0.0, 0.0, 0.0);
    let at_tones = |on: bool| {
        let tones = match (on, dark) {
            (true, true) => (hexa(0x11372bcc), hexa(0x58e4b5aa), hex(0xc4fce7)),
            (true, false) => (hexa(0x167a5626), hexa(0x167a5677), hex(0x0f5e42)),
            (false, true) => (hexa(0xffffff0c), hexa(0xffffff22), hex(0x8593a8)),
            (false, false) => (hexa(0x12161f0a), hexa(0x12161f1c), theme.fg2),
        };
        if matte {
            (clear, clear, if on { theme.ok } else { theme.fg1 })
        } else {
            tones
        }
    };
    let at_pill = div()
        .id("chat-comment-frame")
        .h(px(28.0))
        .px(px(if matte { 6.0 } else { 10.0 }))
        .rounded(px(999.0))
        .border_1()
        .flex()
        .items_center()
        .font_family(fonts.display.clone())
        .text_size(px(11.0))
        .font_weight(FontWeight::BOLD)
        .whitespace_nowrap()
        .cursor_pointer()
        .child(crate::components::control_wash(999.0, false, theme))
        .on_click(move |_, window, cx| {
            on_comment(DrawerEvent::ToggleCommentOnFrame, window, cx);
        })
        .child(frame_label);
    let at_pill = ease_tones("chat-comment-frame-tone", at_pill, at_active, at_tones);

    let picker_open = state.tools_open;
    let plus_tones = |on: bool| {
        let tones = match (on, dark) {
            (true, true) => (hexa(0xffffff1e), hexa(0xffffff66), hex(0xf4f7fc)),
            (true, false) => (hexa(0x12161f14), hexa(0x12161f55), theme.fg0),
            (false, true) => (hexa(0xffffff0c), hexa(0xffffff22), hex(0xaeb8c8)),
            (false, false) => (hexa(0x12161f0a), hexa(0x12161f1c), theme.fg_mid),
        };
        if matte {
            let fill = if on { theme.fg0.opacity(0.10) } else { clear };
            (fill, clear, if on { theme.fg0 } else { theme.fg1 })
        } else {
            tones
        }
    };
    let plus_btn = div()
        .id("chat-add-tool")
        .role(gpui::Role::Button)
        .aria_label("Add a tool")
        .aria_expanded(picker_open)
        .w(px(28.0))
        .h(px(28.0))
        .rounded(px(999.0))
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(15.0))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .child(crate::components::control_wash(999.0, false, theme))
        .on_click(move |_, window, cx| {
            on_toggle_picker(DrawerEvent::ToggleTools, window, cx);
        })
        .child("+");
    let plus_btn = ease_tones("chat-add-tool-tone", plus_btn, picker_open, plus_tones);

    let any_working = state.voice.working || state.crew.iter().any(|c| c.working);
    let show_stop = any_working && input.composer_text.trim().is_empty();
    let on_stop_composer = on_event.clone();
    // Matte look: a compact row. Tall capsules made the composer the heaviest thing on screen.
    let row_h = if matte { 32.0 } else { 46.0 };
    let primary_btn = if show_stop {
        let stop_mat = OpticalMaterial::AuroFlow(CrystalTone::Crimson);
        let btn = div()
            .id("chat-stop-composer")
            .role(gpui::Role::Button)
            .aria_label("Stop agent")
            .h(px(row_h))
            .px(px(if matte { 14.0 } else { 18.0 }))
            .rounded(px(999.0))
            .flex_shrink_0()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(7.0))
            .font_family(fonts.display.clone())
            .text_size(px(if matte { 12.5 } else { 13.5 }))
            .font_weight(FontWeight::BOLD)
            .text_color(theme.on_rec)
            .whitespace_nowrap()
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                on_stop_composer(DrawerEvent::StopAgent, window, cx);
            });
        if matte {
            btn.bg(theme.rec)
                .child(crate::components::control_wash(999.0, true, theme))
                .child("Stop")
        } else {
            btn.shadow(optical_drop_shadows(stop_mat, false, theme))
                .child(optical_surface_backdrop(stop_mat, 999.0, theme))
                .child(crate::components::control_wash(999.0, true, theme))
                .child("Stop")
        }
    } else {
        let send_mat = if matte {
            OpticalMaterial::SoftCapLens { sapphire: false }
        } else {
            OpticalMaterial::AuroFlow(CrystalTone::Sapphire)
        };
        let send_ink = if matte { theme.bg0 } else { theme.sapphire_ink };
        div()
            .id("chat-send")
            .h(px(row_h))
            .px(px(if matte { 13.0 } else { 18.0 }))
            .rounded(px(999.0))
            .flex_shrink_0()
            .relative()
            .shadow(optical_drop_shadows(send_mat, false, theme))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(7.0))
            .font_family(fonts.display.clone())
            .text_size(px(if matte { 12.5 } else { 13.5 }))
            .font_weight(FontWeight::BOLD)
            .text_color(send_ink)
            .whitespace_nowrap()
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                on_send(DrawerEvent::SendChat, window, cx);
            })
            .child(optical_surface_backdrop(send_mat, 999.0, theme))
            .child(crate::components::control_wash(999.0, true, theme))
            .when(!matte, |d| d.child(start_shutter_mark(send_ink)))
            .child("Send")
    };

    // The brushed well reads as gray stripes on a light panel: use a clean white field there.
    let field = if theme.mode == ThemeMode::Dark || matte {
        machined_well(theme, 32.0)
    } else {
        div()
            .rounded(px(32.0))
            .relative()
            .bg(hex(0xffffff))
            .border_1()
            .border_color(hexa(0x12161f24))
    };
    let tools = div()
        .h(px(row_h))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(plus_btn)
        .child(at_pill);
    let text_input = div()
        .id("chat-composer-input")
        .min_w(px(0.0))
        .max_h(px(120.0))
        .py(px(2.0))
        .flex()
        .flex_col()
        .justify_center()
        .cursor_text()
        .on_click(move |_, window, cx| on_focus(DrawerEvent::FocusComposer, window, cx))
        .child(render_editable_multiline(
            input.composer_text,
            "Ask kino...",
            input.composer_focused,
            theme.fg2,
            theme.fg0,
            theme,
        ));

    // A short note sits on one row between the tools and Send. A note too long for that
    // narrow gap gets the full width, with the tools and Send on a row under it.
    let one_row_text_w = (width - COMPOSER_ROW_CHROME_W).max(40.0);
    let note = input.composer_text;
    // Once stacked it stays stacked until the note is clearly short again (80% of the row), so
    // typing or deleting around the limit does not flip the box back and forth.
    let note_w = note.chars().count() as f32 * COMPOSER_CHAR_W;
    let stacked = note.contains('\n')
        || note_w > one_row_text_w
        || (COMPOSER_STACKED.with(|held| held.get()) && note_w > one_row_text_w * 0.8);
    COMPOSER_STACKED.with(|held| held.set(stacked));
    let chips = (!state.chat_tools.is_empty())
        .then(|| render_tool_chips(&state.chat_tools, theme, fonts, on_event));
    if !stacked && chips.is_none() {
        return composer.child(
            field
                .w_full()
                .min_h(px(row_h + 18.0))
                .pl(px(if matte { 8.0 } else { 12.0 }))
                .pr(px(9.0))
                .py(px(9.0))
                .flex()
                .flex_row()
                .items_end()
                .gap(px(if matte { 6.0 } else { 10.0 }))
                .child(tools)
                .child(text_input.flex_1().min_h(px(row_h)))
                .child(primary_btn),
        );
    }
    // More than one row: the added tools, the note if it is long, then the controls.
    let field = field
        .w_full()
        .rounded(px(26.0))
        .pl(px(if stacked { 12.0 } else { 8.0 }))
        .pr(px(9.0))
        .pt(px(12.0))
        .pb(px(9.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .children(chips.map(|chips| {
            div()
                .w_full()
                .pl(px(if stacked { 0.0 } else { 4.0 }))
                .child(chips)
        }));
    let row = div().w_full().flex().flex_row();
    composer.child(if stacked {
        field.child(text_input.w_full().px(px(6.0))).child(
            row.items_center()
                .justify_between()
                .child(tools)
                .child(primary_btn),
        )
    } else {
        field.child(
            row.items_end()
                .gap(px(if matte { 6.0 } else { 10.0 }))
                .child(tools)
                .child(text_input.flex_1().min_h(px(row_h)))
                .child(primary_btn),
        )
    })
}

/// Fill, rim and ink of a small toggle.
type Tones = (Hsla, Hsla, Hsla);

/// Eases a toggle's fill, rim and ink between its off and on tones.
fn ease_tones(
    id: &'static str,
    control: gpui::Stateful<Div>,
    on: bool,
    tones: impl Fn(bool) -> Tones,
) -> crate::motion::Tween {
    use crate::motion::mix;
    let (off, lit) = (tones(false), tones(true));
    crate::motion::tween_on(id, on, move |t| {
        control
            .bg(mix(off.0, lit.0, t))
            .border_color(mix(off.1, lit.1, t))
            .text_color(mix(off.2, lit.2, t))
    })
}

thread_local! {
    /// Whether the composer was stacked on the last frame (see the hysteresis where it is read).
    static COMPOSER_STACKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Width the one-row composer spends on everything but the note: side padding, the tools,
/// Send and the gaps between them.
const COMPOSER_ROW_CHROME_W: f32 = 250.0;
/// Space at each side of the chat box.
const COMPOSER_INSET: f32 = 16.0;
/// Rough width of one typed character in the composer, to tell when a note needs more room.
const COMPOSER_CHAR_W: f32 = 7.4;

// ============================================================================
// View 2: Activity (automatic multi-agent Crew strip + turns + inline diff)
// ============================================================================

fn render_activity_view<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    filter_focused: bool,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let matte = crate::theme::matte_look();

    let mut container = div().flex_1().min_h(px(0.0)).w_full().flex().flex_col();

    // The crew strip and the references open and close by height, so the turns below them slide.
    let crew_strip = render_crew_strip(&state.crew, theme, fonts, on_event.clone());
    container = container.child(crate::motion::presence_h(
        "activity-crew",
        !state.crew.is_empty(),
        move |t| crew_strip.opacity(t),
    ));
    let studying = (!state.studying.is_empty())
        .then(|| render_studying(&state.studying, theme, fonts, on_event.clone()));
    container = container.child(crate::motion::presence_h(
        "activity-studying",
        studying.is_some(),
        move |t| div().w_full().opacity(t).children(studying),
    ));

    // The filter line (`/`) shows while it has the caret or words, and eases in and out.
    let filter_shown = filter_focused || !state.activity_filter.is_empty();
    let filter_text = state.activity_filter.clone();
    let filter_theme = *theme;
    let filter_cb = on_event.clone();
    container = container.child(crate::motion::presence(
        "activity-filter",
        filter_shown,
        move |t| {
            div()
                .id("activity-filter")
                .mx(px(if matte { PANEL_INSET } else { 12.0 }))
                .mb(px(8.0 * t))
                .h(px(30.0 * t))
                .opacity(t)
                .overflow_hidden()
                .px(px(10.0))
                .flex()
                .items_center()
                .rounded(px(8.0))
                .bg(filter_theme.bg2)
                .cursor_text()
                .text_size(px(13.0))
                .child(crate::input::render_editable_line(
                    &filter_text,
                    "Filter",
                    filter_focused,
                    filter_theme.fg2,
                    &filter_theme,
                ))
                .on_click(move |_, window, cx| {
                    filter_cb(DrawerEvent::FocusActivityFilter, window, cx)
                })
        },
    ));
    let turns: Vec<&ActivityTurn> = state
        .activity_turns
        .iter()
        .filter(|turn| turn_matches_filter(turn, &state.activity_filter))
        .collect();

    let mut list = div()
        .id("drawer-activity-scroll")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scroll()
        .px(px(if matte { PANEL_INSET } else { 12.0 }))
        .pt(px(if matte { 4.0 } else { 0.0 }))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(if matte { 0.0 } else { 10.0 }));

    if state.activity_turns.is_empty() {
        list = list.child(
            div()
                .py(px(12.0))
                .when(!matte, |d| d.px(px(8.0)))
                .text_size(px(13.5))
                .text_color(theme.fg1)
                .child("Edits appear here as the agent works."),
        );
    } else if turns.is_empty() {
        list = list.child(
            div()
                .py(px(12.0))
                .when(!matte, |d| d.px(px(8.0)))
                .text_size(px(13.5))
                .text_color(theme.fg1)
                .child("No matches"),
        );
    } else {
        // A new turn fades and rises in once.
        for turn in turns {
            list = list.child(
                crate::motion::entrance(
                    SharedString::from(format!("activity-turn-{}", turn.id)),
                    render_activity_turn(
                        turn,
                        state.reviewed_turn.as_deref() == Some(turn.id.as_str()),
                        state.activity_raw_calls,
                        state.show_crew_bar(),
                        theme,
                        fonts,
                        on_event.clone(),
                    ),
                )
                .duration(crate::motion::MotionSpec::ITEM_ENTER)
                .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
            );
        }
    }

    container.child(list)
}

fn render_crew_strip<F>(
    crew: &[CrewMember],
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let total = crew.len();
    let matte = crate::theme::matte_look();
    let mut strip = div()
        .w_full()
        .flex_shrink_0()
        .px(px(if matte { PANEL_INSET } else { 14.0 }))
        .pt(px(4.0))
        .pb(px(4.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    for member in crew {
        // One agent goes by its app's name; with more, by number, the app beside it.
        let label = if total <= 1 && !member.app.is_empty() {
            member.app.clone()
        } else {
            format_agent_label(member.index, total)
        };
        let app_word = (total > 1 && !member.app.is_empty()).then(|| member.app.clone());
        // What it does now: its own reason for the running call, else the tool.
        let doing = if member.working && !member.task_summary.is_empty() {
            member.task_summary.clone()
        } else {
            member.status.clone()
        };
        let recent = render_recent_calls(member, theme);
        if total <= 1 {
            strip = strip.child(render_crew_row(
                member, label, app_word, doing, recent, None, theme, fonts,
            ));
            continue;
        }
        let hold_id = SharedString::from(format!("crew-hold-{}", member.id));
        let member_id_hold = member.id.clone();
        let on_hold = on_event.clone();
        let hold_btn = if member.held {
            crystal_button(
                hold_id,
                "Paused",
                CrystalTone::Amber,
                Geometry::BTN_COMPACT_H,
                theme,
            )
            .px(px(10.0))
        } else {
            compact_button(hold_id, "Pause", false, theme)
        }
        // Pause and Paused share one width, so the buttons beside them never shift.
        .w(px(74.0))
        .ml(px(Geometry::GAP))
        .justify_center()
        .on_click(move |_, window, cx| {
            on_hold(DrawerEvent::CrewHold(member_id_hold.clone()), window, cx);
        });

        let member_id_watch = member.id.clone();
        let on_watch = on_event.clone();
        let mut actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(Geometry::GAP))
            .flex_shrink_0()
            .child(
                compact_button(
                    SharedString::from(format!("crew-watch-{}", member.id)),
                    "Watch",
                    member.watched,
                    theme,
                )
                .on_click(move |_, window, cx| {
                    on_watch(DrawerEvent::CrewWatch(member_id_watch.clone()), window, cx);
                }),
            )
            .child(hold_btn);

        // Stop eases its room in and out with the work; the gap before it travels with it.
        let member_id_stop = member.id.clone();
        let on_stop = on_event.clone();
        let stop = compact_button(
            SharedString::from(format!("crew-stop-{}", member.id)),
            "Stop",
            false,
            theme,
        )
        .on_click(move |_, window, cx| {
            on_stop(DrawerEvent::CrewStop(member_id_stop.clone()), window, cx);
        });
        actions = actions.gap(px(0.0)).child(crate::motion::presence_w(
            SharedString::from(format!("crew-stop-room-{}", member.id)),
            member.working,
            move |t| stop.ml(px(Geometry::GAP)).opacity(t),
        ));

        strip = strip.child(render_crew_row(
            member,
            label,
            app_word,
            doing,
            recent,
            Some(actions.when(matte, |d| d.ml(px(-12.0)))),
            theme,
            fonts,
        ));
    }

    strip
}

/// One agent's row: who (and which app) and what it does now, then its recent calls and, with
/// more than one agent, the watch, pause and stop actions.
#[allow(clippy::too_many_arguments)]
fn render_crew_row(
    member: &CrewMember,
    label: String,
    app_word: Option<String>,
    doing: String,
    recent: Option<Div>,
    actions: Option<Div>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> impl IntoElement {
    let matte = crate::theme::matte_look();
    let (row_bg, row_rim) = if theme.mode.is_dark() {
        (hexa(0xffffff06), hexa(0xffffff14))
    } else {
        (hexa(0x12161f08), hexa(0x12161f1a))
    };
    let spoken = match &app_word {
        Some(app) => format!("{label}, {app}: {doing}"),
        None => format!("{label}: {doing}"),
    };
    // Two lines, so the task is readable in a narrow panel: who and what, then the calls.
    // Matte: a plain row on the panel's edge, closed by a hairline. No box.
    let row = div()
        .id(SharedString::from(format!("crew-row-{}", member.id)))
        .role(gpui::Role::Group)
        .aria_label(spoken)
        .w_full()
        .when(!matte, |d| {
            d.rounded(px(16.0))
                .bg(row_bg)
                .border_1()
                .border_color(row_rim)
                .px(px(12.0))
                .py(px(10.0))
        })
        .when(matte, |d| {
            d.pt(px(6.0))
                .pb(px(4.0))
                .border_b_1()
                .border_color(theme.line_soft.opacity(0.6))
        })
        .flex()
        .flex_col()
        .gap(px(if matte { 4.0 } else { 10.0 }))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(badge_chip(
                    label,
                    ChipTone::Agent(member.index),
                    theme,
                    fonts,
                ))
                .when_some(app_word, |d, app| {
                    d.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.0))
                            .text_color(theme.fg2)
                            .child(app),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(13.0))
                        .text_color(theme.fg0)
                        .child(doing),
                ),
        )
        .when_some(recent, |d, recent| d.child(recent))
        .when_some(actions, |d, actions| d.child(actions));
    // A new agent's row fades and rises in once (simply shown under Reduce Motion).
    crate::motion::entrance(SharedString::from(format!("crew-in-{}", member.id)), row)
        .duration(crate::motion::MotionSpec::ITEM_ENTER)
        .rise(crate::motion::MotionSpec::ITEM_RISE_PX)
}

/// Decoded reference strips kept for the activity view (at most `STRIPS_KEPT`, by file path;
/// a file that does not decode is remembered too, so it is read once).
const STRIPS_KEPT: usize = 12;

thread_local! {
    static STRIPS: std::cell::RefCell<
        std::collections::HashMap<String, Option<std::sync::Arc<gpui::RenderImage>>>,
    > = std::cell::RefCell::default();
}

pub(crate) fn strip_picture(path: &str) -> Option<std::sync::Arc<gpui::RenderImage>> {
    if let Some(found) = STRIPS.with(|strips| strips.borrow().get(path).cloned()) {
        return found;
    }
    let picture = crate::new_video::decode_poster_image(std::path::Path::new(path));
    STRIPS.with(|strips| {
        let mut strips = strips.borrow_mut();
        if strips.len() >= STRIPS_KEPT {
            strips.clear();
        }
        strips.insert(path.to_string(), picture.clone());
    });
    picture
}

/// What the agent studies: the project's saved references (a strip of frames, the name and
/// what the video takes from it), then what this turn's searches found.
fn render_studying<F>(
    studying: &StudyingView,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> impl IntoElement + use<F>
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let matte = crate::theme::matte_look();
    let mut section = div()
        .id("studying")
        .role(gpui::Role::Group)
        .aria_label("Studying")
        .w_full()
        .flex_shrink_0()
        .px(px(if matte { PANEL_INSET } else { 14.0 }))
        .pt(px(6.0))
        .pb(px(8.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg2)
                .child("Studying"),
        );
    for saved in &studying.saved {
        let picture = saved.strip_path.as_deref().and_then(strip_picture);
        let spoken = if saved.take.is_empty() {
            saved.title.clone()
        } else {
            format!("{}: {}", saved.title, saved.take)
        };
        let card = div()
            .id(SharedString::from(format!("studying-{}", saved.id)))
            .role(gpui::Role::Group)
            .aria_label(spoken)
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .when_some(picture, |d, picture| {
                d.child(
                    div()
                        .w_full()
                        .h(px(34.0))
                        .rounded(px(6.0))
                        .overflow_hidden()
                        .bg(theme.bg2)
                        .child(
                            gpui::img(picture)
                                .size_full()
                                .object_fit(gpui::ObjectFit::Cover),
                        ),
                )
            })
            .child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(px(13.0))
                    .text_color(theme.fg0)
                    .child(saved.title.clone()),
            )
            .when(!saved.take.is_empty(), |d| {
                d.child(
                    div()
                        .w_full()
                        .line_clamp(2)
                        .text_size(px(12.0))
                        .text_color(theme.fg1)
                        .child(saved.take.clone()),
                )
            });
        section = section.child(
            crate::motion::entrance(
                SharedString::from(format!("studying-in-{}", saved.id)),
                card,
            )
            .duration(crate::motion::MotionSpec::ITEM_ENTER)
            .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
        );
    }
    if !studying.found.is_empty() {
        let mut chips = div().w_full().flex().flex_row().flex_wrap().gap(px(4.0));
        for found in &studying.found {
            let spoken = match (found.maker.is_empty(), found.length_label.is_empty()) {
                (true, true) => found.title.clone(),
                (false, true) => format!("{} by {}", found.title, found.maker),
                (true, false) => format!("{}, {}", found.title, found.length_label),
                (false, false) => {
                    format!("{} by {}, {}", found.title, found.maker, found.length_label)
                }
            };
            // A sound marked no steps back.
            let title_ink = theme.fg1;
            let title = div()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(found.title.clone());
            let mut chip = div()
                .id(SharedString::from(format!("found-{}", found.id)))
                .role(if found.sound {
                    gpui::Role::Group
                } else {
                    gpui::Role::Status
                })
                .aria_label(spoken)
                .max_w(px(if found.sound { 260.0 } else { 220.0 }))
                .px(px(7.0))
                .when(found.sound, |d| d.pr(px(2.0)))
                .h(px(22.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .rounded(px(6.0))
                .bg(theme.bg2)
                .text_size(px(12.0))
                .child(crate::motion::tween_on(
                    SharedString::from(format!("found-ink-{}", found.id)),
                    found.taste == Some(false),
                    move |t| title.text_color(title_ink.opacity(1.0 - 0.5 * t)),
                ))
                .when(!found.length_label.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme.fg2)
                            .child(found.length_label.clone()),
                    )
                });
            if found.sound {
                chip = chip
                    .child(sound_mark_button(found, true, theme, on_event.clone()))
                    .child(sound_mark_button(found, false, theme, on_event.clone()));
            }
            chips = chips.child(
                crate::motion::entrance(SharedString::from(format!("found-in-{}", found.id)), chip)
                    .duration(crate::motion::MotionSpec::ITEM_ENTER)
                    .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
            );
        }
        section = section.child(chips);
    }
    // Closed by a hairline, like the crew rows above it.
    section
        .border_b_1()
        .border_color(theme.line_soft.opacity(0.6))
}

/// A found sound's Use or No: kept as the person's sound taste. The marked one takes a quiet
/// fill that eases in (still under reduced motion); pressing it again marks it again. Tab
/// reaches it and Return presses it; focused from the keyboard it shows the text fields' focus
/// color as a ring (`input_border_color`), drawn at once, so reduced motion changes nothing.
fn sound_mark_button<F>(
    found: &FoundRef,
    used: bool,
    theme: &KinoTheme,
    on_event: F,
) -> Stateful<Div>
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let (word, label) = if used {
        ("use", "Use".to_string())
    } else {
        ("no", format!("no to {}", found.title))
    };
    let on = found.taste == Some(used);
    let id = found.id.clone();
    let (fill, quiet, lit) = (theme.fg0, theme.fg2, theme.fg0);
    let ring = crate::input::input_border_color(true, theme);
    let face = div()
        .h(px(18.0))
        .px(px(6.0))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .child(if used { "Use" } else { "No" });
    div()
        .id(SharedString::from(format!("found-{word}-{}", found.id)))
        .role(gpui::Role::Button)
        .aria_label(label)
        .aria_toggled(if on {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .tab_index(0)
        .flex_shrink_0()
        .cursor_pointer()
        // The ring sits just outside the face; the negative margin keeps the layout unchanged.
        .m(px(-1.0))
        .border_1()
        .border_color(gpui::transparent_black())
        .rounded(px(5.0))
        .focus_visible(move |s| s.border_color(ring))
        // A click marks the sound without taking the keyboard from the window.
        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
            window.prevent_default()
        })
        .on_click(move |_, window, cx| {
            on_event(
                DrawerEvent::MarkSound {
                    id: id.clone(),
                    used,
                },
                window,
                cx,
            );
        })
        .child(
            div()
                .rounded(px(4.0))
                .hover(|d| d.bg(theme.fg0.opacity(0.06)))
                .child(crate::motion::tween_on(
                    SharedString::from(format!("found-{word}-tone-{}", found.id)),
                    on,
                    move |t| {
                        face.bg(fill.opacity(0.12 * t))
                            .text_color(crate::motion::mix(quiet, lit, t))
                    },
                )),
        )
}

/// An agent's latest calls as small tool chips, newest first; a call that failed reads red.
fn render_recent_calls(member: &CrewMember, theme: &KinoTheme) -> Option<Div> {
    if member.recent.is_empty() {
        return None;
    }
    let mut row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(4.0));
    for (n, call) in member.recent.iter().enumerate() {
        let spoken = match (call.ok, call.why.is_empty()) {
            (true, true) => call.verb.clone(),
            (true, false) => format!("{}: {}", call.verb, call.why),
            (false, _) => format!("{} failed", call.verb),
        };
        row = row.child(
            div()
                .id(SharedString::from(format!("crew-call-{}-{n}", member.id)))
                .role(gpui::Role::Status)
                .aria_label(spoken)
                .px(px(7.0))
                .h(px(20.0))
                .flex()
                .items_center()
                .rounded(px(6.0))
                .bg(theme.bg2)
                .text_size(px(11.5))
                .text_color(if call.ok { theme.fg1 } else { theme.err })
                // The newest call stands out a little; older ones step back.
                .opacity(if n == 0 { 1.0 } else { 0.72 })
                .child(call.verb.clone()),
        );
    }
    Some(row)
}

fn render_activity_turn<F>(
    turn: &ActivityTurn,
    reviewed: bool,
    raw_calls: bool,
    multi_agent: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let matte = crate::theme::matte_look();
    // What happened and when read as one line from the left; the one action sits at the right.
    let changed = !turn.calls.is_empty();
    let on_review = on_event.clone();
    let review_id = turn.id.clone();
    // Clicking what happened opens the turn for review; the action at the right stays apart.
    let review_area = div()
        .id(SharedString::from(format!("turn-review-{}", turn.id)))
        .role(gpui::Role::Button)
        .aria_label(format!("Review {}", turn.summary))
        .aria_expanded(reviewed)
        .cursor_pointer()
        .on_click(move |_, window, cx| {
            on_review(DrawerEvent::ReviewTurn(review_id.clone()), window, cx)
        })
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(13.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if changed || reviewed {
                    theme.fg0
                } else {
                    theme.fg1
                })
                .child(turn.summary.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(px(Geometry::TEXT_MONO_META))
                .text_color(theme.fg2)
                .child(turn.timestamp_label.clone()),
        );
    let mut turn_header = div()
        .w_full()
        .min_h(px(if matte {
            36.0
        } else {
            Geometry::ACTIVITY_ROW_MIN_H
        }))
        .px(px(if matte { 0.0 } else { 12.0 }))
        .py(px(if matte { 4.0 } else { 8.0 }))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(review_area);

    if turn.can_undo {
        let on_undo = on_event.clone();
        turn_header = turn_header.child(
            compact_button(
                SharedString::from(format!("turn-undo-{}", turn.id)),
                "Undo",
                false,
                theme,
            )
            .when(matte, |b| b.mr(px(-12.0)))
            .on_click(move |_, window, cx| on_undo(DrawerEvent::UndoTurn, window, cx)),
        );
    } else if reviewed && turn.can_revert {
        // An older turn, opened for review, can be taken back on its own.
        let on_revert = on_event.clone();
        let revert_id = turn.id.clone();
        turn_header = turn_header.child(
            crate::motion::entrance(
                SharedString::from(format!("turn-revert-in-{}", turn.id)),
                compact_button(
                    SharedString::from(format!("turn-revert-{}", turn.id)),
                    "Revert",
                    false,
                    theme,
                )
                .aria_label(format!("Revert {}", turn.summary))
                .when(matte, |b| b.mr(px(-12.0)))
                .on_click(move |_, window, cx| {
                    on_revert(DrawerEvent::RevertTurn(revert_id.clone()), window, cx)
                }),
            )
            .duration(crate::motion::MotionSpec::ITEM_ENTER),
        );
    }

    let turn_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };

    let section = div()
        .w_full()
        .rounded(px(16.0))
        .relative()
        // The flat look has no inner padding of its own, so the rim gets room: every turn keeps
        // 10 px each side and reaches 10 px out, so opening one moves nothing.
        .when(matte, |d| d.mx(px(-10.0)).px(px(10.0)))
        .shadow(optical_drop_shadows(turn_mat, false, theme))
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(optical_surface_backdrop(turn_mat, 16.0, theme))
        .child(turn_header);

    let mut opened = div().w_full().flex().flex_col();
    if turn.expanded {
        // Opening a turn fades its saves in.
        for call in &turn.calls {
            opened = opened.child(
                crate::motion::entrance(
                    SharedString::from(format!("turn-call-{}", call.id)),
                    render_tool_call(
                        call,
                        raw_calls,
                        multi_agent,
                        !turn.can_undo,
                        theme,
                        fonts,
                        on_event.clone(),
                    ),
                )
                .duration(crate::motion::MotionSpec::ITEM_ENTER)
                .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
            );
        }
        // The frames the agent rendered to look at, newest look per scene.
        if !turn.looked.is_empty() {
            opened = opened.child(render_inspected_frames(
                &turn.looked,
                theme,
                fonts,
                on_event.clone(),
            ));
        }
        // "Details" adds each save's tool and timing. It sits with the saves it explains.
        if !turn.calls.is_empty() {
            let on_raw = on_event.clone();
            opened = opened.child(
                div().w_full().flex().justify_start().child(
                    compact_button(
                        "activity-raw-toggle",
                        if raw_calls { "Hide details" } else { "Details" },
                        false,
                        theme,
                    )
                    .when(matte, |b| b.ml(px(-12.0)))
                    .on_click(move |_, window, cx| on_raw(DrawerEvent::ToggleRawCalls, window, cx)),
                ),
            );
        }
    }

    // The saves open and close by height, so the turns below slide instead of jumping.
    let section = section.child(crate::motion::presence_h(
        SharedString::from(format!("turn-open-{}", turn.id)),
        turn.expanded,
        move |t| opened.opacity(t),
    ));
    // The rim over the turn fades in while it is open for review; it takes no room.
    section.child(crate::components::steady_rim(
        SharedString::from(format!("turn-rim-{}", turn.id)),
        reviewed,
        16.0,
        theme.accent,
    ))
}

#[allow(clippy::too_many_arguments)]
fn render_tool_call<F>(
    call: &ToolCallItem,
    raw_calls: bool,
    multi_agent: bool,
    show_call_undo: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let dot_color = if multi_agent {
        theme.agent_color(call.agent_index)
    } else {
        theme.fg2
    };

    let mut content = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .text_color(theme.fg0)
                .child(call.summary.clone()),
        );

    if raw_calls {
        // Turning on details fades each call's tool and timing in.
        content = content.child(
            crate::motion::entrance(
                SharedString::from(format!("call-detail-{}", call.id)),
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(Geometry::GAP))
                    .child(badge_chip(
                        call.tool_name.clone(),
                        ChipTone::Neutral,
                        theme,
                        fonts,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .font_family(fonts.display.clone())
                            .text_size(px(Geometry::TEXT_MONO_CHIP))
                            .text_color(theme.fg1)
                            .child(call.detail.clone()),
                    ),
            )
            .duration(crate::motion::MotionSpec::ITEM_ENTER)
            .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
        );
    }

    // How long a call took is shown with "Details" only. A trailing text button lines its
    // word up with the panel's right edge.
    let ends_in_button = call.can_see || (show_call_undo && call.can_undo);
    let mut trailing = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(Geometry::GAP))
        .flex_shrink_0()
        .when(crate::theme::matte_look() && ends_in_button, |d| {
            d.mr(px(-12.0))
        })
        .child({
            // The timing eases its room in and out with "Details".
            let (display, ink, label) = (
                fonts.display.clone(),
                theme.fg2,
                call.duration_label.clone(),
            );
            crate::motion::presence_w(
                SharedString::from(format!("call-duration-{}", call.id)),
                raw_calls,
                move |t| {
                    div()
                        .font_family(display)
                        .text_size(px(Geometry::TEXT_MONO_CHIP))
                        .text_color(ink)
                        .opacity(t)
                        .child(label)
                },
            )
        });

    if call.can_see {
        let on_see = on_event.clone();
        let call_id = call.id.clone();
        trailing = trailing.child(
            compact_button(
                SharedString::from(format!("call-see-{}", call.id)),
                "See",
                false,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_see(DrawerEvent::SeeCall(call_id.clone()), window, cx);
            }),
        );
    }

    if show_call_undo && call.can_undo {
        let on_undo = on_event.clone();
        trailing = trailing.child(
            compact_button(
                SharedString::from(format!("call-undo-{}", call.id)),
                "Undo",
                false,
                theme,
            )
            .on_click(move |_, window, cx| on_undo(DrawerEvent::UndoTurn, window, cx)),
        );
    }

    let top_row = div()
        .w_full()
        .min_h(px(Geometry::ACTIVITY_ROW_MIN_H))
        .px(px(if crate::theme::matte_look() {
            0.0
        } else {
            12.0
        }))
        .py(px(6.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .w(px(8.0))
                .h(px(3.0))
                .rounded(px(999.0))
                .flex_shrink_0()
                .bg(dot_color),
        )
        .child(content)
        .child(trailing);

    let mut wrapper = div()
        .w_full()
        .border_t_1()
        .border_color(theme.line_soft.opacity(0.65))
        .flex()
        .flex_col()
        .child(top_row);

    if !call.inspected_frames.is_empty() {
        wrapper = wrapper.child(render_inspected_frames(
            &call.inspected_frames,
            theme,
            fonts,
            on_event,
        ));
    }

    wrapper
}

fn render_inspected_frames<F>(
    frames: &[InspectedFrame],
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut strip = div()
        .w_full()
        .px(px(12.0))
        .pb(px(10.0))
        .flex()
        .flex_row()
        .gap(px(8.0));
    let tile_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };

    for (idx, frame) in frames.iter().enumerate() {
        let secs = frame.time_secs;
        let on_seek = on_event.clone();
        let scene_id = frame.scene_id.clone();
        let event = move || {
            if scene_id.is_empty() {
                DrawerEvent::SeekToTime(secs)
            } else {
                DrawerEvent::SeeLooked {
                    scene_id: scene_id.clone(),
                    time_secs: secs,
                }
            }
        };
        strip = strip.child(
            div()
                .id(SharedString::from(format!(
                    "inspected-frame-{}-{idx}",
                    frame.scene_id
                )))
                .role(gpui::Role::Button)
                .aria_label(format!(
                    "Show {} at {}",
                    frame.label,
                    format_short_time(frame.time_secs)
                ))
                .flex_1()
                .min_w(px(0.0))
                .p(px(9.0))
                .rounded(px(12.0))
                .relative()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .cursor_pointer()
                .on_click(move |_, window, cx| on_seek(event(), window, cx))
                .child(optical_surface_backdrop(tile_mat, 12.0, theme))
                .child(crate::components::control_wash(12.0, false, theme))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(Geometry::GAP))
                        .child(
                            div()
                                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .child(frame.label.clone()),
                        )
                        .child(badge_chip(
                            format_short_time(frame.time_secs),
                            ChipTone::Neutral,
                            theme,
                            fonts,
                        )),
                )
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .text_color(theme.fg1)
                        .child(frame.note.clone()),
                ),
        );
    }

    strip
}

// ============================================================================
// View 3: Project (Brief, Plan, Checks, Stops, Media, Renders - omits empty!)
// ============================================================================

fn render_project_view<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let facts_line = format!(
        "{}, {} fps, {}",
        state.project.aspect_label,
        state.project.fps,
        format_short_time(state.project.duration_secs)
    );

    let matte = crate::theme::matte_look();
    let on_add_files = on_event.clone();

    // The video's full name (the top bar may cut it), its facts, and the one action.
    let facts_header = div()
        .w_full()
        .flex()
        .flex_row()
        .items_start()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_ROW_TITLE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child(state.project.title.clone()),
                )
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_MONO_META))
                        .text_color(theme.fg1)
                        .child(facts_line),
                ),
        )
        .child(
            compact_button("project-add-files", "Add files", false, theme)
                .flex_shrink_0()
                .when(matte, |b| b.mt(px(-5.0)).mr(px(-12.0)))
                .on_click(move |_, window, cx| {
                    on_add_files(DrawerEvent::AddFiles, window, cx);
                }),
        );

    let mut scroll = div()
        .id("drawer-project-scroll")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scroll()
        .px(px(PANEL_INSET))
        .pt(px(8.0))
        .pb(px(16.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(facts_header);

    // CRITICAL: strictly omit every section that has no items!
    if !state.brief_summary.trim().is_empty() {
        scroll = scroll.child(hairline_divider(false, true, theme)).child(
            project_section("Brief", None, theme).child(
                div()
                    .text_size(px(Geometry::TEXT_BODY))
                    .text_color(theme.fg_mid)
                    .child(state.brief_summary.clone()),
            ),
        );
    }

    if !state.plan_steps.is_empty() {
        let mut plan_list = div().w_full().flex().flex_col().gap(px(6.0));
        for (idx, step) in state.plan_steps.iter().enumerate() {
            plan_list = plan_list.child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(8.0))
                    .child(
                        div()
                            .font_family(fonts.display.clone())
                            .text_size(px(Geometry::TEXT_MONO_META))
                            .text_color(theme.fg1)
                            .child(format!("{}.", idx + 1)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(Geometry::TEXT_BODY))
                            .text_color(theme.fg0)
                            .child(step.clone()),
                    ),
            );
        }
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Plan", None, theme).child(plan_list));
    }

    if !state.checks.is_empty() {
        let open_checks: Vec<&QualityCheck> = state
            .checks
            .iter()
            .filter(|c| c.severity != CheckSeverity::Ok)
            .collect();
        let passed_count = state.checks.len().saturating_sub(open_checks.len());
        let chip = if !open_checks.is_empty() {
            Some(badge_chip(
                format!("{} open", open_checks.len()),
                ChipTone::Yellow,
                theme,
                fonts,
            ))
        } else {
            Some(badge_chip(
                format!("{} passed", passed_count),
                ChipTone::Ok,
                theme,
                fonts,
            ))
        };
        let mut col = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(if matte { 0.0 } else { 8.0 }));
        for (n, chk) in open_checks.into_iter().enumerate() {
            // Matte rows have no card: a hairline between findings keeps each one its own.
            if matte && n > 0 {
                col = col.child(hairline_divider(false, true, theme));
            }
            col = col.child(render_check_row(chk, theme, fonts, on_event.clone()));
        }
        // Fold finished passed checks into one quiet line per `ui-minimal-copy`
        if passed_count > 0 {
            col = col.child(
                div()
                    .when(!matte, |d| d.px(px(4.0)))
                    .font_family(fonts.display.clone())
                    .text_size(px(Geometry::TEXT_MONO_CHIP))
                    .text_color(theme.fg2)
                    .child(format!(
                        "{passed_count} {} passed",
                        if passed_count == 1 { "check" } else { "checks" }
                    )),
            );
        }
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Checks", chip, theme).child(col));
    }

    if !state.stops.is_empty() {
        let col = state.stops.iter().fold(
            div().w_full().flex().flex_col().gap(px(6.0)),
            |acc, stop| acc.child(render_stop_row(stop, theme, fonts, on_event.clone())),
        );
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Stops", None, theme).child(col));
    }

    if !state.viewer_comments.is_empty() {
        let count_chip = Some(badge_chip(
            state.viewer_comments.len().to_string(),
            ChipTone::Neutral,
            theme,
            fonts,
        ));
        let col = state
            .viewer_comments
            .iter()
            .fold(div().w_full().flex().flex_col().gap(px(6.0)), |acc, c| {
                acc.child(render_viewer_comment_row(c, theme, fonts, on_event.clone()))
            });
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Viewer comments", count_chip, theme).child(col));
    }

    if !state.media.is_empty() {
        let col = state.media.iter().fold(
            div().w_full().flex().flex_col().gap(px(6.0)),
            |acc, item| acc.child(render_media_row(item, theme, fonts)),
        );
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Media", None, theme).child(col));
    }

    if !state.renders.is_empty() {
        let col = state
            .renders
            .iter()
            .fold(div().w_full().flex().flex_col().gap(px(8.0)), |acc, rec| {
                acc.child(render_record_row(rec, theme, fonts, on_event.clone()))
            });
        scroll = scroll
            .child(hairline_divider(false, true, theme))
            .child(project_section("Renders", None, theme).child(col));
    }

    div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .flex()
        .flex_col()
        .child(scroll)
}

fn project_section(title: &'static str, trailing: Option<Div>, theme: &KinoTheme) -> Div {
    let mut heading = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(Geometry::GAP))
        .child(
            div()
                .text_size(px(Geometry::TEXT_ROW_TITLE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child(title),
        );
    if let Some(chip) = trailing {
        heading = heading.child(chip);
    }
    div().w_full().flex().flex_col().gap(px(8.0)).child(heading)
}

fn render_check_row<F>(
    chk: &QualityCheck,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let (tone, label) = match chk.severity {
        CheckSeverity::Ok => (ChipTone::Ok, "Pass"),
        CheckSeverity::Warning => (ChipTone::Yellow, "Warning"),
        CheckSeverity::Error => (ChipTone::Error, "Issue"),
    };
    let matte = crate::theme::matte_look();
    // Most open checks are warnings: only an issue is worth a word on every row.
    let show_label = !matte || chk.severity == CheckSeverity::Error;
    let secs = chk.frame_time_secs;
    let chk_id = chk.id.clone();
    let on_seek = on_event.clone();
    let on_fix = on_event;
    let can_fix = chk.severity != CheckSeverity::Ok;
    let theme = *theme;
    let label_chip = show_label.then(|| badge_chip(label, tone, &theme, fonts));
    let time_chip = badge_chip(
        format_short_time(chk.frame_time_secs),
        ChipTone::Neutral,
        &theme,
        fonts,
    );
    let title = chk.title.clone();
    let detail = chk.detail.clone();
    let time_id = SharedString::from(format!("check-time-{}", chk.id));

    // One row: the rule and its time on one line, what it found below in the quieter ink. Ask to
    // fix keeps its place on the first line and eases in only while the pointer is over the row
    // (or it has the keyboard), so a list of findings is not a list of buttons.
    let row = crate::motion::hover_tween(
        SharedString::from(format!("check-row-{}", chk.id)),
        move |t| {
            let card_mat = OpticalMaterial::LiquidGlass {
                sheet: false,
                over_stage: false,
            };
            let mut trailing = div()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0));
            if can_fix {
                trailing = trailing.child(
                    check_fix_button(SharedString::from(format!("check-fix-{chk_id}")), t, &theme)
                        .on_click(move |_, window, cx| {
                            on_fix(DrawerEvent::AskToFixCheck(chk_id.clone()), window, cx);
                        }),
                );
            }
            trailing = trailing.child(
                div()
                    .id(time_id)
                    .cursor_pointer()
                    .child(crate::components::control_wash(8.0, false, &theme))
                    .on_click(move |_, window, cx| {
                        on_seek(DrawerEvent::SeekToTime(secs), window, cx);
                    })
                    .child(time_chip),
            );
            div()
                .w_full()
                .relative()
                .flex()
                .flex_col()
                .gap(px(if matte { 2.0 } else { 5.0 }))
                .when(matte, |d| {
                    // The row's own faint fill under the pointer says which finding the button is for.
                    d.py(px(10.0))
                        .px(px(8.0))
                        .rounded(px(7.0))
                        .bg(theme.fg0.opacity(0.045 * t))
                })
                .when(!matte, |d| {
                    d.p(px(12.0))
                        .rounded(px(14.0))
                        .shadow(optical_drop_shadows(card_mat, false, &theme))
                        .child(optical_surface_backdrop(card_mat, 14.0, &theme))
                })
                .child(
                    div()
                        .w_full()
                        .min_h(px(CHECK_FIX_H))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(Geometry::GAP))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(Geometry::GAP))
                                .children(label_chip)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg0)
                                        .child(title),
                                ),
                        )
                        .child(trailing),
                )
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                        .text_color(theme.fg2)
                        .child(detail),
                )
        },
    );
    // Matte: the row's padding sits outside the text column, so the words line up with the heading.
    div()
        .when(matte, |d| d.mx(px(-8.0)))
        .when(!matte, |d| d.w_full())
        .child(row)
}

/// Height of a finding's Ask to fix button; the first line of the row is never shorter, so the
/// button showing adds no height.
const CHECK_FIX_H: f32 = 24.0;

/// The look a finding's Ask to fix button takes while it has the keyboard: fully shown.
fn check_fix_focused(style: gpui::StyleRefinement) -> gpui::StyleRefinement {
    style.opacity(1.0)
}

/// A finding's Ask to fix: a small bordered button, shown by `shown` (the row's eased hover,
/// 0 at rest) and always while it has the keyboard. Hidden, it keeps its place in the row and
/// still takes Tab.
fn check_fix_button(id: SharedString, shown: f32, theme: &KinoTheme) -> Stateful<Div> {
    let ring = crate::input::input_border_color(true, theme);
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label("Ask to fix")
        .tab_index(0)
        .flex_shrink_0()
        .h(px(CHECK_FIX_H))
        .px(px(9.0))
        .relative()
        .flex()
        .items_center()
        .rounded(px(6.0))
        .border_1()
        .border_color(theme.line)
        .bg(theme.fg0.opacity(0.06))
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.fg0)
        .whitespace_nowrap()
        .cursor_pointer()
        .opacity(shown)
        .focus_visible(move |s| check_fix_focused(s.border_color(ring)))
        .child(crate::components::control_wash(6.0, false, theme))
        .child("Ask to fix")
}

fn render_stop_row<F>(
    stop: &StopCheckpoint,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let (tone, label) = if stop.reached {
        (ChipTone::Ok, "Done")
    } else if stop.enabled {
        // Orange is kept for things that need the person; a stop that is on is just a fact.
        (ChipTone::Neutral, "On")
    } else {
        (ChipTone::Neutral, "Off")
    };

    let mut trailing = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(badge_chip(label, tone, theme, fonts));

    if stop.reached {
        let stop_id = stop.id.clone();
        trailing = trailing.child(
            compact_button(
                SharedString::from(format!("stop-reopen-{stop_id}")),
                "Reopen",
                false,
                theme,
            )
            .when(crate::theme::matte_look(), |b| b.mr(px(-12.0)))
            .on_click(move |_, window, cx| {
                on_event(DrawerEvent::ReopenStop(stop_id.clone()), window, cx);
            }),
        );
    }

    div()
        .w_full()
        .min_h(px(Geometry::BTN_COMPACT_H))
        .px(px(if crate::theme::matte_look() { 0.0 } else { 4.0 }))
        .py(px(6.0))
        .when(!crate::theme::matte_look(), |d| {
            d.border_b_1().border_color(theme.line_soft.opacity(0.6))
        })
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(Geometry::GAP))
        .child(
            div()
                .text_size(px(13.5))
                .text_color(theme.fg0)
                .child(stop.label.clone()),
        )
        .child(trailing)
}

fn render_viewer_comment_row<F>(
    comment: &ViewerComment,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_seek = on_event.clone();
    let on_send = on_event;
    let cid = comment.id.clone();
    let secs = comment.time_secs;

    let mut header = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child(comment.author.clone()),
        );

    if secs >= 0.0 {
        header = header.child(
            div()
                .id(SharedString::from(format!("comment-time-{}", comment.id)))
                .cursor_pointer()
                .child(crate::components::control_wash(8.0, false, theme))
                .on_click(move |_, window, cx| {
                    on_seek(DrawerEvent::SeekToTime(secs), window, cx);
                })
                .child(badge_chip(
                    format_short_time(secs),
                    ChipTone::Yellow,
                    theme,
                    fonts,
                )),
        );
    }

    let card_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };

    let matte = crate::theme::matte_look();
    div()
        .w_full()
        .p(px(if matte { 0.0 } else { 12.0 }))
        .rounded(px(14.0))
        .relative()
        .shadow(optical_drop_shadows(card_mat, false, theme))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(optical_surface_backdrop(card_mat, 14.0, theme))
        .child(header)
        .child(
            div()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .text_color(theme.fg_mid)
                .child(comment.text.clone()),
        )
        .child(
            div().w_full().flex().justify_start().child(
                compact_button(
                    SharedString::from(format!("comment-send-{cid}")),
                    "Send to agent",
                    false,
                    theme,
                )
                .when(matte, |b| b.ml(px(-12.0)))
                .on_click(move |_, window, cx| {
                    on_send(DrawerEvent::SendCommentToAgent(cid.clone()), window, cx);
                }),
            ),
        )
}

fn render_media_row(item: &MediaItem, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let meta = [&item.kind_label, &item.duration_label, &item.size_label]
        .into_iter()
        .filter(|part| !part.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    div()
        .w_full()
        .px(px(if crate::theme::matte_look() { 0.0 } else { 4.0 }))
        .py(px(7.0))
        .when(!crate::theme::matte_look(), |d| {
            d.border_b_1().border_color(theme.line_soft.opacity(0.6))
        })
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .w_full()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(px(13.5))
                .text_color(theme.fg0)
                .child(item.name.clone()),
        )
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(theme.fg1)
                .child(meta),
        )
}

fn render_record_row<F>(
    rec: &RenderRecord,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let (tone, status) = if rec.succeeded {
        (ChipTone::Ok, "Saved")
    } else {
        (ChipTone::Error, "Failed")
    };
    let meta = format!("{}, {}", rec.size_label, rec.created_label);
    let card_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };

    let matte = crate::theme::matte_look();
    let mut row = div()
        .w_full()
        .p(px(if matte { 0.0 } else { 12.0 }))
        .rounded(px(14.0))
        .relative()
        .shadow(optical_drop_shadows(card_mat, false, theme))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(optical_surface_backdrop(card_mat, 14.0, theme))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(Geometry::GAP))
                        .child(
                            div()
                                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.fg0)
                                .child(rec.format_label.clone()),
                        )
                        .child(badge_chip(status, tone, theme, fonts)),
                )
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(Geometry::TEXT_MONO_CHIP))
                        .text_color(theme.fg1)
                        .child(meta),
                ),
        );

    if rec.succeeded {
        let out_path = rec.output_path.clone();
        row = row.child(
            compact_button(
                SharedString::from(format!("render-reveal-{}", rec.id)),
                "Show in Finder",
                false,
                theme,
            )
            .when(matte, |b| b.mr(px(-12.0)))
            .on_click(move |_, window, cx| {
                on_event(DrawerEvent::RevealRender(out_path.clone()), window, cx);
            }),
        );
    }

    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_to_fix_shows_only_under_the_pointer_or_with_the_keyboard() {
        let theme = KinoTheme::dark();
        let mut at_rest = check_fix_button("fix".into(), 0.0, &theme);
        assert_eq!(at_rest.style().opacity, Some(0.0));
        let mut hovered = check_fix_button("fix".into(), 1.0, &theme);
        assert_eq!(hovered.style().opacity, Some(1.0));
        assert_eq!(
            check_fix_focused(gpui::StyleRefinement::default()).opacity,
            Some(1.0)
        );
    }
}
