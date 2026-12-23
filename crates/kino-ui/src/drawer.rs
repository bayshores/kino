//! The Director notes panel beside the stage, plus its quiet `36px` idle edge rail.
//!
//! One unified tabless stream carries chat notes, live agent work, the expandable plan,
//! references being studied, multi-agent Crew controls (when 2+ agents run), and inline
//! edit history when needed.

use gpui::{
    AnyElement, App, BorderStyle, Bounds, Corners, Div, Edges, FontWeight, Hsla, PaintQuad,
    SharedString, Stateful, Window, canvas, div, prelude::*, px, size, transparent_black,
};

use crate::components::{
    ChipTone, CrystalTone, OpticalMaterial, badge_chip, compact_button, crystal_button,
    edits_history_mark, liquid_glass_sheet, lock_clamp_mark, machined_well, optical_drop_shadows,
    optical_surface_backdrop, primary_button, start_shutter_mark,
};
use crate::input::render_editable_multiline;
use crate::live_bridge::NoteActionKind;
use crate::state::{
    ActivityTurn, AppState, ChatMessage, CrewMember, DrawerTab, FoundRef, InspectedFrame,
    MaterialNeed, NeedsItem, NoteRow, NoteStatus, OverlayState, StoppedEdit, StudyingView,
    ToggleDrawer, ToolCallItem, UndoTurn, WorkStep, format_agent_label, format_short_time,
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
    /// Whether the feed is pinned to the bottom (stays true unless the person scrolls up > 120px).
    static CHAT_PINNED_BOTTOM: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// Remaining frames to re-apply `scroll_to_bottom()` after a feed change so post-layout
    /// tall cards/thumbnails settle cleanly at the bottom without stopping halfway.
    static CHAT_FOLLOW_FRAMES: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Distance from the bottom (in pixels) within which the Notes feed stays pinned to follow new
/// messages and steps.
const CHAT_PIN_THRESHOLD_PX: f32 = 120.0;

/// Pure state step for sticky auto-scroll in `follow_chat_feed`: returns
/// `(next_pinned, should_scroll_to_bottom, next_follow_frames)`.
fn step_chat_scroll_follow(
    pinned: bool,
    follow_frames: u8,
    changed: bool,
    max_offset: f32,
    from_end: f32,
) -> (bool, bool, u8) {
    let next_pinned = if follow_frames == 0 {
        max_offset <= 1.0 || from_end <= CHAT_PIN_THRESHOLD_PX
    } else {
        pinned
    };
    let mut frames = follow_frames;
    if changed && next_pinned {
        frames = 2;
    }
    if frames > 0 {
        (next_pinned, true, frames - 1)
    } else {
        (next_pinned, false, 0)
    }
}

/// Follows the Notes feed down when a message or step arrives, unless the person has scrolled
/// up to read (more than `CHAT_PIN_THRESHOLD_PX` from the end).
fn follow_chat_feed(state: &AppState) -> gpui::ScrollHandle {
    let scroll = CHAT_SCROLL.with(|handle| handle.clone());
    let last_live = state
        .live_steps
        .last()
        .map(|s| format!("{}|{}|{}|{}", s.summary, s.detail, s.target, s.done))
        .unwrap_or_default();
    let plan_sig = state
        .plan_progress
        .as_ref()
        .map(|p| format!("{}|{}|{}", p.done, p.total, p.awaiting_approval))
        .unwrap_or_default();
    let key = text_key(&format!(
        "{}|{}|{}|{}|{}|{}|{}",
        state.chat_messages.len(),
        state
            .chat_messages
            .last()
            .map(|m| m.id.as_str())
            .unwrap_or(""),
        state
            .chat_messages
            .last()
            .map(|m| m.text.len())
            .unwrap_or(0),
        state.live_steps.len(),
        state.live_steps.iter().filter(|s| s.done).count(),
        last_live,
        plan_sig,
    ));
    let changed = CHAT_FEED_KEY.with(|last| last.replace(key)) != key;
    let max_offset = f32::from(scroll.max_offset().y);
    let from_end = max_offset + f32::from(scroll.offset().y);
    let pinned = CHAT_PINNED_BOTTOM.with(|p| p.get());
    let follow_frames = CHAT_FOLLOW_FRAMES.with(|f| f.get());
    let (next_pinned, should_scroll, next_follow) =
        step_chat_scroll_follow(pinned, follow_frames, changed, max_offset, from_end);
    CHAT_PINNED_BOTTOM.with(|p| p.set(next_pinned));
    CHAT_FOLLOW_FRAMES.with(|f| f.set(next_follow));
    if should_scroll {
        scroll.scroll_to_bottom();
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
    /// Queue the typed note to run automatically after the active agent turn finishes.
    QueueChat,
    /// Interrupt the active turn and immediately steer the agent with the typed note.
    SteerChat,
    /// Promote a queued prompt to run now (steers when working, sends when idle).
    SendQueuedNow(String),
    /// Remove a waiting prompt from the queue.
    RemoveQueued(String),
    ToggleCommentOnFrame,
    /// Clears timeline items attached for `Ask Agent`.
    ClearPointedItems,
    /// The + button: opens or closes the tool browser.
    ToggleTools,
    CloseTools,
    FocusToolSearch,
    /// Adds a tool to the note, or takes it off.
    ToggleTool(&'static str),
    /// The pointer came over a tool's card (true) or left it.
    HoverTool(&'static str, bool),
    OpenNeedsItem(String),
    /// The person's yes or no to a permission, given on its card.
    AnswerNeed {
        id: String,
        allow: bool,
    },
    /// The person's answer on a note, a stopped edit or a material need.
    NoteAnswer(crate::live_bridge::NoteActionKind),
    StopAgent,
    /// Approves the drafted plan so the agent may tick steps done and start building.
    ApprovePlan,
    /// Start the agent app again on the last note (it was not found before).
    RetryAgent,
    /// Open Settings > Agents to set up the agent app.
    OpenAgentSettings,
    /// Open the rewind steps directly on a user note.
    OpenRewind(String),
    /// Rewind, step 1: the note picked to roll back to.
    RewindPick(String),
    /// Rewind, step 2: back to the list of notes.
    RewindBack,
    /// Rewind, step 2: roll back to the note, as `scope` says.
    RewindConfirm {
        message_id: String,
        scope: crate::state::RewindScope,
    },
    /// Leave the rewind steps without rolling back.
    RewindCancel,
    /// Copy a message (or the words selected in it).
    CopyMessage(String),
    /// Quote a message (or the words selected in it) in the note being written.
    ReplyTo(String),
    /// A Markdown link inside a chat message was clicked.
    OpenLink(String),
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
    SeekToTime(f64),
    /// The Activity log's filter line was clicked.
    FocusActivityFilter,
    /// A found sound effect marked use (true) or no (false).
    MarkSound {
        id: String,
        used: bool,
    },
    /// Active-project composer model indicator pill and switcher popover events.
    ModelSwitch(crate::model_switch::ModelSwitchEvent),
    /// Swarm header chip and inline multi-provider panel events.
    Swarm(crate::swarm_sheet::SwarmEvent),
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

/// Renders the 2-view drawer or its slim `36px` idle-folded edge rail with default action dispatch.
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

/// Renders the consolidated chat + live activity drawer or its slim `36px` idle-folded edge rail,
/// routing every click through `on_event`. No tab bar is shown because chat and activity share one
/// unified stream.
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

    let body = render_chat_view(state, theme, fonts, width, input, on_event.clone());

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
        .overflow_hidden();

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
    if item.kind == "approval" && !item.elsewhere {
        return render_permission_card(item, &count_badge, theme, fonts, on_event);
    }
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
                                        .text_size(px(12.0))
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

/// A permission in full, answered where it stands: the whole question, what the agent does
/// meanwhile, and yes or no.
fn render_permission_card<F>(
    item: &NeedsItem,
    badge: &str,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let card_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };
    let answer = |allow: bool| {
        let (id, on_event) = (item.id.clone(), on_event.clone());
        move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            let id = id.clone();
            on_event(DrawerEvent::AnswerNeed { id, allow }, window, cx);
        }
    };
    let yes = if item.detail.ends_with("export-anyway") {
        "Export anyway"
    } else {
        "Allow"
    };
    let line = |words: SharedString| div().w_full().text_size(px(13.0)).child(words);
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(12.0))
        .pt(px(6.0))
        .child(
            div()
                .w_full()
                .p(px(14.0))
                .rounded(px(14.0))
                .relative()
                .border_1()
                .border_color(theme.auro_tungsten_rim.opacity(0.65))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(optical_surface_backdrop(card_mat, 14.0, theme))
                .child(
                    line(badge.to_string().into())
                        .font_family(fonts.display.clone())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.redo_ink),
                )
                .child(
                    line(item.label.clone().into())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0),
                )
                .child(line("The agent goes on with the rest.".into()).text_color(theme.fg1))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(8.0))
                        .pt(px(4.0))
                        .child(
                            compact_button("need-allow", yes, true, theme).on_click(answer(true)),
                        )
                        .child(
                            compact_button("need-refuse", "Don't allow", false, theme)
                                .on_click(answer(false)),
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
                        .text_size(px(12.0))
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
        let (bg, fg) = match tone {
            1 => (theme.fg0.opacity(0.11), theme.fg0),
            2 => (theme.ok.opacity(0.12), theme.ok),
            3 => (theme.needs_orange.opacity(0.14), theme.needs_orange),
            _ => (theme.fg0.opacity(0.05), theme.fg_mid),
        };
        return div()
            .h(px(Geometry::BTN_COMPACT_H))
            .px(px(10.0))
            .rounded(px(8.0))
            .bg(bg)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .font_family(fonts.ui_sans.clone())
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .whitespace_nowrap();
    }
    div()
        .h(px(Geometry::BTN_COMPACT_H))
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
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .whitespace_nowrap()
}

/// Live word for the drawer header status pill while the agent is actively working.
fn live_header_phase(state: &AppState) -> String {
    let phase = state.voice.work_phase.trim();
    if !phase.is_empty() {
        phase.to_string()
    } else {
        "Working".to_string()
    }
}

// ============================================================================
// Unified Stream: Chat + Live Work + Plan + Activity + Composer
// ============================================================================

/// The id that expands past edit turns inline in `AppState::open_steps`.
const EDITS_HISTORY_ID: &str = "edits";

/// Formats elapsed milliseconds since `started_at_ms` ("12s", "1m 08s"); `None` under 2 seconds.
fn format_live_elapsed(started_at_ms: Option<i64>) -> Option<String> {
    let start = started_at_ms?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())?;
    let secs = ((now_ms - start).max(0) / 1000) as u64;
    if secs < 2 {
        return None;
    }
    if secs < 60 {
        Some(format!("{secs}s"))
    } else {
        Some(format!("{}m {:02}s", secs / 60, secs % 60))
    }
}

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
        ("Paused".to_string(), theme.auro_tungsten_rim)
    } else if any_working {
        (live_header_phase(state), theme.ok)
    } else if no_agent {
        ("No agent".to_string(), theme.needs_orange)
    } else {
        ("Ready".to_string(), quiet_ink(theme))
    };
    let matte = crate::theme::matte_look();
    let mode = if state.held {
        crate::components::MeterMode::Paused
    } else if any_working {
        crate::components::MeterMode::Working
    } else {
        crate::components::MeterMode::Ready
    };
    let status_mark = crate::components::status_meter(mode, dot);
    let elapsed_label = if any_working && !state.held {
        format_live_elapsed(state.voice.work_started_at_ms)
    } else {
        None
    };
    let row_gap = if matte { 8.0 } else { 6.0 };
    // An idle panel says nothing: the status shows only while working, paused or stuck.
    let show_status = state.held || any_working || no_agent;
    if show_status {
        crate::ui_rules::claim_control(
            crate::ui_rules::ControlRole::AgentActivityStatus,
            "drawer-status-meter",
        );
    }
    // The status chip fades in and out, and its words cross-fade between phases.
    // The gap after it travels with it, so an empty slot adds no space.
    let status_gap = if state.locked_beats.is_empty() {
        0.0
    } else {
        row_gap
    };
    let mut status_chip = note_chip(0, theme, fonts)
        .when(matte, |d| {
            d.bg(theme.fg0.opacity(0.05))
                .gap(px(7.0))
                .text_color(theme.fg0)
        })
        .mr(px(status_gap))
        .child(status_mark)
        .child(crate::motion::text_swap("chat-status-words", status_text));
    if let Some(elapsed) = elapsed_label {
        status_chip = status_chip.child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(12.0))
                .text_color(quiet_ink(theme))
                .child(elapsed),
        );
    }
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
    // When both chat messages and edit turns exist, a quiet Edits toggle switches cleanly to
    // the dedicated Edit history view without interrupting the chat stream.
    let edits_open = state.open_steps.contains(EDITS_HISTORY_ID)
        || state.reviewed_turn.is_some()
        || !state.activity_filter.is_empty();
    let show_edits_toggle = !state.activity_turns.is_empty() && !state.chat_messages.is_empty();
    // Stop stays in the header only while the user is typing (when the composer button is Send).
    // While the composer is empty and working, the primary Stop button sits right in the composer.
    let show_header_stop = any_working && !input.composer_text.trim().is_empty();
    // Each chip adds trailing gap only when another chip follows it, so when the right group wraps
    // onto a second line its first chip still sits flush with PANEL_INSET.
    let chip_r = if matte { 8.0 } else { 999.0 };
    let filter_after = show_edits_toggle || show_header_stop || no_agent;
    let filter_chip = note_chip(if notes_only { 1 } else { 0 }, theme, fonts)
        .id("chat-filter-notes")
        .cursor_pointer()
        .child(crate::components::control_wash(chip_r, false, theme))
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
            move |t| filter_chip.when(filter_after, |d| d.mr(px(6.0))).opacity(t),
        ));

    let turn_count = state.activity_turns.len();
    let on_edits = on_event.clone();
    let edits_icon_ink = if edits_open { theme.fg0 } else { theme.fg_mid };
    let edits_after = show_header_stop || no_agent;
    let edits_chip = note_chip(if edits_open { 1 } else { 0 }, theme, fonts)
        .id("chat-toggle-edits")
        .role(gpui::Role::Button)
        .aria_label(if edits_open {
            "Close edit history".to_string()
        } else {
            format!("Open edit history ({turn_count})")
        })
        .aria_expanded(edits_open)
        .cursor_pointer()
        .child(crate::components::control_wash(chip_r, false, theme))
        .on_click(move |_, window, cx| {
            on_edits(
                DrawerEvent::ToggleWorkSteps(EDITS_HISTORY_ID.to_string()),
                window,
                cx,
            );
        })
        .child(edits_history_mark(edits_icon_ink))
        .child("Edits")
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(12.0))
                .text_color(if edits_open {
                    theme.fg1
                } else {
                    quiet_ink(theme)
                })
                .child(turn_count.to_string()),
        );
    header_right = header_right.child(crate::motion::presence_w(
        "chat-edits-toggle",
        show_edits_toggle,
        move |t| edits_chip.when(edits_after, |d| d.mr(px(6.0))).opacity(t),
    ));

    let on_stop = on_event.clone();
    let stop_chip = note_chip(0, theme, fonts)
        .id("chat-stop-agent")
        .text_color(theme.fg0)
        .cursor_pointer()
        .child(crate::components::control_wash(chip_r, false, theme))
        .on_click(move |_, window, cx| on_stop(DrawerEvent::StopAgent, window, cx))
        .child("Stop");
    header_right = header_right.child(crate::motion::presence_w(
        "chat-stop",
        show_header_stop,
        move |t| stop_chip.when(no_agent, |d| d.mr(px(6.0))).opacity(t),
    ));

    // No agent: try again, or set the agent app up in Settings.
    let on_retry = on_event.clone();
    let on_setup = on_event.clone();
    let agent_name = state.agent_missing.clone().unwrap_or_default();
    let retry_chip = note_chip(0, theme, fonts)
        .id("chat-retry-agent")
        .cursor_pointer()
        .child(crate::components::control_wash(chip_r, false, theme))
        .on_click(move |_, window, cx| on_retry(DrawerEvent::RetryAgent, window, cx))
        .child("Try again");
    let setup_chip = note_chip(0, theme, fonts)
        .id("chat-setup-agent")
        .cursor_pointer()
        .child(crate::components::control_wash(chip_r, false, theme))
        .on_click(move |_, window, cx| on_setup(DrawerEvent::OpenAgentSettings, window, cx))
        .child(format!("Set up {agent_name}"));
    header_right = header_right.child(crate::motion::presence_w(
        "chat-no-agent",
        no_agent,
        move |t| {
            div()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .opacity(t)
                .child(retry_chip)
                .child(setup_chip)
        },
    ));

    let header_has_content = true;
    let header = div()
        .w_full()
        .flex_shrink_0()
        .px(px(PANEL_INSET))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(header_left.flex_shrink_0())
        .child(header_right.flex_shrink_0());
    // The header's vertical padding eases open and shut with its chips without hairline dividers.
    let header = crate::motion::tween_on("chat-header-pad", header_has_content, move |t| {
        header.pt(px(12.0 * t)).pb(px(10.0 * t))
    });

    // Multi-agent Crew strip eases in automatically when 2+ agents run.
    let crew_strip = render_crew_strip(&state.crew, theme, fonts, on_event.clone());
    let crew_slot = crate::motion::presence_h("activity-crew", state.show_crew_bar(), move |t| {
        crew_strip.opacity(t)
    });

    // Filter line (`/`) eases in when focused or populated.
    let filter_shown = input.activity_filter_focused || !state.activity_filter.is_empty();
    let filter_text = state.activity_filter.clone();
    let filter_theme = *theme;
    let filter_cb = on_event.clone();
    let filter_focused = input.activity_filter_focused;
    let filter_slot = crate::motion::presence("activity-filter", filter_shown, move |t| {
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
                "Filter edits",
                filter_focused,
                filter_theme.fg2,
                &filter_theme,
            ))
            .on_click(move |_, window, cx| filter_cb(DrawerEvent::FocusActivityFilter, window, cx))
    });

    let visible: Vec<&ChatMessage> = state
        .chat_messages
        .iter()
        .filter(|m| !state.chat_notes_only || m.is_frame_note)
        .collect();

    let list = div()
        .id("drawer-chat-scroll")
        .track_scroll(&follow_chat_feed(state));
    let mut list = crate::select_text::track_drag(list)
        .flex_1()
        .min_h(px(72.0))
        .w_full()
        .overflow_y_scroll()
        .px(px(PANEL_INSET))
        .pt(px(if header_has_content { 10.0 } else { 14.0 }))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0));

    let dedicated_edits = edits_open && !state.activity_turns.is_empty();
    let external_turns_only = !dedicated_edits
        && !state.chat_notes_only
        && visible.is_empty()
        && !state.activity_turns.is_empty();

    if dedicated_edits {
        let on_back = on_event.clone();
        let total = state.activity_turns.len();
        list = list.child(
            div()
                .w_full()
                .pb(px(2.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap(px(8.0))
                        .child(
                            div()
                                .font_family(fonts.ui_sans.clone())
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.fg0)
                                .child("Edit history"),
                        )
                        .child(
                            div()
                                .font_family(fonts.display.clone())
                                .text_size(px(12.0))
                                .text_color(quiet_ink(theme))
                                .child(total.to_string()),
                        ),
                )
                .child(
                    note_chip(0, theme, fonts)
                        .id("edits-back-to-chat")
                        .role(gpui::Role::Button)
                        .aria_label("Back to chat")
                        .cursor_pointer()
                        .child(crate::components::control_wash(chip_r, false, theme))
                        .on_click(move |_, window, cx| {
                            on_back(
                                DrawerEvent::ToggleWorkSteps(EDITS_HISTORY_ID.to_string()),
                                window,
                                cx,
                            );
                        })
                        .child("Back to chat"),
                ),
        );
    }

    if dedicated_edits || external_turns_only {
        let turns: Vec<&ActivityTurn> = state
            .activity_turns
            .iter()
            .filter(|turn| turn_matches_filter(turn, &state.activity_filter))
            .collect();
        if turns.is_empty() && !state.activity_filter.is_empty() {
            list = list.child(
                div()
                    .py(px(8.0))
                    .text_size(px(13.0))
                    .text_color(theme.fg1)
                    .child("No matching edits"),
            );
        } else {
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
    } else {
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

        // References and sounds the agent is currently studying fold smoothly into the stream.
        let studying = (!state.studying.is_empty() && !state.chat_notes_only)
            .then(|| render_studying(&state.studying, theme, fonts, on_event.clone()));
        list = list.child(crate::motion::presence_h(
            "activity-studying",
            studying.is_some(),
            move |t| div().w_full().opacity(t).children(studying),
        ));

        if visible.is_empty() && !any_working {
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
        } else if !visible.is_empty() {
            // While rewinding, the note it would roll back to is marked and every message from it on
            // (which the rewind takes away) fades.
            let rewind_from = rewind_mark(state);
            let mut fading = false;
            // A new message fades and rises in once; all of them arrive together, never one by one.
            for msg in visible {
                let marked = rewind_from.is_some_and(|id| id == msg.id);
                fading |= marked;
                list = list.child(
                    crate::motion::entrance(
                        SharedString::from(format!("chat-msg-{}", msg.id)),
                        render_chat_message(
                            msg,
                            state.notes_view.note_for(&msg.id),
                            &state.open_steps,
                            &state.studying.saved,
                            marked,
                            theme,
                            fonts,
                            on_event.clone(),
                        )
                        .when(fading && !marked, |d| d.opacity(0.4)),
                    )
                    .duration(crate::motion::MotionSpec::ITEM_ENTER)
                    .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
                );
            }
        }

        // Live work block: expandable animated Plan card + real-time tool steps.
        // The live phase word and animated meter live once in the drawer header.
        if !state.chat_notes_only {
            if let Some(plan) = state.plan_progress.as_ref().filter(|p| p.total > 0)
                && (any_working || plan.done < plan.total)
            {
                let has_stop_decision = state
                    .decision
                    .as_ref()
                    .is_some_and(|d| d.kind == crate::state::DecisionKind::Stop);
                let plan_open = plan.awaiting_approval
                    || state.open_steps.contains(crate::state::PLAN_STEPS_ID);
                list = list.child(render_plan_card(
                    plan,
                    plan_open,
                    any_working,
                    state.held,
                    !has_stop_decision,
                    theme,
                    fonts,
                    on_event.clone(),
                ));
            }

            let shown_live_steps = visible_live_steps(&state.live_steps, any_working);
            if !shown_live_steps.is_empty() {
                let animate_running = any_working && !state.held && !state.settings.reduce_motion;
                let work_block = div()
                    .w_full()
                    .py(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(render_step_rows(
                        &shown_live_steps,
                        crate::state::LIVE_STEPS_ID,
                        state.open_steps.contains(crate::state::LIVE_STEPS_ID),
                        &state.open_steps,
                        &state.studying.saved,
                        animate_running,
                        theme,
                        fonts,
                        on_event.clone(),
                    ));
                list = list.child(work_block);
            } else if !any_working {
                // When idle, show a suggested next step if one exists.
                let headline = state.voice.headline.trim();
                let idle_line = headline == "Ready when you are.";
                let hold_line = state.held && headline.starts_with("On hold.");
                let shown_headline = (!headline.is_empty() && !idle_line && !hold_line)
                    .then(|| headline.to_string());
                let (headline_ink, headline_words, headline_font) =
                    (quiet_ink(theme), theme.fg_mid, fonts.display.clone());
                list = list.child(crate::motion::presence_keep_h(
                    "chat-headline-block",
                    shown_headline,
                    move |headline, t| {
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
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(headline_ink)
                                    .child("Next up"),
                            )
                            .child(
                                crate::motion::entrance(
                                    SharedString::from(format!(
                                        "chat-headline-{}",
                                        text_key(&headline)
                                    )),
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
            }
        }
    }

    let on_swarm_strip = on_event.clone();
    let swarm_strip =
        crate::swarm_sheet::render_swarm_live_strip(state, theme, fonts, move |ev, w, cx| {
            on_swarm_strip(DrawerEvent::Swarm(ev), w, cx);
        });

    let mut root = div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .flex()
        .flex_col()
        .child(header);
    if let Some(strip) = swarm_strip {
        root = root.child(strip);
    } else {
        root = root.child(crew_slot);
    }
    root = root.child(filter_slot).child(list);
    root.child(
        if let OverlayState::Rewind {
            target_message_id,
            selected,
            direct,
        } = &state.overlay
        {
            crate::rewind_inline::render(
                state,
                target_message_id.as_deref(),
                *selected,
                *direct,
                theme,
                fonts,
                on_event,
            )
        } else {
            render_chat_composer(state, theme, fonts, width, input, on_event)
        },
    )
}

/// Interactive, animated Plan card in the live feed: shows smoothly-eased progress, the full
/// readable active step without mid-word truncation, and expands cleanly to show every step.
#[allow(clippy::too_many_arguments)]
fn render_plan_card<F>(
    plan: &crate::state::PlanProgress,
    expanded: bool,
    working: bool,
    held: bool,
    show_approve_controls: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let dark = theme.mode == ThemeMode::Dark;
    let draft = plan.awaiting_approval;
    let step_no = if draft {
        0
    } else {
        (plan.done + 1).min(plan.total)
    };
    let frac = if draft {
        0.06
    } else if plan.done >= plan.total {
        1.0
    } else {
        ((plan.done as f32 + 0.25) / plan.total as f32).clamp(0.08, 1.0)
    };
    let track_bg = if dark {
        hexa(0xffffff14)
    } else {
        hexa(0x12161f14)
    };
    let fill_col = if held || draft {
        theme.needs_orange
    } else {
        theme.ok
    };
    let card_bg = if draft {
        if dark { hex(0x11151d) } else { hex(0xf0eee8) }
    } else {
        theme.fg0.opacity(if dark { 0.045 } else { 0.04 })
    };
    let card_border = if draft {
        if dark {
            hexa(0xf5a52455)
        } else {
            hexa(0xd9770648)
        }
    } else {
        transparent_black()
    };
    let has_steps = !plan.steps.is_empty();

    let on_toggle = on_event.clone();
    let header = div()
        .id("drawer-plan-toggle")
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .when(has_steps && !draft, |d| {
            d.cursor_pointer().on_click(move |_, window, cx| {
                on_toggle(
                    DrawerEvent::ToggleWorkSteps(crate::state::PLAN_STEPS_ID.to_string()),
                    window,
                    cx,
                );
            })
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(8.0))
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if draft { theme.needs_orange } else { theme.fg0 })
                        .child(if draft { "Draft plan" } else { "Plan" }),
                )
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(12.0))
                        .text_color(quiet_ink(theme))
                        .child(crate::motion::text_swap(
                            "drawer-plan-count",
                            if draft {
                                format!("{} steps", plan.total)
                            } else {
                                format!("{step_no} / {}", plan.total)
                            },
                        )),
                ),
        )
        .when(has_steps && !draft, |d| {
            d.child(
                div()
                    .font_family(fonts.display.clone())
                    .text_size(px(12.0))
                    .text_color(quiet_ink(theme))
                    .child(crate::motion::text_swap(
                        "drawer-plan-toggle-words",
                        if expanded { "Hide" } else { "All steps" },
                    )),
            )
        });

    let progress_bar = crate::motion::tween("drawer-plan-progress", frac, move |eased| {
        let pct = eased.clamp(0.0, 1.0);
        div()
            .w_full()
            .h(px(3.0))
            .rounded(px(999.0))
            .bg(track_bg)
            .overflow_hidden()
            .relative()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let total_w = f32::from(bounds.size.width);
                        let fill_w = (total_w * pct).max(6.0);
                        window.paint_quad(PaintQuad {
                            bounds: Bounds::new(
                                bounds.origin,
                                size(px(fill_w), bounds.size.height),
                            ),
                            corner_radii: Corners::all(bounds.size.height * 0.5),
                            background: fill_col.into(),
                            border_widths: Edges::all(px(0.0)),
                            border_color: transparent_black(),
                            border_style: BorderStyle::Solid,
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
    })
    .duration(crate::motion::MotionSpec::PANEL_GLIDE);

    let active_idx = plan.steps.iter().position(|s| !s.done);
    let expanded_steps = (expanded && has_steps).then(|| {
        (
            plan.steps.clone(),
            active_idx,
            working && !held && !draft,
            theme.ok,
            running_bar_accent(theme),
            theme.fg0,
            theme.fg_mid,
            theme.fg2,
        )
    });

    let mut card = div()
        .w_full()
        .px(px(14.0))
        .py(px(12.0))
        .rounded(px(12.0))
        .bg(card_bg)
        .border_1()
        .border_color(card_border)
        .flex()
        .flex_col()
        .child(header);

    // Only show progress once the plan is approved; an unapproved draft at 0/N stays clean
    // without a short horizontal accent bar under the title.
    if !draft {
        card = card.child(div().w_full().pt(px(8.0)).child(progress_bar));
    }

    if !expanded && !plan.current.is_empty() {
        card = card.child(
            div()
                .w_full()
                .pt(px(8.0))
                .text_size(px(13.0))
                .text_color(theme.fg0)
                .child(plan.current.clone()),
        );
    }

    card =
        card.child(crate::motion::presence_keep_h(
            "drawer-plan-checklist",
            expanded_steps,
            move |(steps, active_ix, is_working, ok, run_accent, fg0, fg_mid, fg2), t| {
                let mut col = div()
                    .w_full()
                    .pt(px(8.0 * t))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .opacity(t);
                for (idx, step) in steps.into_iter().enumerate() {
                    let is_active = active_ix == Some(idx);
                    let bar_col = if step.done {
                        ok.opacity(0.55)
                    } else if is_active && is_working {
                        run_accent
                    } else if is_active {
                        fg0.opacity(0.75)
                    } else {
                        fg2.opacity(0.32)
                    };
                    let ink = if step.done {
                        fg_mid
                    } else if is_active {
                        fg0
                    } else {
                        fg_mid
                    };
                    col =
                        col.child(
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_start()
                                .gap(px(10.0))
                                .child(div().pt(px(2.0)).flex_shrink_0().child(
                                    div().w(px(3.0)).h(px(14.0)).rounded(px(999.0)).bg(bar_col),
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_size(px(13.0))
                                        .text_color(ink)
                                        .child(step.text),
                                ),
                        );
                }
                col
            },
        ));

    if draft && show_approve_controls {
        let on_approve = on_event.clone();
        let on_change = on_event.clone();
        card = card.child(
            div()
                .w_full()
                .pt(px(10.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    primary_button(
                        "drawer-plan-approve",
                        "Approve plan",
                        Geometry::BTN_COMPACT_H,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_approve(DrawerEvent::ApprovePlan, window, cx);
                    }),
                )
                .child(
                    compact_button("drawer-plan-change", "Suggest changes", false, theme).on_click(
                        move |_, window, cx| {
                            on_change(DrawerEvent::FocusComposer, window, cx);
                        },
                    ),
                ),
        );
    }

    card
}

/// The note a rewind in progress would roll back to: the one picked, or the highlighted one.
fn rewind_mark(state: &AppState) -> Option<&str> {
    let OverlayState::Rewind {
        target_message_id,
        selected,
        ..
    } = &state.overlay
    else {
        return None;
    };
    target_message_id.as_deref().or_else(|| {
        let notes = crate::overlays::rewindable_messages(state);
        notes
            .get((*selected).min(notes.len().saturating_sub(1)))
            .map(|m| m.id.as_str())
    })
}

/// Place names as one phrase: "Music", "Music and Desktop", "Music, Downloads and Desktop".
pub(crate) fn join_places(places: &[String]) -> String {
    match places {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The line under a step or a reply that reached macOS-guarded places: an orange bar and
/// "Looking in Music and Downloads" (with what macOS may do while it runs).
fn places_line(places: &[String], running: bool, theme: &KinoTheme) -> Div {
    let mut words = format!(
        "{} {}",
        if running { "Looking in" } else { "Looked in" },
        join_places(places)
    );
    if running {
        words.push_str(". macOS may ask you to allow kino.");
    }
    div()
        .w_full()
        .flex()
        .flex_row()
        .gap(px(10.0))
        .child(
            div()
                .w(px(3.0))
                .flex_shrink_0()
                .rounded(px(999.0))
                .bg(theme.needs_orange),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(12.0))
                .text_color(if running {
                    theme.needs_orange
                } else {
                    theme.fg_mid
                })
                .child(words),
        )
}

/// Every guarded place a reply's steps reached, each once, in the order they came.
fn reply_places(steps: &[WorkStep]) -> Vec<String> {
    let mut places: Vec<String> = Vec::new();
    for place in steps.iter().flat_map(|s| s.places.iter()) {
        if !places.contains(place) {
            places.push(place.clone());
        }
    }
    places
}

/// Plural group label for consecutive finished steps of the same kind.
fn step_group_label(summary: &str, count: usize) -> String {
    match summary {
        "Running a command" => format!("Ran {count} commands"),
        "Reading a file" => format!("Read {count} files"),
        "Writing a file" => format!("Updated {count} files"),
        "Searching files" => format!("Searched files ({count})"),
        "Searching the web" => format!("Searched the web ({count})"),
        "Editing" => format!("Edited scene ({count})"),
        "Checking the video" => format!("Checked video ({count})"),
        "Looking at frames" => format!("Looked at frames ({count})"),
        "Writing the plan" => format!("Updated plan ({count})"),
        "Inspecting layers" => format!("Inspected layers ({count})"),
        "Searching library" => format!("Searched library ({count})"),
        other => format!("{other} ({count})"),
    }
}

/// Active present-tense plural group label while at least one step in the group is running.
fn step_group_running_label(summary: &str, count: usize) -> String {
    match summary {
        "Running a command" => format!("Running {count} commands"),
        "Reading a file" => format!("Reading {count} files"),
        "Writing a file" => format!("Updating {count} files"),
        "Searching files" => format!("Searching files ({count})"),
        "Searching the web" => format!("Searching the web ({count})"),
        "Editing" => format!("Editing scene ({count})"),
        "Checking the video" => format!("Checking video ({count})"),
        "Looking at frames" => format!("Looking at frames ({count})"),
        "Writing the plan" => format!("Updating plan ({count})"),
        "Inspecting layers" => format!("Inspecting layers ({count})"),
        "Searching library" => format!("Searching library ({count})"),
        other => format!("{other} ({count})"),
    }
}

/// Warm accent color for the vertical left state bar on an actively running step.
fn running_bar_accent(theme: &KinoTheme) -> Hsla {
    if theme.mode == ThemeMode::Dark {
        hex(0xff5f38)
    } else {
        hex(0xd94826)
    }
}

/// Calm breathing vertical left state bar for an actively running single step or group.
fn step_running_bar(key: SharedString, bar_h: f32, active: bool, theme: &KinoTheme) -> Div {
    let accent = running_bar_accent(theme);
    div()
        .w(px(3.0))
        .h(px(bar_h))
        .flex_shrink_0()
        .child(crate::motion::loop_canvas(
            key,
            active,
            move |bounds, age, still, window| {
                let alpha = if still || age.is_none() {
                    0.88
                } else {
                    let t = age.unwrap_or(0.0);
                    let wave = 0.5 + 0.5 * (t * std::f32::consts::TAU / 5.2).sin();
                    0.55 + 0.45 * wave
                };
                window.paint_quad(PaintQuad {
                    bounds,
                    corner_radii: Corners::all(px(1.5)),
                    background: accent.opacity(alpha).into(),
                    border_widths: Edges::all(px(0.0)),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
            },
        ))
}

/// True when a target string looks like a noisy inline shell/script snippet rather than a
/// short filename or human-readable phrase.
fn looks_like_shell_snippet(target: &str) -> bool {
    let t = target.trim();
    t.starts_with("/usr/")
        || t.starts_with("/opt/")
        || t.starts_with("/bin/")
        || t.starts_with("mkdir ")
        || t.starts_with("ls ")
        || t.starts_with("mdfind ")
        || t.starts_with("find ")
        || t.starts_with("cat ")
        || t.starts_with("rg ")
        || t.starts_with("grep ")
        || t.starts_with("curl ")
        || t.starts_with("python")
        || t.starts_with("ffmpeg")
        || t.starts_with("ffprobe")
        || t.starts_with("yt-dlp")
        || t.contains(" && ")
        || t.contains(" | ")
        || t.contains("; ")
        || t.contains(" -c ")
}

/// True when a work step relates to studying references or contact strips.
fn step_relates_to_references(step: &WorkStep) -> bool {
    let haystack = format!(
        "{} {} {} {}",
        step.summary, step.detail, step.target, step.result
    )
    .to_ascii_lowercase();
    [
        "studying",
        "study ",
        "reference",
        "inspire",
        "looking up moves",
        "contact sheet",
        "preview sheet",
        "strip",
    ]
    .iter()
    .any(|needle| haystack.contains(needle))
        || (step.summary.eq_ignore_ascii_case("Searching library")
            && (haystack.contains("trailer")
                || haystack.contains("edit")
                || haystack.contains("motion")
                || haystack.contains("ref")))
}

/// Finds the best matching `strip_path` in `saved` for a step that relates to studying
/// references: prefers a direct title/stem/id match, then falls back to the newest studied
/// (or any) saved reference with a non-empty `strip_path`.
fn matching_step_strip_path<'a>(
    step: &WorkStep,
    saved: &'a [crate::state::SavedRefView],
) -> Option<&'a str> {
    if saved.is_empty() || !step_relates_to_references(step) {
        return None;
    }
    let haystack = format!(
        "{} {} {} {}",
        step.summary, step.detail, step.target, step.result
    )
    .to_ascii_lowercase();

    for item in saved.iter().rev() {
        let Some(path) = item.strip_path.as_deref().filter(|p| !p.is_empty()) else {
            continue;
        };
        let title_low = item.title.trim().to_ascii_lowercase();
        let stem_low = std::path::Path::new(item.title.trim())
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let id_low = item.id.trim().to_ascii_lowercase();
        let matched = (!title_low.is_empty() && haystack.contains(&title_low))
            || (stem_low.len() >= 3 && haystack.contains(&stem_low))
            || (id_low.len() >= 4 && haystack.contains(&id_low));
        if matched {
            return Some(path);
        }
    }

    saved
        .iter()
        .rev()
        .find(|item| item.studied && item.strip_path.as_deref().is_some_and(|p| !p.is_empty()))
        .or_else(|| {
            saved
                .iter()
                .rev()
                .find(|item| item.strip_path.as_deref().is_some_and(|p| !p.is_empty()))
        })
        .and_then(|item| item.strip_path.as_deref())
}

/// Decoded miniature contact strip for a reference-studying step, cached via `strip_picture`.
fn matching_step_strip(
    step: &WorkStep,
    saved: &[crate::state::SavedRefView],
) -> Option<std::sync::Arc<gpui::RenderImage>> {
    let path = matching_step_strip_path(step, saved)?;
    strip_picture(path)
}

/// Splits a step into a crisp human title and an optional plain-English subtitle, never jamming
/// a raw shell command or monospace slug+note onto one line.
fn step_row_copy(step: &WorkStep) -> (String, Option<String>) {
    let summary = step.summary.trim();
    let detail = step.detail.trim();
    let raw_target = step.target.trim();
    let has_detail = !detail.is_empty() && !detail.eq_ignore_ascii_case(summary);
    let has_clean_target = !raw_target.is_empty()
        && !raw_target.eq_ignore_ascii_case(summary)
        && !looks_like_shell_snippet(raw_target);
    let target_lbl = if has_clean_target {
        let lbl = step.target_label();
        (!lbl.is_empty() && !lbl.eq_ignore_ascii_case(summary)).then_some(lbl)
    } else {
        None
    };

    let generic_summary = matches!(
        summary,
        "Running a command" | "Reading a file" | "Writing a file" | "Searching files"
    );
    if generic_summary && has_detail {
        let sub = target_lbl.filter(|t| !t.eq_ignore_ascii_case(detail));
        (detail.to_string(), sub)
    } else if !summary.is_empty() {
        let sub = if has_detail {
            Some(detail.to_string())
        } else {
            target_lbl
        };
        (summary.to_string(), sub)
    } else if has_detail {
        (detail.to_string(), target_lbl)
    } else {
        (target_lbl.unwrap_or_else(|| "Working".to_string()), None)
    }
}

/// Steps shown in the live work feed: every step while working, plus any failed steps kept
/// visible after the turn settles so real errors (such as a failed download) never disappear.
fn visible_live_steps(steps: &[WorkStep], any_working: bool) -> Vec<WorkStep> {
    if any_working {
        steps.to_vec()
    } else {
        steps.iter().filter(|s| s.failed).cloned().collect()
    }
}

/// Computes content-anchored keys for each step in `steps` using `(summary, detail, target)`
/// plus its per-signature occurrence count (`0, 1, ...`), so inserting or shifting an earlier
/// step never changes keys, replays entrance animations, or collapses expanded rows.
fn step_stable_keys(list_id: &str, steps: &[WorkStep]) -> Vec<String> {
    let mut seen: std::collections::HashMap<(&str, &str, &str), usize> =
        std::collections::HashMap::with_capacity(steps.len());
    steps
        .iter()
        .map(|step| {
            let sig = (
                step.summary.as_str(),
                step.detail.as_str(),
                step.target.as_str(),
            );
            let occ = {
                let entry = seen.entry(sig).or_insert(0);
                let cur = *entry;
                *entry += 1;
                cur
            };
            step_stable_key(list_id, step, occ)
        })
        .collect()
}

/// Stable animation key for one step keyed by its content signature and occurrence count
/// (never raw list index or `at_ms`).
fn step_stable_key(list_id: &str, step: &WorkStep, occurrence: usize) -> String {
    let hash = text_key(&format!(
        "{}|{}|{}|{}",
        step.summary, step.detail, step.target, occurrence
    ));
    format!("{list_id}-{hash:x}")
}

/// One visual row in the feed: either a single step or a calm collapsible run of similar steps.
enum FeedEntry<'a> {
    Single(usize, &'a WorkStep),
    Group {
        summary: String,
        items: Vec<(usize, &'a WorkStep)>,
    },
}

/// Collapses consecutive non-failed, non-guarded calls with the same summary into calm
/// expandable groups, including a trailing in-flight step so starting the next call in a burst
/// never bounces row counts or `+N earlier`.
fn group_work_steps<'a>(steps: &'a [WorkStep]) -> Vec<FeedEntry<'a>> {
    let mut out: Vec<FeedEntry<'a>> = Vec::new();
    for (ix, step) in steps.iter().enumerate() {
        let can_group = !step.failed && step.places.is_empty();
        if can_group {
            match out.last_mut() {
                Some(FeedEntry::Group { summary, items }) if *summary == step.summary => {
                    items.push((ix, step));
                    continue;
                }
                Some(FeedEntry::Single(prev_ix, prev_step))
                    if !prev_step.failed
                        && prev_step.places.is_empty()
                        && prev_step.summary == step.summary =>
                {
                    let prev = (*prev_ix, *prev_step);
                    let sum = step.summary.clone();
                    out.pop();
                    out.push(FeedEntry::Group {
                        summary: sum,
                        items: vec![prev, (ix, step)],
                    });
                    continue;
                }
                _ => {}
            }
        }
        out.push(FeedEntry::Single(ix, step));
    }
    out
}

/// Renders one single step row with a `3px` vertical left state bar, subtle elevated tonal fill
/// while running, clean plain-English hierarchy (`>= 12px`), and an inline `64x32px` reference
/// strip thumbnail when the step studies a saved reference with a strip on disk.
#[allow(clippy::too_many_arguments)]
fn render_single_step_row<F>(
    step: &WorkStep,
    step_key: String,
    open_steps: &std::collections::HashSet<String>,
    saved_refs: &[crate::state::SavedRefView],
    animate_running: bool,
    indented: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let (title, subtitle) = step_row_copy(step);
    let strip_thumb = matching_step_strip(step, saved_refs);
    let has_places = !step.places.is_empty();
    let bar_h = if has_places {
        36.0
    } else if strip_thumb.is_some() {
        32.0
    } else if subtitle.is_some() {
        26.0
    } else {
        18.0
    };
    let dark = theme.mode == ThemeMode::Dark;
    let mark = if !step.done {
        let bar_key = if indented {
            SharedString::from(format!("step-live-bar-child-{step_key}"))
        } else {
            SharedString::from(format!("step-live-bar-{step_key}"))
        };
        step_running_bar(bar_key, bar_h, animate_running, theme)
    } else if step.failed {
        div()
            .w(px(3.0))
            .h(px(bar_h))
            .flex_shrink_0()
            .rounded(px(999.0))
            .bg(theme.needs_orange)
    } else {
        div()
            .w(px(3.0))
            .h(px(bar_h))
            .flex_shrink_0()
            .rounded(px(999.0))
            .bg(theme.ok.opacity(if dark { 0.55 } else { 0.65 }))
    };

    let ink = if step.done { theme.fg_mid } else { theme.fg0 };
    let sub_ink = if step.failed {
        theme.needs_orange
    } else {
        quiet_ink(theme)
    };
    let mut copy_col = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(fonts.display.clone())
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink)
                .child(title),
        );
    if let Some(sub) = subtitle {
        copy_col = copy_col.child(
            div()
                .w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(fonts.ui_sans.clone())
                .text_size(px(12.0))
                .text_color(sub_ink)
                .child(sub),
        );
    }
    if has_places {
        let mut words = format!(
            "{} {}",
            if !step.done {
                "Looking in"
            } else {
                "Looked in"
            },
            join_places(&step.places)
        );
        if !step.done {
            words.push_str(". macOS may ask you to allow kino.");
        }
        copy_col = copy_col.child(
            div()
                .w_full()
                .pt(px(2.0))
                .font_family(fonts.ui_sans.clone())
                .text_size(px(12.0))
                .text_color(if !step.done {
                    theme.needs_orange
                } else {
                    theme.fg_mid
                })
                .child(words),
        );
    }

    let raw_target = step.target.trim();
    let has_target =
        !raw_target.is_empty() && !raw_target.eq_ignore_ascii_case(step.summary.trim());
    let expanded = has_target && open_steps.contains(&step_key);
    let row_bg = if !step.done {
        if dark { hex(0x1c212d) } else { hex(0xffffff) }
    } else {
        transparent_black()
    };
    let row_shadows = if !step.done && !dark {
        vec![gpui::BoxShadow {
            color: hexa(0x12161f12),
            offset: gpui::point(px(0.0), px(4.0)),
            blur_radius: px(12.0),
            spread_radius: px(0.0),
            inset: false,
        }]
    } else {
        Vec::new()
    };
    let hover_bg = if !step.done {
        row_bg
    } else {
        theme.fg0.opacity(0.035)
    };
    let mut row = div()
        .id(SharedString::from(format!("step-row-{step_key}")))
        .w_full()
        .min_h(px(34.0))
        .rounded(px(if indented { 8.0 } else { 10.0 }))
        .bg(row_bg)
        .shadow(row_shadows)
        .when(indented, |d| d.pl(px(22.0)).pr(px(10.0)).py(px(5.0)))
        .when(!indented, |d| d.px(px(10.0)).py(px(7.0)))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(mark)
        .child(copy_col);
    // When an inline reference strip thumbnail is shown on a non-failed step, let the strip serve
    // as the visual proof on the right so title and subtitle keep full breathing room.
    if !step.result.is_empty() && (strip_thumb.is_none() || step.failed) {
        let result_max_w = if strip_thumb.is_some() { 72.0 } else { 128.0 };
        row = row.child(
            div()
                .flex_shrink_0()
                .max_w(px(result_max_w))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(fonts.ui_sans.clone())
                .text_size(px(12.0))
                .text_color(sub_ink)
                .child(step.result.clone()),
        );
    }
    if let Some(picture) = strip_thumb {
        row = row.child(
            div()
                .w(px(64.0))
                .h(px(32.0))
                .flex_shrink_0()
                .rounded(px(4.0))
                .overflow_hidden()
                .bg(theme.bg2)
                .child(
                    gpui::img(picture)
                        .size_full()
                        .object_fit(gpui::ObjectFit::Cover),
                ),
        );
    }
    if has_target {
        let toggle = on_event;
        let key = step_key.clone();
        row = row
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, window, cx| {
                toggle(DrawerEvent::ToggleWorkSteps(key.clone()), window, cx);
            });
    }

    let mut block = div().w_full().flex().flex_col().child(row);
    let target_text = (expanded).then(|| step.target.clone());
    let pad_left = if indented { 35.0 } else { 23.0 };
    let code_mono = fonts.code_mono.clone();
    let fg_mid = theme.fg_mid;
    let sel_bg = theme.accent.opacity(0.32);
    let target_key = step_key.clone();
    block = block.child(crate::motion::presence_keep_h(
        SharedString::from(format!("step-expand-{step_key}")),
        target_text,
        move |text, t| {
            div()
                .pl(px(pad_left))
                .pr(px(10.0))
                .pt(px(4.0 * t))
                .pb(px(2.0 * t))
                .font_family(code_mono.clone())
                .text_size(px(12.0))
                .text_color(fg_mid)
                .opacity(t)
                .child(crate::select_text::selectable(
                    format!("step-target-{target_key}"),
                    text,
                    sel_bg,
                ))
        },
    ));
    block
}

/// A grouped, smoothly animated list of work steps: consecutive finished commands fold into
/// calm expandable summary rows, duplicates are stripped, and keys stay anchored across updates.
#[allow(clippy::too_many_arguments)]
fn render_step_rows<F>(
    steps: &[WorkStep],
    list_id: &str,
    open: bool,
    open_steps: &std::collections::HashSet<String>,
    saved_refs: &[crate::state::SavedRefView],
    animate_running: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let step_keys = step_stable_keys(list_id, steps);
    let entries = group_work_steps(steps);
    let shown = crate::state::WORK_STEPS_SHOWN;
    let hidden = if open {
        0
    } else {
        entries.len().saturating_sub(shown)
    };
    let dark = theme.mode == ThemeMode::Dark;
    let mut rows = div().w_full().flex().flex_col().gap(px(3.0));
    if hidden > 0 || (open && entries.len() > shown) {
        let id = list_id.to_string();
        let on_more = on_event.clone();
        let hidden_calls: usize = entries
            .iter()
            .take(hidden)
            .map(|e| match e {
                FeedEntry::Single(_, _) => 1,
                FeedEntry::Group { items, .. } => items.len(),
            })
            .sum();
        let words = if open {
            "Show less".to_string()
        } else {
            format!("+{hidden_calls} earlier")
        };
        rows = rows.child(
            div().pb(px(2.0)).flex().child(
                note_chip(0, theme, fonts)
                    .id(SharedString::from(format!("steps-more-{list_id}")))
                    .cursor_pointer()
                    .child(crate::components::control_wash(6.0, false, theme))
                    .on_click(move |_, window, cx| {
                        on_more(DrawerEvent::ToggleWorkSteps(id.clone()), window, cx);
                    })
                    .child(words),
            ),
        );
    }

    for entry in entries.into_iter().skip(hidden) {
        match entry {
            FeedEntry::Single(ix, step) => {
                let first_key = step_keys[ix].clone();
                let entry_id = SharedString::from(format!("feed-entry-{first_key}"));
                let entry_is_done = step.done;
                let block = render_single_step_row(
                    step,
                    first_key,
                    open_steps,
                    saved_refs,
                    animate_running,
                    false,
                    theme,
                    fonts,
                    on_event.clone(),
                );
                if !entry_is_done && animate_running {
                    rows = rows.child(
                        crate::motion::entrance(entry_id, block)
                            .duration(std::time::Duration::from_millis(160))
                            .rise(4.0),
                    );
                } else {
                    rows = rows.child(block.id(entry_id));
                }
            }
            FeedEntry::Group { summary, items } => {
                let first_key = items
                    .first()
                    .map(|(ix, _)| step_keys[*ix].clone())
                    .unwrap_or_else(|| list_id.to_string());
                let entry_id = SharedString::from(format!("feed-entry-{first_key}"));
                let group_key = format!("grp-{first_key}");
                let expanded = open_steps.contains(&group_key);
                let any_running = items.iter().any(|(_, s)| !s.done);
                let all_running = items.iter().all(|(_, s)| !s.done);
                let label = if any_running {
                    step_group_running_label(&summary, items.len())
                } else {
                    step_group_label(&summary, items.len())
                };
                let running_detail = if any_running {
                    items
                        .iter()
                        .rev()
                        .find(|(_, s)| !s.done)
                        .and_then(|(_, s)| {
                            let (title, sub) = step_row_copy(s);
                            if !title.eq_ignore_ascii_case(&summary) {
                                Some(title)
                            } else {
                                sub
                            }
                        })
                } else {
                    None
                };
                let group_thumb = items
                    .iter()
                    .rev()
                    .find_map(|(_, s)| matching_step_strip(s, saved_refs));
                let toggle = on_event.clone();
                let click_key = group_key.clone();
                let row_bg = if any_running {
                    if dark { hex(0x1c212d) } else { hex(0xffffff) }
                } else {
                    transparent_black()
                };
                let row_shadows = if any_running && !dark {
                    vec![gpui::BoxShadow {
                        color: hexa(0x12161f12),
                        offset: gpui::point(px(0.0), px(4.0)),
                        blur_radius: px(12.0),
                        spread_radius: px(0.0),
                        inset: false,
                    }]
                } else {
                    Vec::new()
                };
                let hover_bg = if any_running {
                    row_bg
                } else {
                    theme.fg0.opacity(0.035)
                };
                let bar_h = if group_thumb.is_some() { 32.0 } else { 18.0 };
                let mark = if any_running {
                    step_running_bar(
                        SharedString::from(format!("step-live-bar-{first_key}")),
                        bar_h,
                        animate_running,
                        theme,
                    )
                } else {
                    div()
                        .w(px(3.0))
                        .h(px(bar_h))
                        .flex_shrink_0()
                        .rounded(px(999.0))
                        .bg(theme.ok.opacity(if dark { 0.55 } else { 0.65 }))
                };
                let label_ink = if any_running { theme.fg0 } else { theme.fg_mid };
                let label_el = if let Some(detail) = running_detail {
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap(px(8.0))
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_shrink_0()
                                .max_w(px(200.0))
                                .font_family(fonts.display.clone())
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(label_ink)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(label),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .font_family(fonts.ui_sans.clone())
                                .text_size(px(12.0))
                                .text_color(quiet_ink(theme))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(detail),
                        )
                } else {
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .font_family(fonts.display.clone())
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(label_ink)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label)
                };
                let mut header = div()
                    .id(SharedString::from(format!("step-group-{group_key}")))
                    .w_full()
                    .min_h(px(34.0))
                    .rounded(px(10.0))
                    .bg(row_bg)
                    .shadow(row_shadows)
                    .px(px(10.0))
                    .py(px(7.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, window, cx| {
                        toggle(DrawerEvent::ToggleWorkSteps(click_key.clone()), window, cx);
                    })
                    .child(mark)
                    .child(label_el)
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(fonts.ui_sans.clone())
                            .text_size(px(12.0))
                            .text_color(quiet_ink(theme))
                            .child(if expanded { "Hide" } else { "Show" }),
                    );
                if let Some(picture) = group_thumb {
                    header = header.child(
                        div()
                            .w(px(64.0))
                            .h(px(32.0))
                            .flex_shrink_0()
                            .rounded(px(4.0))
                            .overflow_hidden()
                            .bg(theme.bg2)
                            .child(
                                gpui::img(picture)
                                    .size_full()
                                    .object_fit(gpui::ObjectFit::Cover),
                            ),
                    );
                }

                let group_children = expanded.then(|| {
                    items
                        .iter()
                        .map(|(ix, s)| (step_keys[*ix].clone(), (*s).clone()))
                        .collect::<Vec<_>>()
                });
                let open_clone = open_steps.clone();
                let saved_clone = saved_refs.to_vec();
                let theme_clone = *theme;
                let fonts_clone = fonts.clone();
                let ev_clone = on_event.clone();
                let block = div().w_full().flex().flex_col().child(header).child(
                    crate::motion::presence_keep_h(
                        SharedString::from(format!("step-group-body-{group_key}")),
                        group_children,
                        move |children, t| {
                            let mut col = div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .pt(px(3.0 * t))
                                .opacity(t);
                            for (ck, cs) in children {
                                col = col.child(render_single_step_row(
                                    &cs,
                                    ck,
                                    &open_clone,
                                    &saved_clone,
                                    animate_running,
                                    true,
                                    &theme_clone,
                                    &fonts_clone,
                                    ev_clone.clone(),
                                ));
                            }
                            col
                        },
                    ),
                );
                if all_running && animate_running {
                    rows = rows.child(
                        crate::motion::entrance(entry_id, block)
                            .duration(std::time::Duration::from_millis(160))
                            .rise(4.0),
                    );
                } else {
                    rows = rows.child(block.id(entry_id));
                }
            }
        }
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

#[allow(clippy::too_many_arguments)]
fn render_chat_message<F>(
    msg: &ChatMessage,
    note: Option<&NoteRow>,
    open_steps: &std::collections::HashSet<String>,
    saved_refs: &[crate::state::SavedRefView],
    rewind_marked: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let note_line = note.map(|n| render_note_line(n, theme, fonts, on_event.clone()));

    let mut left_meta = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(Geometry::GAP));

    if let Some(secs) = msg.frame_time_secs {
        let on_seek = on_event.clone();
        let chip = if crate::theme::matte_look() {
            div()
                .font_family(fonts.display.clone())
                .text_size(px(12.0))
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
                .text_size(px(12.0))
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
    // Copy, Reply, and Rewind reveal on hover (or while words in the message are selected);
    // they sit cleanly in a quiet footer below the message body with zero sender eyebrows.
    let group = SharedString::from(format!("chat-row-{}", msg.id));
    let selected_here = crate::select_text::selected_in(&msg.id).is_some();
    let quiet_action = |id: &str, label: &'static str, event: DrawerEvent| {
        let on_click = on_event.clone();
        let group = group.clone();
        div()
            .id(SharedString::from(format!("chat-{id}-{}", msg.id)))
            .role(gpui::Role::Button)
            .aria_label(label)
            .px(px(5.0))
            .py(px(1.0))
            .rounded(px(6.0))
            .font_family(fonts.ui_sans.clone())
            .text_size(px(12.0))
            .text_color(quiet_ink(theme))
            .cursor_pointer()
            .when(!selected_here, |d| {
                d.opacity(0.0)
                    .group_hover(group.clone(), |s| s.opacity(1.0))
            })
            .child(crate::components::control_wash(6.0, false, theme))
            // On press, before the chat list's press drops the selected words it acts on.
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                on_click(event.clone(), window, cx);
            })
            .child(label)
    };
    let has_text_actions = msg.id != "streaming" && !msg.text.is_empty();
    if has_text_actions {
        right_meta = right_meta
            .child(quiet_action(
                "copy",
                "Copy",
                DrawerEvent::CopyMessage(msg.id.clone()),
            ))
            .child(quiet_action(
                "reply",
                "Reply",
                DrawerEvent::ReplyTo(msg.id.clone()),
            ));
    }
    // Quiet rewind trigger on persisted user notes (matches Claude Code CLI rewind).
    let has_rewind = msg.is_user && !msg.id.starts_with("note-") && msg.id != "streaming";
    if has_rewind {
        let on_rewind = on_event.clone();
        let rewind_id = msg.id.clone();
        let group_rewind = group.clone();
        right_meta = right_meta.child(
            div()
                .id(SharedString::from(format!("chat-rewind-{}", msg.id)))
                .role(gpui::Role::Button)
                .aria_label("Rewind to this note")
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(6.0))
                .font_family(fonts.ui_sans.clone())
                .text_size(px(12.0))
                .text_color(quiet_ink(theme))
                .cursor_pointer()
                .when(!selected_here, |d| {
                    d.opacity(0.0).group_hover(group_rewind, |s| s.opacity(1.0))
                })
                .child(crate::components::control_wash(6.0, false, theme))
                .on_click(move |_, window, cx| {
                    on_rewind(DrawerEvent::OpenRewind(rewind_id.clone()), window, cx);
                })
                .child("Rewind"),
        );
    }
    let has_time = !msg.timestamp_label.trim().is_empty();
    if has_time {
        right_meta = right_meta.child(
            div()
                .font_family(fonts.ui_sans.clone())
                .text_size(px(12.0))
                .text_color(quiet_ink(theme))
                .child(msg.timestamp_label.clone()),
        );
    }

    let has_meta = msg.frame_time_secs.is_some() || has_text_actions || has_rewind || has_time;
    let meta_row = has_meta.then(|| {
        div()
            .w_full()
            .pt(px(2.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(Geometry::GAP))
            .child(left_meta)
            .child(right_meta)
    });

    let on_open_link = on_event.clone();
    let body_color = if msg.is_user { theme.fg0 } else { theme.fg_mid };
    let mut inner = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(crate::markdown::render_markdown(
            &msg.id,
            &msg.text,
            body_color,
            theme,
            fonts,
            move |url, window, cx| on_open_link(DrawerEvent::OpenLink(url), window, cx),
        ));

    if !msg.work_steps.is_empty() {
        // A finished reply folds its steps into one chip ("14 steps, 3 min"); a click opens them.
        let open = open_steps.contains(&msg.id);
        let total = msg.work_steps.len();
        let mut words = format!("{total} {}", if total == 1 { "step" } else { "steps" });
        let times: Vec<i64> = msg.work_steps.iter().filter_map(|s| s.at_ms).collect();
        if let (Some(first), Some(last)) = (times.iter().min(), times.iter().max()) {
            let mins = (last - first) / 60_000;
            if mins >= 1 {
                words.push_str(&format!(", {mins} min"));
            }
        }
        let failed = msg.work_steps.iter().filter(|s| s.failed).count();
        if failed > 0 {
            words.push_str(&format!(", {failed} failed"));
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
        let expanded_steps = open.then(|| msg.work_steps.clone());
        let list_id = msg.id.clone();
        let open_clone = open_steps.clone();
        let saved_clone = saved_refs.to_vec();
        let theme_clone = *theme;
        let fonts_clone = fonts.clone();
        let ev_clone = on_event.clone();
        let mut steps_box = div()
            .w_full()
            .mt(px(4.0))
            .flex()
            .flex_col()
            .child(div().flex().child(chip))
            .child(crate::motion::presence_keep_h(
                SharedString::from(format!("msg-steps-body-{}", msg.id)),
                expanded_steps,
                move |steps, t| {
                    div()
                        .w_full()
                        .pt(px(6.0 * t))
                        .opacity(t)
                        .child(render_step_rows(
                            &steps,
                            &list_id,
                            true,
                            &open_clone,
                            &saved_clone,
                            false,
                            &theme_clone,
                            &fonts_clone,
                            ev_clone.clone(),
                        ))
                },
            ));
        // What the agent reached outside the project stays in sight after the turn.
        let places = reply_places(&msg.work_steps);
        if !places.is_empty() && !msg.is_user {
            steps_box =
                steps_box.child(div().pt(px(6.0)).child(places_line(&places, false, theme)));
        }
        inner = inner.child(steps_box);
    }

    if let Some(line) = note_line {
        inner = inner.child(line);
    }
    if let Some(meta) = meta_row {
        inner = inner.child(meta);
    }

    if msg.is_user {
        // Your notes sit on a quiet tonal surface; kino's replies sit plain below them.
        // While rewinding, the note it rolls back to gets a ring (border stays constant for R2).
        div()
            .group(group.clone())
            .w_full()
            .px(px(14.0))
            .py(px(11.0))
            .rounded(px(12.0))
            .bg(if theme.mode == ThemeMode::Dark {
                theme.bg1
            } else {
                theme.well
            })
            .border_1()
            .border_color(if rewind_marked {
                theme.fg0.opacity(0.32)
            } else {
                theme.fg0.opacity(0.0)
            })
            .flex()
            .flex_col()
            .child(inner)
    } else {
        div()
            .group(group.clone())
            .w_full()
            .py(px(6.0))
            .flex()
            .flex_col()
            .child(inner)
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
                .text_size(px(12.0))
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
            .aria_label("Keep rule")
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
            .child("Keep rule"),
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

/// A small quiet label over a card ("Blocked edit", "Missing media").
fn card_label(text: impl Into<SharedString>, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    div()
        .font_family(fonts.display.clone())
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(quiet_ink(theme))
        .child(text.into())
}

/// The frame shared by the stopped-edit and material-need cards.
fn answer_card(theme: &KinoTheme) -> Div {
    div()
        .w_full()
        .px(px(14.0))
        .py(px(12.0))
        .rounded(px(12.0))
        .bg(if theme.mode == ThemeMode::Dark {
            theme.bg1
        } else {
            theme.well
        })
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
    let let_label = SharedString::from("Allow edit");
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
        .child(card_label("Blocked edit", theme, fonts))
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
                .child(button("keep", "Keep".into(), true))
                .child(button("let", let_label, false)),
        )
}

/// What the material cannot give the video: ready answers (the recommended one first),
/// "I'll add it" and "Skip it"; once answered, the answer as a chip.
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
        .child(card_label("Missing media", theme, fonts))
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
                        .text_size(px(12.0))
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
            .child(plain("have", "I'll add it", "have"))
            .child(plain("drop", "Skip it", "drop")),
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
            format!("Pinned {}", format_short_time(state.playhead_secs))
        }
        _ => format_short_time(state.playhead_secs),
    };
    let on_focus = on_event.clone();
    let on_toggle_picker = on_event.clone();
    let on_comment = on_event.clone();
    let on_send = on_event.clone();

    let on_model_pop = on_event.clone();
    let model_popover =
        crate::model_switch::render_model_popover(state, theme, fonts, width, move |ev, w, cx| {
            on_model_pop(DrawerEvent::ModelSwitch(ev), w, cx);
        });
    let on_model_pill = on_event.clone();
    let model_pill =
        crate::model_switch::render_model_pill(state, theme, fonts, move |ev, w, cx| {
            on_model_pill(DrawerEvent::ModelSwitch(ev), w, cx);
        });

    let active_swarm = crate::swarm_sheet::active_swarm_count(state);
    let steer_target_label = (active_swarm > 0)
        .then(|| crate::swarm_sheet::active_steer_target_label(state))
        .flatten();
    let on_clear_target = on_event.clone();
    let target_chip = steer_target_label.as_ref().map(|role| {
        let dark = theme.mode == ThemeMode::Dark;
        let r = if crate::theme::matte_look() {
            8.0
        } else {
            999.0
        };
        div()
            .id("chat-swarm-target-chip")
            .role(gpui::Role::Button)
            .aria_label(format!("Clear steer target {role}"))
            .relative()
            .h(px(Geometry::BTN_COMPACT_H))
            .px(px(9.0))
            .rounded(px(r))
            .bg(theme.fg0.opacity(if dark { 0.12 } else { 0.08 }))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .cursor_pointer()
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.fg0)
            .whitespace_nowrap()
            .child(crate::components::control_wash(r, false, theme))
            .on_click(move |_, window, cx| {
                on_clear_target(
                    DrawerEvent::Swarm(crate::swarm_sheet::SwarmEvent::SetSteerTarget(None)),
                    window,
                    cx,
                );
            })
            .child(format!("To: {role}"))
            .child(div().text_color(theme.fg2).child("x"))
    });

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
        .gap(px(6.0))
        .children(model_popover)
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_start()
                .gap(px(6.0))
                .child(model_pill)
                .children(target_chip),
        )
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
        .h(px(Geometry::BTN_COMPACT_H))
        .px(px(if matte { 8.0 } else { 10.0 }))
        .rounded(px(999.0))
        .border_1()
        .flex()
        .items_center()
        .font_family(fonts.display.clone())
        .text_size(px(12.0))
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
        .w(px(Geometry::BTN_COMPACT_H))
        .h(px(Geometry::BTN_COMPACT_H))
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
    let has_text = !input.composer_text.trim().is_empty();
    let show_stop = any_working && !has_text;
    let show_queue_steer = any_working && has_text;
    let on_stop_composer = on_event.clone();
    let on_queue = on_event.clone();
    let on_steer = on_event.clone();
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
        .into_any_element()
    } else if show_queue_steer {
        let queue_bg = if dark {
            hexa(0xffffff14)
        } else {
            hexa(0x12161f10)
        };
        let queue_btn = div()
            .id("chat-queue")
            .role(gpui::Role::Button)
            .aria_label("Queue for after this turn")
            .h(px(row_h))
            .px(px(if matte { 12.0 } else { 15.0 }))
            .rounded(px(999.0))
            .flex_shrink_0()
            .relative()
            .bg(queue_bg)
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .font_family(fonts.display.clone())
            .text_size(px(if matte { 12.5 } else { 13.5 }))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.fg0)
            .whitespace_nowrap()
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                on_queue(DrawerEvent::QueueChat, window, cx);
            })
            .child(crate::components::control_wash(999.0, false, theme))
            .child("Queue");

        let steer_mat = if matte {
            OpticalMaterial::SoftCapLens { sapphire: false }
        } else {
            OpticalMaterial::AuroFlow(CrystalTone::Sapphire)
        };
        let steer_ink = if matte { theme.bg0 } else { theme.sapphire_ink };
        let steer_btn = div()
            .id("chat-steer")
            .role(gpui::Role::Button)
            .aria_label("Steer agent now")
            .h(px(row_h))
            .px(px(if matte { 13.0 } else { 18.0 }))
            .rounded(px(999.0))
            .flex_shrink_0()
            .relative()
            .shadow(optical_drop_shadows(steer_mat, false, theme))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .font_family(fonts.display.clone())
            .text_size(px(if matte { 12.5 } else { 13.5 }))
            .font_weight(FontWeight::BOLD)
            .text_color(steer_ink)
            .whitespace_nowrap()
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                on_steer(DrawerEvent::SteerChat, window, cx);
            })
            .child(optical_surface_backdrop(steer_mat, 999.0, theme))
            .child(crate::components::control_wash(999.0, true, theme))
            .child("Steer");

        div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(queue_btn)
            .child(steer_btn)
            .into_any_element()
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
            .into_any_element()
    };

    let composer = composer.children(render_queued_strip(
        &state.queued_messages,
        any_working,
        theme,
        fonts,
        on_event.clone(),
    ));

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
    let placeholder = if let Some(role) = &steer_target_label {
        format!("Steer {role}...")
    } else if active_swarm > 0 {
        "Steer all agents...".to_string()
    } else if state.swarm_mode {
        "Swarm goal...".to_string()
    } else if any_working {
        "Queue next or steer...".to_string()
    } else {
        "Ask kino...".to_string()
    };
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
            &placeholder,
            input.composer_focused,
            theme.fg2,
            theme.fg0,
            theme,
        ));

    // A short note sits on one row between the tools and Send. A note too long for that
    // narrow gap gets the full width, with the tools and actions on a row under it.
    let extra_action_w = if show_queue_steer { 82.0 } else { 0.0 };
    let one_row_text_w = (width - (COMPOSER_ROW_CHROME_W + extra_action_w)).max(40.0);
    let note = input.composer_text;
    // Once stacked it stays stacked until the note is clearly short again (80% of the row), so
    // typing or deleting around the limit does not flip the box back and forth.
    let note_w = note.chars().count() as f32 * COMPOSER_CHAR_W;
    let stacked = note.contains('\n')
        || note_w > one_row_text_w
        || (COMPOSER_STACKED.with(|held| held.get()) && note_w > one_row_text_w * 0.8);
    COMPOSER_STACKED.with(|held| held.set(stacked));
    let pointed_chip = (!state.pointed_items.is_empty()).then(|| {
        let on_clear = on_event.clone();
        let label = if state.pointed_items.len() == 1 {
            let name = state.pointed_items[0].name.trim();
            let short = if name.chars().count() > 20 {
                let head: String = name.chars().take(19).collect();
                format!("{head}...")
            } else {
                name.to_string()
            };
            if short.is_empty() {
                "1 selected".to_string()
            } else {
                short
            }
        } else {
            format!("{} selected", state.pointed_items.len())
        };
        let (bg, border, ink) = at_tones(true);
        div()
            .id("chat-pointed-items-chip")
            .role(gpui::Role::Button)
            .aria_label("Clear selected timeline items")
            .h(px(Geometry::BTN_COMPACT_H))
            .px(px(10.0))
            .rounded(px(999.0))
            .bg(bg)
            .border_1()
            .border_color(border)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .font_family(fonts.display.clone())
            .text_size(px(12.0))
            .font_weight(FontWeight::BOLD)
            .text_color(ink)
            .whitespace_nowrap()
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                on_clear(DrawerEvent::ClearPointedItems, window, cx);
            })
            .child(label)
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(ink.opacity(0.75))
                    .child("x"),
            )
    });
    let chips = (!state.chat_tools.is_empty())
        .then(|| render_tool_chips(&state.chat_tools, theme, fonts, on_event));
    if !stacked && chips.is_none() && pointed_chip.is_none() {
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
        .children((chips.is_some() || pointed_chip.is_some()).then(|| {
            div()
                .w_full()
                .pl(px(if stacked { 0.0 } else { 4.0 }))
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .children(pointed_chip)
                .children(chips)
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

/// Compact tonal strip above the composer showing prompts queued to run after this turn.
fn render_queued_strip<F>(
    queued: &[crate::state::QueuedChatItem],
    any_working: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Option<Div>
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    if queued.is_empty() {
        return None;
    }
    let dark = theme.mode == ThemeMode::Dark;
    let pill_bg = if dark {
        hexa(0xffffff12)
    } else {
        hexa(0x12161f0e)
    };
    let heading = if queued.len() == 1 {
        "Next up".to_string()
    } else {
        format!("Next up ({})", queued.len())
    };
    let send_label = if any_working { "Steer" } else { "Send" };
    let items_list = div()
        .id("chat-queued-list")
        .w_full()
        .max_h(px(210.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .children(queued.iter().map(|item| {
            let send_id = item.id.clone();
            let remove_id = item.id.clone();
            let on_send_now = on_event.clone();
            let on_remove = on_event.clone();
            let display = match item.frame_time_secs {
                Some(t) => format!("[{}] {}", format_short_time(t), item.text),
                None => item.text.clone(),
            };
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .w_full()
                        .text_size(px(13.0))
                        .line_height(px(18.0))
                        .text_color(theme.fg0)
                        .line_clamp(2)
                        .child(display),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id(SharedString::from(format!("queued-send-{}", item.id)))
                                .role(gpui::Role::Button)
                                .aria_label(if any_working {
                                    "Steer agent with this queued prompt now"
                                } else {
                                    "Send this queued prompt now"
                                })
                                .h(px(Geometry::BTN_COMPACT_H))
                                .px(px(12.0))
                                .rounded(px(999.0))
                                .relative()
                                .bg(pill_bg)
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .font_family(fonts.display.clone())
                                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .child(crate::components::control_wash(999.0, false, theme))
                                .on_click(move |_, window, cx| {
                                    on_send_now(
                                        DrawerEvent::SendQueuedNow(send_id.clone()),
                                        window,
                                        cx,
                                    );
                                })
                                .child(send_label),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("queued-remove-{}", item.id)))
                                .role(gpui::Role::Button)
                                .aria_label("Remove queued prompt")
                                .h(px(Geometry::BTN_COMPACT_H))
                                .px(px(12.0))
                                .rounded(px(999.0))
                                .relative()
                                .bg(pill_bg)
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .font_family(fonts.display.clone())
                                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.fg1)
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .child(crate::components::control_wash(999.0, false, theme))
                                .on_click(move |_, window, cx| {
                                    on_remove(
                                        DrawerEvent::RemoveQueued(remove_id.clone()),
                                        window,
                                        cx,
                                    );
                                })
                                .child("Remove"),
                        ),
                )
        }));

    Some(
        answer_card(theme)
            .mt(px(4.0))
            .mb(px(8.0))
            .gap(px(8.0))
            .child(card_label(heading, theme, fonts))
            .child(items_list),
    )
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
pub(crate) const COMPOSER_INSET: f32 = 16.0;
/// Rough width of one typed character in the composer, to tell when a note needs more room.
const COMPOSER_CHAR_W: f32 = 7.4;

// ============================================================================
// Inline Activity Sections (Crew strip, Studying references, Turn history)
// ============================================================================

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
        let mut meta_parts: Vec<String> = Vec::new();
        if !member.role.trim().is_empty() {
            meta_parts.push(member.role.trim().to_string());
        }
        if (total > 1 || !meta_parts.is_empty() || !member.model.trim().is_empty())
            && !member.app.trim().is_empty()
        {
            meta_parts.push(member.app.trim().to_string());
        }
        if !member.model.trim().is_empty() {
            meta_parts.push(member.model.trim().to_string());
        }
        let app_word = (!meta_parts.is_empty()).then(|| meta_parts.join(" \u{00b7} "));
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
            Some(actions),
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
        .when(matte, |d| d.pt(px(6.0)).pb(px(6.0)))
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
    let mut section = div()
        .id("studying")
        .role(gpui::Role::Group)
        .aria_label("References")
        .w_full()
        .flex_shrink_0()
        .pt(px(4.0))
        .pb(px(6.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(quiet_ink(theme))
                .child("References"),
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
                .max_w(px(if found.sound { 300.0 } else { 220.0 }))
                .px(px(8.0))
                .when(found.sound, |d| d.pr(px(4.0)))
                .min_h(px(if found.sound {
                    Geometry::BTN_COMPACT_H + 4.0
                } else {
                    26.0
                }))
                .py(px(2.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .rounded(px(8.0))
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
    section
}

/// A found sound's Use or Skip: kept as the person's sound taste. The marked one takes a quiet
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
        ("no", format!("Skip {}", found.title))
    };
    let on = found.taste == Some(used);
    let id = found.id.clone();
    let (fill, quiet, lit) = (theme.fg0, theme.fg2, theme.fg0);
    let ring = crate::input::input_border_color(true, theme);
    let face = div()
        .h(px(Geometry::BTN_COMPACT_H))
        .px(px(10.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .child(if used { "Use" } else { "Skip" });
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
                .h(px(22.0))
                .flex()
                .items_center()
                .rounded(px(6.0))
                .bg(theme.bg2)
                .text_size(px(12.0))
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
            40.0
        } else {
            Geometry::ACTIVITY_ROW_MIN_H
        }))
        .px(px(12.0))
        .py(px(if matte { 6.0 } else { 8.0 }))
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
    let turn_radius = if matte { 10.0 } else { 16.0 };

    let section = div()
        .w_full()
        .rounded(px(turn_radius))
        .relative()
        .when(matte, |d| d.bg(theme.bg1))
        .shadow(optical_drop_shadows(turn_mat, false, theme))
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(optical_surface_backdrop(turn_mat, turn_radius, theme))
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
                div()
                    .w_full()
                    .when(matte, |d| d.px(px(12.0)).pt(px(2.0)).pb(px(8.0)))
                    .flex()
                    .justify_start()
                    .child(
                        compact_button(
                            "activity-raw-toggle",
                            if raw_calls { "Hide details" } else { "Details" },
                            false,
                            theme,
                        )
                        .on_click(move |_, window, cx| {
                            on_raw(DrawerEvent::ToggleRawCalls, window, cx)
                        }),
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
        turn_radius,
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
                            .text_size(px(12.0))
                            .text_color(theme.fg1)
                            .child(call.detail.clone()),
                    ),
            )
            .duration(crate::motion::MotionSpec::ITEM_ENTER)
            .rise(crate::motion::MotionSpec::ITEM_RISE_PX),
        );
    }

    // How long a call took is shown with "Details" only.
    let mut trailing = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(Geometry::GAP))
        .flex_shrink_0()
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
                        .text_size(px(12.0))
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
                "View",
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
        .px(px(12.0))
        .py(px(6.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .w(px(3.0))
                .h(px(16.0))
                .rounded(px(999.0))
                .flex_shrink_0()
                .bg(dot_color),
        )
        .child(content)
        .child(trailing);

    let mut wrapper = div().w_full().flex().flex_col().child(top_row);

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

/// Toggles the dedicated Edit history view, clearing stale review/filter state on close and
/// clearing Frame notes filter on open.
pub(crate) fn toggle_edits_history(state: &mut AppState) {
    let was_open = state.open_steps.contains(EDITS_HISTORY_ID)
        || state.reviewed_turn.is_some()
        || !state.activity_filter.is_empty();
    if was_open {
        state.open_steps.remove(EDITS_HISTORY_ID);
        state.reviewed_turn = None;
        state.activity_filter.clear();
    } else {
        state.open_steps.insert(EDITS_HISTORY_ID.to_string());
        state.chat_notes_only = false;
    }
}

/// Updates the Frame notes filter; turning it on exits Edit history cleanly.
pub(crate) fn set_chat_notes_only(state: &mut AppState, notes_only: bool) {
    state.chat_notes_only = notes_only;
    if notes_only {
        state.open_steps.remove(EDITS_HISTORY_ID);
        state.reviewed_turn = None;
        state.activity_filter.clear();
    }
}

#[cfg(test)]
mod status_and_edits_tests {
    use super::*;

    #[test]
    fn live_header_phase_prefers_work_phase_over_working_fallback() {
        let mut state = AppState::demo_populated();
        state.voice.work_phase.clear();
        assert_eq!(live_header_phase(&state), "Working");

        state.voice.work_phase = "  Thinking  ".to_string();
        assert_eq!(live_header_phase(&state), "Thinking");
    }

    #[test]
    fn edits_toggle_clears_filters_and_frame_notes() {
        let mut state = AppState::demo_populated();
        state.chat_notes_only = true;
        state.open_steps.remove(EDITS_HISTORY_ID);
        state.reviewed_turn = None;
        state.activity_filter.clear();

        // Opening Edits turns off Frame notes.
        toggle_edits_history(&mut state);
        assert!(state.open_steps.contains(EDITS_HISTORY_ID));
        assert!(!state.chat_notes_only);

        // Closing Edits clears open flag, reviewed_turn, and activity_filter.
        state.reviewed_turn = Some("turn-1".to_string());
        state.activity_filter = "zoom".to_string();
        toggle_edits_history(&mut state);
        assert!(!state.open_steps.contains(EDITS_HISTORY_ID));
        assert!(state.reviewed_turn.is_none());
        assert!(state.activity_filter.is_empty());

        // Even if only reviewed_turn kept Edits open, toggling closes it.
        state.reviewed_turn = Some("turn-2".to_string());
        toggle_edits_history(&mut state);
        assert!(state.reviewed_turn.is_none());

        // Turning Frame notes on exits Edit history.
        toggle_edits_history(&mut state);
        state.reviewed_turn = Some("turn-3".to_string());
        state.activity_filter = "cut".to_string();
        set_chat_notes_only(&mut state, true);
        assert!(state.chat_notes_only);
        assert!(!state.open_steps.contains(EDITS_HISTORY_ID));
        assert!(state.reviewed_turn.is_none());
        assert!(state.activity_filter.is_empty());
    }

    #[test]
    fn consecutive_finished_commands_group_and_running_stays_single() {
        let mk = |summary: &str, done: bool| WorkStep {
            summary: summary.into(),
            done,
            ..Default::default()
        };
        let steps = vec![
            mk("Running a command", true),
            mk("Running a command", true),
            mk("Running a command", true),
            mk("Editing", true),
            mk("Running a command", false),
        ];
        let grouped = group_work_steps(&steps);
        assert_eq!(grouped.len(), 3);
        assert!(
            matches!(&grouped[0], FeedEntry::Group { summary, items } if summary == "Running a command" && items.len() == 3)
        );
        assert!(matches!(&grouped[1], FeedEntry::Single(_, s) if s.summary == "Editing"));
        assert!(matches!(&grouped[2], FeedEntry::Single(_, s) if !s.done));
        assert_eq!(step_group_label("Running a command", 3), "Ran 3 commands");
    }

    #[test]
    fn group_work_steps_keeps_trailing_running_step_in_same_group() {
        let mk = |summary: &str, done: bool| WorkStep {
            summary: summary.into(),
            done,
            ..Default::default()
        };
        let four_done = vec![
            mk("Reading a file", true),
            mk("Reading a file", true),
            mk("Reading a file", true),
            mk("Reading a file", true),
        ];
        let mut five_with_running = four_done.clone();
        five_with_running.push(mk("Reading a file", false));
        let mut five_done = four_done.clone();
        five_done.push(mk("Reading a file", true));

        let g4 = group_work_steps(&four_done);
        let g5_running = group_work_steps(&five_with_running);
        let g5_done = group_work_steps(&five_done);

        // Starting and finishing file #5 keeps entries.len() constant so `+N earlier` never bounces.
        assert_eq!(g4.len(), 1);
        assert_eq!(g5_running.len(), 1);
        assert_eq!(g5_done.len(), 1);
        assert!(matches!(
            &g5_running[0],
            FeedEntry::Group { summary, items }
                if summary == "Reading a file"
                    && items.len() == 5
                    && items.iter().any(|(_, s)| !s.done)
        ));

        // Failed and macOS-guarded steps still break out as prominent single rows.
        let mut with_failed = four_done.clone();
        with_failed.push(WorkStep {
            summary: "Reading a file".into(),
            done: true,
            failed: true,
            ..Default::default()
        });
        let g_failed = group_work_steps(&with_failed);
        assert_eq!(g_failed.len(), 2);
        assert!(matches!(&g_failed[1], FeedEntry::Single(_, s) if s.failed));

        let mut with_places = four_done;
        with_places.push(WorkStep {
            summary: "Reading a file".into(),
            done: false,
            places: vec!["Desktop".into()],
            ..Default::default()
        });
        let g_places = group_work_steps(&with_places);
        assert_eq!(g_places.len(), 2);
        assert!(matches!(&g_places[1], FeedEntry::Single(_, s) if !s.places.is_empty()));
    }

    #[test]
    fn step_group_running_label_produces_present_tense_labels() {
        assert_eq!(
            step_group_running_label("Reading a file", 5),
            "Reading 5 files"
        );
        assert_eq!(
            step_group_running_label("Looking at frames", 2),
            "Looking at frames (2)"
        );
        assert_eq!(
            step_group_running_label("Searching library", 3),
            "Searching library (3)"
        );
        assert_eq!(
            step_group_running_label("Searching the web", 4),
            "Searching the web (4)"
        );
        assert_eq!(
            step_group_running_label("Running a command", 6),
            "Running 6 commands"
        );
        assert_eq!(
            step_group_running_label("Writing a file", 2),
            "Updating 2 files"
        );
        assert_eq!(
            step_group_running_label("Checking the video", 2),
            "Checking video (2)"
        );
        assert_eq!(
            step_group_running_label("Custom tool", 3),
            "Custom tool (3)"
        );
    }

    #[test]
    fn chat_scroll_follow_stays_pinned_for_tall_cards_and_respects_scroll_up() {
        // Frame 1: pinned at bottom, new tall card arrives -> scroll and arm post-layout frame.
        let (pinned, scroll, frames) = step_chat_scroll_follow(true, 0, true, 500.0, 0.0);
        assert!(pinned);
        assert!(scroll);
        assert_eq!(frames, 1);

        // Frame 2: post-layout frame sees 180px new height before scroll settles -> stays pinned and
        // scrolls to bottom a second time to catch the full card height.
        let (pinned, scroll, frames) = step_chat_scroll_follow(pinned, frames, false, 680.0, 180.0);
        assert!(pinned);
        assert!(scroll);
        assert_eq!(frames, 0);

        // Frame 3: user scrolls up 200px to read history -> unpins and does not jump on updates.
        let (pinned, scroll, frames) = step_chat_scroll_follow(pinned, frames, true, 680.0, 200.0);
        assert!(!pinned);
        assert!(!scroll);
        assert_eq!(frames, 0);

        // Frame 4: user scrolls back within 120px of bottom -> re-pins and follows next update.
        let (pinned, scroll, frames) = step_chat_scroll_follow(pinned, frames, true, 680.0, 96.0);
        assert!(pinned);
        assert!(scroll);
        assert_eq!(frames, 1);
    }

    #[test]
    fn step_stable_key_holds_steady_when_running_step_finishes() {
        let running = WorkStep {
            summary: "Looking at frames".into(),
            detail: "check opening beat".into(),
            target: "/tmp/scene.json".into(),
            done: false,
            at_ms: None,
            ..Default::default()
        };
        let mut finished = running.clone();
        finished.done = true;
        finished.at_ms = Some(1_735_000_000_000);
        finished.result = "4 frames".into();

        assert_eq!(
            step_stable_key("live", &running, 0),
            step_stable_key("live", &finished, 0)
        );
    }

    #[test]
    fn step_stable_keys_survive_earlier_insertions_and_disambiguate_duplicates() {
        let a = WorkStep {
            summary: "Reading a file".into(),
            target: "/tmp/a.md".into(),
            done: true,
            ..Default::default()
        };
        let b = WorkStep {
            summary: "Looking at frames".into(),
            detail: "check act 1".into(),
            done: false,
            ..Default::default()
        };
        let earlier = WorkStep {
            summary: "Setting up the project".into(),
            detail: "import song".into(),
            done: true,
            ..Default::default()
        };

        let before = step_stable_keys("live", &[a.clone(), b.clone()]);
        let after = step_stable_keys("live", &[earlier, a.clone(), b.clone()]);
        assert_eq!(before[0], after[1]);
        assert_eq!(before[1], after[2]);

        let dup = step_stable_keys("live", &[a.clone(), a]);
        assert_ne!(dup[0], dup[1]);
    }

    #[test]
    fn visible_live_steps_keeps_failed_steps_when_idle() {
        let ok_step = WorkStep {
            summary: "Editing".into(),
            done: true,
            failed: false,
            ..Default::default()
        };
        let err_step = WorkStep {
            summary: "Fetching Scorned".into(),
            detail: "yt-dlp failed: timeout".into(),
            done: true,
            failed: true,
            ..Default::default()
        };
        let all = vec![ok_step.clone(), err_step.clone()];
        assert_eq!(visible_live_steps(&all, true).len(), 2);
        assert_eq!(visible_live_steps(&all, false), vec![err_step]);
        assert!(visible_live_steps(&[ok_step], false).is_empty());
    }

    #[test]
    fn step_row_copy_promotes_specific_command_detail_and_hides_shell_snippets() {
        let cmd = WorkStep {
            summary: "Running a command".into(),
            detail: "Inspect catalog fonts".into(),
            target: "/usr/bin/python3 -c 'import json'".into(),
            done: true,
            ..Default::default()
        };
        assert_eq!(step_row_copy(&cmd), ("Inspect catalog fonts".into(), None));

        let read = WorkStep {
            summary: "Reading a file".into(),
            target: "/Users/you/Code/learnharness/README.md".into(),
            done: true,
            ..Default::default()
        };
        assert_eq!(
            step_row_copy(&read),
            ("Reading a file".into(), Some("README.md".into()))
        );

        let check = WorkStep {
            summary: "Checking the video".into(),
            detail: "before the first look".into(),
            result: "2 errors".into(),
            done: true,
            failed: true,
            ..Default::default()
        };
        assert_eq!(
            step_row_copy(&check),
            (
                "Checking the video".into(),
                Some("before the first look".into())
            )
        );
    }

    #[test]
    fn matching_step_strip_path_links_reference_steps_to_saved_strips() {
        let saved = vec![
            crate::state::SavedRefView {
                id: "ref-1".into(),
                title: "05-raycast-new.mp4".into(),
                take: "slow push per shot".into(),
                strip_path: Some("/tmp/raycast-strip.png".into()),
                studied: true,
            },
            crate::state::SavedRefView {
                id: "ref-2".into(),
                title: "02-linear-launch.mp4".into(),
                take: "3D tilted dark UI".into(),
                strip_path: Some("/tmp/linear-strip.png".into()),
                studied: true,
            },
        ];

        // Direct stem match selects the exact reference strip.
        let direct = WorkStep {
            summary: "Reading a file".into(),
            detail: "Inspecting 05-raycast-new contact sheet".into(),
            done: false,
            ..Default::default()
        };
        assert_eq!(
            matching_step_strip_path(&direct, &saved),
            Some("/tmp/raycast-strip.png")
        );

        // Generic reference-studying step picks the newest studied strip.
        let general = WorkStep {
            summary: "Looking up moves".into(),
            detail: "reference trailers".into(),
            done: false,
            ..Default::default()
        };
        assert_eq!(
            matching_step_strip_path(&general, &saved),
            Some("/tmp/linear-strip.png")
        );

        // Unrelated editing or planning step never false-matches even a short ref stem.
        let mut with_short_stem = saved.clone();
        with_short_stem.push(crate::state::SavedRefView {
            id: "ref-3".into(),
            title: "plan.mp4".into(),
            take: "clean cut".into(),
            strip_path: Some("/tmp/plan-strip.png".into()),
            studied: true,
        });
        let unrelated = WorkStep {
            summary: "Writing the plan".into(),
            detail: "Set 46.6s 1080p60 scene".into(),
            done: true,
            ..Default::default()
        };
        assert_eq!(matching_step_strip_path(&unrelated, &with_short_stem), None);
    }
}
