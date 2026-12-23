//! The Director notes panel beside the stage, plus its quiet `36px` idle edge rail.
//!
//! One unified tabless stream carries chat notes, live agent work, the expandable plan,
//! references being studied, multi-agent Crew controls (when 2+ agents run), and inline
//! edit history when needed.

use gpui::{
    AnyElement, App, BorderStyle, Bounds, Corners, Div, Edges, FontWeight, Hsla, PaintQuad,
    SharedString, Stateful, Window, canvas, div, prelude::*, px, size, transparent_black,
};

use crate::cinema::ButtonSize;
use crate::components::{
    ChipTone, OpticalMaterial, badge_chip, compact_button, liquid_glass_sheet,
    optical_drop_shadows, optical_surface_backdrop, primary_button,
};
use crate::input::render_editable_multiline;
use crate::lettering::{Ink, Word};
use crate::light_field::{Mood, shown_mood};
use crate::live_bridge::{NoteActionKind, without_addresses};
use crate::motion::presence_keep_h;
use crate::reach::Reach;
use crate::slash_menu::{NOTE_BOX_PLACE, SlashView, render_slash_menu};
use crate::state::{
    ActivityTurn, AppState, ChatMessage, DrawerTab, FoundRef, InspectedFrame, MaterialNeed,
    NeedsItem, NoteRow, NoteStatus, OverlayState, StageMode, StoppedEdit, StudyingView,
    ToggleDrawer, ToolCallItem, UndoTurn, WorkStep, approval_mode_name, format_moment,
    format_short_time,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};
use crate::tool_browser::{BrowserView, render_tool_browser, render_tool_chips};
use crate::topbar::TopbarEvent;

/// Live interactive composer state passed into `render_drawer_with`.
#[derive(Clone, Copy, Debug, Default)]
pub struct DrawerInputState<'a> {
    pub composer_text: &'a str,
    pub composer_focused: bool,
    pub comment_on_frame: bool,
    /// The tool browser over the chat box. `None` shows it at rest, as the state says.
    pub tools: Option<&'a BrowserView>,
    /// The open list of commands behind "/".
    pub slash: Option<&'a SlashView>,
    /// Fade (0 to 1) and rise in pixels of the view under the tabs while it changes; the tabs
    /// themselves stay still. `None` shows the view at rest.
    pub body_reveal: Option<(f32, f32)>,
    /// The caret is in the Activity log's filter (`/`).
    pub activity_filter_focused: bool,
}

thread_local! {
    /// Where the Notes feed is scrolled to.
    static CHAT_SCROLL: gpui::ScrollHandle = gpui::ScrollHandle::new();
    /// What the feed held when last drawn, so a new message or step can follow it down.
    static CHAT_FEED_KEY: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// How high the feed was when last drawn: the team or a question over it takes room away.
    static CHAT_FEED_H: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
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

/// Shows the feed from its top, where the references stand, and stops following the newest message
/// until the person scrolls down to it.
pub(crate) fn show_feed_top() {
    CHAT_FOLLOW_FRAMES.with(|frames| frames.set(0));
    CHAT_PINNED_BOTTOM.with(|pinned| pinned.set(false));
    CHAT_SCROLL.with(|scroll| scroll.set_offset(gpui::point(px(0.0), px(0.0))));
}

/// Follows the Notes feed down when a message or step arrives or its room changes, unless the person has scrolled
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
    let height = f32::from(scroll.bounds().size.height);
    let resized = (CHAT_FEED_H.with(|last| last.replace(height)) - height).abs() > 0.1;
    let changed = CHAT_FEED_KEY.with(|last| last.replace(key)) != key || resized;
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
    /// Takes a pasted file off the note. It stays in the video's media.
    RemoveNoteFile(usize),
    /// Asks the agent to fix what the check found.
    FixChecks,
    /// The + button: opens or closes the tool browser.
    ToggleTools,
    CloseTools,
    /// Runs a command from the list behind "/", in the words `run_palette_command` takes.
    RunSlashCommand(String),
    CloseSlashMenu,
    /// Ask or Auto: whether kino goes on without asking.
    SwitchApprovalMode(kino_schema::ApprovalMode),
    FocusToolSearch,
    /// Adds a tool to the note, or takes it off.
    ToggleTool(&'static str),
    /// The pointer came over a tool's card (true) or left it.
    HoverTool(&'static str, bool),
    OpenNeedsItem(String),
    /// The person's answer on a note, a stopped edit or a material need.
    NoteAnswer(crate::live_bridge::NoteActionKind),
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

/// What the top of the side panel asks for: its own fixes for a failed save, or an event the
/// title row or the conversation handles.
#[derive(Clone, Debug, PartialEq)]
pub enum PanelEvent {
    Topbar(TopbarEvent),
    Drawer(DrawerEvent),
    /// Frees the disk space of old previews.
    ClearPreviews,
    /// Exports again, as before.
    SaveAgain,
    /// Asks for a folder and exports into it.
    SaveElsewhere,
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
        None,
        |event, window, cx| match event {
            DrawerEvent::ExpandRail => window.dispatch_action(Box::new(ToggleDrawer), cx),
            DrawerEvent::UndoTurn => window.dispatch_action(Box::new(UndoTurn), cx),
            _ => {}
        },
    )
}

/// Renders the consolidated chat + live activity drawer or its slim `36px` idle-folded edge rail,
/// routing every click through `on_event`. `status` stands between the stream and the note box. No tab bar is shown because chat and activity share one
/// unified stream.
pub fn render_drawer_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
    input: DrawerInputState<'_>,
    status: Option<AnyElement>,
    on_event: F,
) -> AnyElement
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    if (state.drawer_idle_rail && !state.drawer_pinned) || width <= Geometry::DRAWER_RAIL_W + 4.0 {
        return render_drawer_rail_with(state, theme, fonts, on_event);
    }

    let body = render_chat_view(state, theme, fonts, width, input, status, on_event.clone());

    // No box of its own: the panel's column (`shell_side.rs`) stands on the light.
    let mut shell = div()
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .flex()
        .flex_col()
        .overflow_hidden();

    // The card fades and rises in when a new item needs the person, and its height eases open
    // and shut, so the panel below slides instead of jumping.
    let first_need = state
        .needs_items
        .first()
        // An open question stands above the chat already.
        .filter(|_| !state.asks_in_panel())
        .map(|item| (item.clone(), state.needs_items.len()));
    let need_theme = *theme;
    shell = shell.child(presence_keep_h(
        "needs-you-room",
        first_need,
        move |(item, count), t| {
            crate::motion::entrance(
                SharedString::from(format!("needs-you-{}", item.id)),
                render_needs_you_card(&item, count, &need_theme, on_event).opacity(t),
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

/// The first thing another part of kino needs from the person, with how many more wait.
fn render_needs_you_card<F>(
    item: &NeedsItem,
    total_count: usize,
    theme: &KinoTheme,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let id = item.id.clone();
    let open = if total_count > 1 {
        format!("Open, {} more", total_count - 1)
    } else {
        "Open".to_string()
    };
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(Geometry::PANEL_PAD))
        .pb(px(8.0))
        .child(
            answer_card(theme)
                .text_color(crate::cinema::ink(theme))
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(item.label.clone()),
                )
                .when(!item.detail.trim().is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(px(14.0))
                            .line_clamp(2)
                            .child(item.detail.clone()),
                    )
                })
                .child(
                    div().pt(px(4.0)).child(
                        crate::cinema::button("drawer-needs-open", open, theme)
                            .lit(0.5)
                            .wide()
                            .on_click(move |_, window, cx| {
                                on_event(DrawerEvent::OpenNeedsItem(id.clone()), window, cx);
                            }),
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
    let open_checks = state.open_check_count().unwrap_or(0);
    let dot_color = if state.held {
        theme.needs_orange
    } else if state.voice.working {
        theme.accent
    } else {
        theme.ok
    };

    let mut rail = liquid_glass_sheet(theme, 20.0)
        .id("drawer-idle-rail")
        .control(gpui::Role::Button, "Open the chat", theme)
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

/// The ink of labels and inactive names: full strength, their size sets them apart.
fn quiet_ink(theme: &KinoTheme) -> Hsla {
    crate::cinema::ink(theme)
}

/// A small chip on the light. `tone`: 0 neutral, 1 selected, 2 good, 3 waiting.
fn note_chip(tone: u8, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let bg = match tone {
        1 => theme.fg0.opacity(0.22),
        2 => theme.ok.opacity(0.22),
        3 => theme.needs_orange.opacity(0.24),
        _ => crate::cinema::soft_fill(theme),
    };
    div()
        .h(px(30.0))
        .px(px(11.0))
        .rounded(px(10.0))
        .bg(bg)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .font_family(fonts.ui_sans.clone())
        .text_size(px(14.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(crate::cinema::ink(theme))
        .whitespace_nowrap()
}

/// The lettering for what goes on: the word and its colors.
pub(crate) fn status_word(state: &AppState) -> (Word, Ink) {
    if state.held {
        return (Word::HoldOn, Ink::silver());
    }
    match shown_mood(state) {
        Mood::Mix => (Word::MixingItUp, Ink::silver()),
        Mood::Team => (Word::InTheKitchen, Ink::silver()),
        Mood::Draft => (Word::GettingToWork, Ink::silver()),
        // It waits for you: an open question, a plan to read, something it needs, or a video
        // with nothing in it yet.
        Mood::Pick | Mood::Wait => (Word::YourCall, Ink::silver()),
        Mood::Stop => (Word::HoldOn, Ink::stop()),
        Mood::Save => (Word::WaitForIt, Ink::silver()),
        Mood::Done | Mood::Play if just_saved(state) => (Word::WaitForIt, Ink::silver()),
        Mood::Done | Mood::Play => (Word::WatchThis, Ink::silver()),
        _ => (Word::CuttingItUp, Ink::silver()),
    }
}

/// The colors of what goes on, for everything in the panel that is lit.
pub(crate) fn state_ink(state: &AppState) -> Ink {
    status_word(state).1
}

/// Whether an agent works, or is held: then Pause and Stop have something to act on.
pub fn agent_can_pause(state: &AppState) -> bool {
    state.held || state.voice.working || state.just_worked || state.crew.iter().any(|c| c.working)
}

/// The step the plan is at and how many there are, while it is being carried out.
fn plan_place(state: &AppState) -> Option<(usize, usize)> {
    state
        .plan_progress
        .as_ref()
        .filter(|plan| plan.total > 0 && !plan.awaiting_approval)
        .filter(|plan| agent_can_pause(state) || plan.done < plan.total)
        .map(|plan| ((plan.done + 1).min(plan.total), plan.total))
}

/// What the state line says: the words, and at its right how far it is.
#[derive(Clone, Debug, Default, PartialEq)]
struct StatusLine {
    words: String,
    far: Option<String>,
    /// `far` is the plan's place: a click opens its steps.
    opens_plan: bool,
    /// A second, lighter line of facts.
    facts: Option<String>,
    /// The words may take a second line.
    wraps: bool,
}

/// What stands over the note box: words on what goes on, or a button for what is left to fix.
#[derive(Clone, Debug, PartialEq)]
enum PanelState {
    Words(StatusLine),
    Fixes(usize),
}

/// What is left at rest. The length is under the video and the agent's last words are in the
/// chat, so nothing here repeats them.
fn panel_state(state: &AppState) -> Option<PanelState> {
    if let Some(line) = status_line(state) {
        return Some(PanelState::Words(line));
    }
    let busy = matches!(state.stage_mode, StageMode::Decision(_))
        || state.asks_in_panel()
        || film_has_stage(state)
        || crate::panel_problem::problem_of(state).is_some();
    let left = state.open_check_count().filter(|left| *left > 0 && !busy);
    left.map(PanelState::Fixes)
}

/// The film being saved has the stage, with its own words and its own "Stop saving".
fn saves_on_stage(state: &AppState) -> bool {
    let render = state.voice.active_render.as_ref();
    render.is_some_and(|render| render.takes_stage) && state.stage_shows_video()
}

/// Whether the film was just saved and shows over the whole window: the panel on its way out
/// keeps the words it had.
fn just_saved(state: &AppState) -> bool {
    state.render_done.is_some() && state.voice.active_render.is_none() && state.stage_shows_video()
}

/// The film that is being saved, or was just saved, has the stage and its words.
pub(crate) fn film_has_stage(state: &AppState) -> bool {
    saves_on_stage(state) || just_saved(state)
}

/// The state in words, or `None` at rest and while a question or a problem says it.
fn status_line(state: &AppState) -> Option<StatusLine> {
    if matches!(state.stage_mode, StageMode::Decision(_)) || state.asks_in_panel() {
        return None;
    }
    if crate::panel_problem::problem_of(state).is_some() {
        return None;
    }
    let place = plan_place(state);
    let plain = |words: &str| StatusLine {
        words: words.to_string(),
        far: place.map(|(step, total)| format!("{step} of {total}")),
        opens_plan: place.is_some(),
        ..StatusLine::default()
    };
    if state.held {
        return Some(plain("Paused"));
    }
    if saves_on_stage(state) || just_saved(state) {
        // The words under the film say how far it is.
        return Some(StatusLine {
            words: "You can keep editing while it saves.".to_string(),
            wraps: true,
            ..StatusLine::default()
        });
    }
    if let Some(render) = &state.voice.active_render {
        return Some(StatusLine {
            words: format!("Saving {}", render.format_label),
            far: Some(format!("{}%", render.progress_pct.min(100))),
            facts: Some("You can keep editing while it saves.".to_string()),
            ..StatusLine::default()
        });
    }
    let team = crate::panel_team::team_size(state);
    if team > 1 {
        return Some(StatusLine {
            words: format!("{team} agents working"),
            ..StatusLine::default()
        });
    }
    if agent_can_pause(state) {
        let mut line = plain(&live_header_phase(state));
        if line.far.is_none() {
            line.far = format_live_elapsed(state.voice.work_started_at_ms);
        }
        return Some(line);
    }
    if state
        .plan_progress
        .as_ref()
        .is_some_and(|plan| plan.total > 0 && plan.awaiting_approval)
    {
        return Some(plain("The plan is ready to read"));
    }
    if state.needs_items.iter().any(|n| !n.elsewhere)
        || state.notes_view.needs.iter().any(|n| n.answered.is_none())
    {
        return Some(plain("The agent needs something"));
    }
    match crate::panel_problem::failed_agents(state) {
        0 => {}
        1 => return Some(plain("1 agent did not finish")),
        n => return Some(plain(&format!("{n} agents did not finish"))),
    }
    if state.video_empty() {
        return Some(plain("Nothing in this video yet"));
    }
    None
}

thread_local! {
    /// Where the team's list is scrolled to.
    static TEAM_SCROLL: gpui::ScrollHandle = gpui::ScrollHandle::new();
}

/// What went wrong and its fixes, under the title.
pub fn render_panel_problem<F>(state: &AppState, theme: &KinoTheme, on_event: F) -> impl IntoElement
where
    F: Fn(PanelEvent, &mut Window, &mut App) + Clone + 'static,
{
    let theme = *theme;
    let problem = crate::panel_problem::problem_of(state);
    presence_keep_h("panel-problem-room", problem, move |problem, t| {
        div()
            .w_full()
            .pb(px(PART_GAP))
            .opacity(t)
            .child(crate::panel_problem::render_problem(
                problem, &theme, on_event,
            ))
    })
}

/// What goes on, right over the note box: the team, then the state in words with Pause and Stop
/// while an agent works. `team_h` is the most the team takes (0 hides it); `show_controls` is false while
/// Pause and Stop stand elsewhere.
pub fn render_panel_status<F>(
    state: &AppState,
    theme: &KinoTheme,
    team_h: f32,
    show_controls: bool,
    on_event: F,
) -> Div
where
    F: Fn(PanelEvent, &mut Window, &mut App) + Clone + 'static,
{
    // While the panel folds away the stage's caption takes over.
    if show_controls {
        crate::ui_rules::claim_control(
            crate::ui_rules::ControlRole::AgentActivityStatus,
            "drawer-status-meter",
        );
    }
    let theme = *theme;
    let plan_open = state.open_steps.contains(crate::state::PLAN_STEPS_ID);
    // Every part keeps its last words while it leaves, and eases its room in and out.
    let part = |t: f32| div().w_full().pt(px(PART_GAP)).opacity(t);
    // An open question takes the place of Pause and Stop.
    let asks_or_saves = state.asks_in_panel() || film_has_stage(state);
    let controls = (show_controls && agent_can_pause(state) && !asks_or_saves)
        .then(|| crate::topbar::AgentControls::of(state));
    let team = crate::panel_team::team_view(state).filter(|_| team_h > 0.0);
    let on_team = on_event.clone();
    let team = presence_keep_h("panel-team-room", team, move |team, t| {
        let rows = crate::panel_team::render_team(team, &theme, move |event, window, cx| {
            on_team(PanelEvent::Drawer(event), window, cx);
        });
        // A long team scrolls; rows that go on past the edge fade into the light.
        let scroll = TEAM_SCROLL.with(Clone::clone);
        let below = f32::from(scroll.max_offset().y + scroll.offset().y);
        let more = (below / 24.0).clamp(0.0, 1.0);
        part(t).child(
            div()
                .relative()
                .child(
                    div()
                        .id("panel-team-scroll")
                        .w_full()
                        .max_h(px(team_h))
                        .overflow_y_scroll()
                        .track_scroll(&scroll)
                        .child(rows),
                )
                .child(crate::light_field::soft_edge(
                    crate::light_field::Edge::Bottom,
                    28.0,
                    more,
                )),
        )
    });
    let line = panel_state(state);
    let row = (line.is_some() || controls.is_some()).then_some((line, controls));
    let row = presence_keep_h("panel-state-room", row, move |(line, controls), t| {
        let (on_line, on_controls) = (on_event.clone(), on_event);
        let beside = controls.is_some();
        let controls = crate::motion::presence_keep("panel-controls", controls, move |held, t| {
            let buttons =
                crate::topbar::render_agent_controls(held, &theme, move |event, window, cx| {
                    on_controls(PanelEvent::Topbar(event), window, cx);
                });
            crate::motion::ease_size(
                "panel-controls-room",
                crate::motion::SizeAxis::Width,
                t,
                div().pl(px(10.0)).opacity(t).child(buttons),
            )
        })
        .durations(
            crate::motion::MotionSpec::HOVER,
            crate::motion::MotionSpec::LEAVE,
        );
        let words = line.map(|line| match line {
            PanelState::Words(line) => {
                render_status_line(line, beside, plan_open, &theme, on_line).into_any_element()
            }
            PanelState::Fixes(left) => {
                let word = match left {
                    1 => "Fix 1 thing".to_string(),
                    n => format!("Fix {n} things"),
                };
                let fix = crate::cinema::button("panel-fix", word, &theme)
                    .size(crate::cinema::ButtonSize::Small)
                    .spoken("Ask the agent to fix what the check found")
                    .on_click(move |_, window, cx| {
                        on_line(PanelEvent::Drawer(DrawerEvent::FixChecks), window, cx);
                    });
                div().flex().child(fix).into_any_element()
            }
        });
        part(t)
            .min_h(px(40.0 + PART_GAP))
            .flex()
            .flex_row()
            .items_center()
            .child(div().flex_1().min_w(px(0.0)).children(words))
            .child(controls)
    });
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(Geometry::PANEL_PAD))
        .flex()
        .flex_col()
        .child(team)
        .child(row)
}

/// Room between the parts of the panel.
const PART_GAP: f32 = 12.0;

/// The state in words and how far it is: at the right, or `beside` buttons under the words. The
/// facts stand under the words.
fn render_status_line<F>(
    line: StatusLine,
    beside: bool,
    plan_open: bool,
    theme: &KinoTheme,
    on_event: F,
) -> Div
where
    F: Fn(PanelEvent, &mut Window, &mut App) + Clone + 'static,
{
    let far = line.far.map(|far| {
        let spoken = format!("Step {far}, show the plan");
        let far = div()
            .id("chat-status-far")
            .relative()
            .flex_shrink_0()
            .child(far);
        if !line.opens_plan {
            return far;
        }
        far.role(gpui::Role::Button)
            .aria_label(spoken)
            .aria_expanded(plan_open)
            .tab_index(0)
            .cursor_pointer()
            .focus_visible(|s| s.underline())
            .child(crate::components::control_wash(6.0, false, theme))
            .on_click(move |_, window, cx| {
                let plan = crate::state::PLAN_STEPS_ID.to_string();
                let event = DrawerEvent::ToggleWorkSteps(plan);
                on_event(PanelEvent::Drawer(event), window, cx);
            })
    });
    let (at_right, under) = if beside { (None, far) } else { (far, None) };
    let facts = line.facts.filter(|_| !beside);
    let words = if line.wraps {
        div().child(crate::reach::words("chat-status-words", line.words))
    } else {
        div()
            .truncate()
            .child(crate::motion::text_swap("chat-status-words", line.words).spoken())
    };
    div()
        .w_full()
        .pl(px(4.0))
        .flex()
        .flex_col()
        .text_color(crate::cinema::ink(theme))
        .text_size(px(16.0))
        .line_height(px(21.0))
        .font_weight(FontWeight::MEDIUM)
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(words.min_w(px(0.0)))
                .children(at_right),
        )
        .children(under.map(|far| div().flex().child(far)))
        .children(facts.map(|facts| {
            div()
                .w_full()
                .child(crate::motion::text_swap("chat-status-facts", facts).spoken())
        }))
}

/// Words for the panel's state line while the agent is actively working.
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

/// The edit history stands in the chat's place.
pub(crate) fn edits_history_open(state: &AppState) -> bool {
    state.open_steps.contains(EDITS_HISTORY_ID)
        || state.reviewed_turn.is_some()
        || !state.activity_filter.is_empty()
}

/// How many edits there are and whether their history is open, for the button that switches
/// between it and the chat. `None` when one of the two is empty.
pub(crate) fn edits_toggle(state: &AppState) -> Option<(usize, bool)> {
    let count = edit_count(state);
    let both = count > 0 && !state.chat_messages.is_empty();
    both.then(|| (count, edits_history_open(state)))
}

pub(crate) fn edit_count(state: &AppState) -> usize {
    state.activity_turns.iter().filter(|t| t.edited()).count()
}

/// The turns the edit history lists: every edit, and the turn the person opened by its frames
/// ("/seen"), which may have changed nothing.
fn history_turns(state: &AppState) -> impl Iterator<Item = &ActivityTurn> {
    let opened = state.reviewed_turn.as_deref();
    (state.activity_turns.iter()).filter(move |t| t.edited() || opened == Some(t.id.as_str()))
}

/// Opens the edit history on the newest turn in which the agent looked at frames. `false` when it
/// has not looked at any.
pub(crate) fn open_looked_frames(state: &mut AppState) -> bool {
    let newest = (state.activity_turns.iter()).find(|turn| !turn.looked.is_empty());
    let Some(id) = newest.map(|turn| turn.id.clone()) else {
        return false;
    };
    state.activity_filter.clear();
    state.chat_notes_only = false;
    state.reviewed_turn = Some(id);
    crate::turn_review::refresh_marks(state);
    true
}

fn render_chat_view<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
    input: DrawerInputState<'_>,
    status: Option<AnyElement>,
    on_event: F,
) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let any_working = state.voice.working || state.crew.iter().any(|c| c.working);

    // Frame notes: in sight while the pointer is over the panel or it is on.
    let on_notes = on_event.clone();
    let notes_only = state.chat_notes_only;
    // The filter is offered only when there is a frame note to filter to.
    let show_filter = notes_only || state.chat_messages.iter().any(|m| m.is_frame_note);
    let edits_open = edits_history_open(state);
    let chip_r = 10.0;
    let filter_chip = note_chip(if notes_only { 1 } else { 0 }, theme, fonts)
        .id("chat-filter-notes")
        .role(gpui::Role::Button)
        .aria_label("Show only frame notes")
        .tab_index(0)
        .cursor_pointer()
        .child(crate::components::control_wash(chip_r, false, theme))
        .on_click(move |_, window, cx| {
            on_notes(DrawerEvent::SetChatNotesOnly(!notes_only), window, cx);
        })
        .child("Frame notes");
    // It fades in while the pointer is in the panel, while it is on, and when Tab reaches it.
    // Its row has its room at the top all the time; it stands in a layer over the whole panel,
    // which is what the pointer has to be over.
    let header = show_filter.then(|| div().w_full().flex_shrink_0().h(px(38.0)));
    let chips = show_filter.then(|| {
        crate::motion::hover_tween("chat-chips", move |over| {
            let seen = move |chip: Stateful<Div>| {
                chip.when(!notes_only, |d| {
                    d.opacity(over)
                        .focus_visible(|s| s.opacity(1.0).underline())
                })
            };
            div().absolute().inset_0().child(
                div()
                    .w_full()
                    .h(px(38.0))
                    .px(px(Geometry::PANEL_PAD))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(px(6.0))
                    .child(seen(filter_chip)),
            )
        })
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
            .mx(px(Geometry::PANEL_PAD))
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
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scroll()
        .px(px(Geometry::PANEL_PAD))
        .pt(px(4.0))
        .pb(px(2.0))
        .flex()
        .flex_col()
        .gap(px(4.0));

    let edit_count = edit_count(state);
    let dedicated_edits = edits_open && history_turns(state).next().is_some();
    let external_turns_only =
        !dedicated_edits && !state.chat_notes_only && visible.is_empty() && edit_count > 0;

    if dedicated_edits {
        let on_back = on_event.clone();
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
                                .child(if edit_count > 0 {
                                    "Edit history"
                                } else {
                                    "Frames the agent looked at"
                                }),
                        )
                        .children((edit_count > 0).then(|| {
                            div()
                                .font_family(fonts.display.clone())
                                .text_size(px(12.0))
                                .text_color(quiet_ink(theme))
                                .child(edit_count.to_string())
                        })),
                )
                // Without a chat to switch to, Edits is not in the row above and this is the way out.
                .children(edits_toggle(state).is_none().then(|| {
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
                        .child("Back to chat")
                })),
        );
    }

    if dedicated_edits || external_turns_only {
        let turns: Vec<&ActivityTurn> = history_turns(state)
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
                    // Rows keep their height and the list scrolls.
                    div().w_full().flex_none().child(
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
                    ),
                );
            }
        }
    } else {
        // A short conversation stands at the bottom, by the composer.
        list = list.child(div().flex_1().min_h(px(0.0)));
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
            let mut first_said = visible
                .iter()
                .find(|msg| msg.is_user)
                .map(|msg| msg.id.clone());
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
                        .when(fading && !marked, |d| d.opacity(0.4))
                        // A new video's prompt flies here from Home (`shell_pages.rs`).
                        .when(
                            first_said.take_if(|id| *id == msg.id).is_some(),
                            |d| {
                                let place = crate::motion::FIRST_BUBBLE_PLACE;
                                let shown = crate::motion::place_opacity(place);
                                d.relative()
                                    .when(shown < 1.0, |d| d.opacity(shown))
                                    .child(crate::motion::remember_place(place))
                            },
                        ),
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
                && (plan.awaiting_approval
                    || state.open_steps.contains(crate::state::PLAN_STEPS_ID))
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
            }
        }
    }

    let mut root = div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .relative()
        .flex()
        .flex_col()
        .children(header);
    let hidden_above = follow_chat_feed(state).offset().y < px(-1.0);
    let list = div()
        .relative()
        .flex_1()
        // An open question in a low panel takes the room of the older messages.
        .min_h(px(if state.decision.is_some() { 0.0 } else { 72.0 }))
        .w_full()
        .flex()
        .flex_col()
        .child(list)
        .child(
            crate::light_field::soft_edge(
                crate::light_field::Edge::Top,
                40.0,
                if hidden_above { 1.0 } else { 0.0 },
            )
            .left(px(Geometry::PANEL_PAD)),
        );
    root = root
        .child(filter_slot)
        .child(list)
        .children(chips)
        .children(status);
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
        if dark { hex(0x0c1117) } else { hex(0xebeef0) }
    } else {
        theme.fg0.opacity(if dark { 0.045 } else { 0.04 })
    };
    let card_border = if draft {
        if dark {
            hexa(0xd6e4f255)
        } else {
            hexa(0x22334548)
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
            d.control(gpui::Role::Button, "Plan, all steps", theme)
                .aria_expanded(expanded)
                .cursor_pointer()
                .on_click(move |_, window, cx| {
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
        card.child(presence_keep_h(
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

/// The light of the vertical left state bar on an actively running step.
fn running_bar_accent(theme: &KinoTheme) -> Hsla {
    crate::cinema::rest_glow(theme)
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
        if dark { hex(0x1c2229) } else { hex(0xffffff) }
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
            .control(gpui::Role::Button, step.summary.clone(), theme)
            .aria_expanded(expanded)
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
    block = block.child(presence_keep_h(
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

/// How long a new step takes to come in.
const STEP_ENTER: std::time::Duration = std::time::Duration::from_millis(420);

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
    let more_shown = hidden > 0 || (open && entries.len() > shown);
    {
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
        let chip = note_chip(0, theme, fonts)
            .id(SharedString::from(format!("steps-more-{list_id}")))
            .control(gpui::Role::Button, words.clone(), theme)
            .cursor_pointer()
            .child(crate::components::control_wash(6.0, false, theme))
            .on_click(move |_, window, cx| {
                on_more(DrawerEvent::ToggleWorkSteps(id.clone()), window, cx);
            })
            .child(crate::motion::text_swap("words", words));
        rows = rows.child(
            crate::motion::presence_h(
                SharedString::from(format!("steps-more-room-{list_id}")),
                more_shown,
                move |t| div().pb(px(5.0)).flex().opacity(t).child(chip),
            )
            .duration(STEP_ENTER),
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
                    // Its room opens as it fades in, so the rows over it glide up.
                    rows = rows.child(
                        crate::motion::tween(entry_id, 1.0, move |t| {
                            crate::motion::ease_size(
                                "room",
                                crate::motion::SizeAxis::Height,
                                t,
                                block.opacity(t),
                            )
                        })
                        .from(0.0)
                        .duration(STEP_ENTER),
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
                let spoken = label.clone();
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
                    if dark { hex(0x1c2229) } else { hex(0xffffff) }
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
                    .control(gpui::Role::Button, spoken, theme)
                    .aria_expanded(expanded)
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
                let block = div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(presence_keep_h(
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
                    ));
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
) -> gpui::Stateful<Div>
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let note_line = note.map(|n| render_note_line(n, theme, fonts, on_event.clone()));

    // The moment the message is about; a click goes there.
    let left_meta = msg.frame_time_secs.map(|secs| {
        let on_seek = on_event.clone();
        let tone = if msg.is_frame_note { 1 } else { 0 };
        note_chip(tone, theme, fonts)
            .id(SharedString::from(format!("chat-time-{}", msg.id)))
            .control(
                gpui::Role::Button,
                format!("Go to {}", format_moment(secs)),
                theme,
            )
            .cursor_pointer()
            .child(crate::components::control_wash(10.0, false, theme))
            .on_click(move |_, window, cx| on_seek(DrawerEvent::SeekToTime(secs), window, cx))
            .child(format!("At {}", format_moment(secs)))
    });

    let mut right_meta = div().flex().flex_row().items_center().gap(px(8.0));
    // Copy, Reply, and Rewind reveal on hover (or while words in the message are selected);
    // they stand in the gap under the message, with the time it was sent.
    let group = SharedString::from(format!("chat-row-{}", msg.id));
    let selected_here = crate::select_text::selected_in(&msg.id).is_some();
    let quiet_action = |id: &str, label: &'static str, event: DrawerEvent| {
        let on_click = on_event.clone();
        let (on_key, key_event) = (on_event.clone(), event.clone());
        let (group, edge) = (group.clone(), crate::reach::ring(theme));
        div()
            .id(SharedString::from(format!("chat-{id}-{}", msg.id)))
            .control(gpui::Role::Button, label, theme)
            .focus_visible(move |s| s.opacity(1.0).shadow(edge))
            .also_by_key(move |window, cx| on_key(key_event.clone(), window, cx))
            .px(px(5.0))
            .rounded(px(6.0))
            .font_family(fonts.ui_sans.clone())
            .text_size(px(13.0))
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
        let edge = crate::reach::ring(theme);
        right_meta = right_meta.child(
            div()
                .id(SharedString::from(format!("chat-rewind-{}", msg.id)))
                .control(gpui::Role::Button, "Rewind to this note", theme)
                .focus_visible(move |s| s.opacity(1.0).shadow(edge))
                .px(px(5.0))
                .rounded(px(6.0))
                .font_family(fonts.ui_sans.clone())
                .text_size(px(13.0))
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
                .text_size(px(13.0))
                .text_color(quiet_ink(theme))
                .when(!selected_here, |d| {
                    d.opacity(0.0)
                        .group_hover(group.clone(), |s| s.opacity(1.0))
                })
                .child(msg.timestamp_label.clone()),
        );
    }
    let meta_row = (has_text_actions || has_rewind || has_time).then(|| {
        let row = div().w_full().h(px(18.0)).flex().flex_row().items_center();
        if msg.is_user {
            row.justify_end().child(right_meta)
        } else {
            row.child(right_meta.ml(px(-5.0)))
        }
    });

    let on_open_link = on_event.clone();
    let body_color = crate::cinema::ink(theme);
    let mut inner = div().min_w(px(0.0)).flex().flex_col().gap(px(6.0)).child(
        crate::markdown::render_markdown(
            &msg.id,
            &without_addresses(&msg.text),
            body_color,
            theme,
            fonts,
            move |url, window, cx| on_open_link(DrawerEvent::OpenLink(url), window, cx),
        ),
    );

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
            .control(gpui::Role::Button, words.clone(), theme)
            .aria_expanded(open)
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
            .child(presence_keep_h(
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

    inner = inner
        .children(left_meta.map(|time| div().flex().child(time)))
        .children(note_line);

    let column = div()
        .id(SharedString::from(format!("chat-said-{}", msg.id)))
        .role(gpui::Role::Group)
        .aria_label(if msg.is_user { "You" } else { "Agent" })
        .group(group.clone())
        .w_full()
        .flex()
        .flex_col()
        .gap(px(2.0));
    if msg.is_user {
        // Yours stand in a bubble at the right; the agent's words stand plain on the light.
        // While rewinding, the note it rolls back to is brighter.
        let bubble = crate::cinema::bubble(inner, theme)
            .when(rewind_marked, |d| d.bg(theme.fg0.opacity(0.32)));
        column
            .child(div().w_full().flex().justify_end().child(bubble))
            .children(meta_row)
    } else {
        column
            .child(
                crate::cinema::reply(inner, theme)
                    .w_full()
                    .pl(px(4.0))
                    .pr(px(12.0)),
            )
            .children(meta_row.map(|row| row.pl(px(4.0))))
    }
}

/// A frame note's state under its words: one word that cross-fades as it changes, the always
/// switch, and the answers the state allows ("Looks good" / "Not yet" once fixed, else "Done").
fn render_note_line<F>(note: &NoteRow, theme: &KinoTheme, fonts: &BundledFonts, on_event: F) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let id = note.id.clone();
    let word_ink = quiet_ink(theme);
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

/// The words a card opens with ("Blocked edit", "Missing media").
fn card_label(text: impl Into<SharedString>, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    div()
        .font_family(fonts.display.clone())
        .text_size(px(15.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(quiet_ink(theme))
        .child(crate::reach::says(text))
}

/// The frame shared by the cards of the conversation.
fn answer_card(theme: &KinoTheme) -> Div {
    crate::cinema::slab(crate::cinema::SlabTone::Shade, theme)
        .w_full()
        .px(px(14.0))
        .py(px(12.0))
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
                .child(crate::reach::says(item.summary.clone())),
        )
        .when_some(item.note_text.clone(), |d, text| {
            d.child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.fg_mid)
                    .child(crate::reach::says(format!("\u{201c}{text}\u{201d}"))),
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
                .child(crate::reach::says(need.ask.clone())),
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
                .bg(crate::cinema::soft_fill(theme))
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

/// What the empty composer asks, in the words of what goes on.
fn composer_hint(state: &AppState, on_frame: bool, steered: Option<&str>) -> String {
    if let Some(role) = steered {
        return format!("What should {role} do?");
    }
    if crate::swarm_sheet::active_swarm_count(state) > 0 {
        return "What should the team change?".to_string();
    }
    if state.swarm_mode {
        return "What should the team make?".to_string();
    }
    if state.decision.is_some() || state.open_render_failed().is_some() {
        return "Or tell me something else".to_string();
    }
    if state.voice.active_render.is_some() {
        return "What should change next?".to_string();
    }
    if on_frame {
        return format!(
            "What should change at {}?",
            format_moment(state.playhead_secs)
        );
    }
    "What should change?".to_string()
}

/// How long the note box takes to make room for a second way to send.
const COMPOSER_SWAP: std::time::Duration = std::time::Duration::from_millis(480);

/// Between the edge of the note box and its row of buttons.
const COMPOSER_ROW_PAD: f32 = 8.0;

/// "Ask" or "Auto", beside the agent it is about. A click switches. Where the row has no room its
/// width eases away, and "/auto" and "/ask" still do the same.
fn render_mode_button<F>(
    mode: kino_schema::ApprovalMode,
    shown: bool,
    theme: &KinoTheme,
    on_event: F,
) -> impl IntoElement
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + 'static,
{
    use kino_schema::ApprovalMode;
    if shown {
        crate::ui_rules::claim_control(
            crate::ui_rules::ControlRole::ApprovalMode,
            "chat-approval-mode",
        );
    }
    let (other, light, spoken) = match mode {
        ApprovalMode::Ask => (
            ApprovalMode::Auto,
            0.0,
            "kino asks before big steps. Switch to Auto",
        ),
        ApprovalMode::Auto => (
            ApprovalMode::Ask,
            0.9,
            "kino asks less often. Switch to Ask",
        ),
    };
    let button = crate::cinema::button("chat-approval-mode", approval_mode_name(mode), theme)
        .size(ButtonSize::Small)
        .width(52.0)
        .lit(light)
        .spoken(spoken)
        .on_click(move |_, window, cx| {
            on_event(DrawerEvent::SwitchApprovalMode(other), window, cx);
        });
    // The same clock as the agent's name and Queue, so the row never gets wider than its box.
    crate::motion::tween_on("chat-mode-room", shown, move |t| {
        let room = (div().pl(px(6.0)).opacity(t))
            .debug_selector(|| "chat-mode".into())
            .child(button);
        div().when(t > 0.0, |el| {
            el.child(crate::motion::ease_size(
                "mode-width",
                crate::motion::SizeAxis::Width,
                t,
                room,
            ))
        })
    })
    .duration(COMPOSER_SWAP)
}

/// The note box: the words on top; under them the agent, the tools, the moment the note is about,
/// and Send. What is attached to the note stands over its words.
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
    let ink = crate::cinema::ink(theme);

    let on_model_pop = on_event.clone();
    let model_popover =
        crate::model_switch::render_model_popover(state, theme, fonts, width, move |ev, w, cx| {
            on_model_pop(DrawerEvent::ModelSwitch(ev), w, cx);
        });
    let browser = input
        .tools
        .cloned()
        .unwrap_or_else(|| BrowserView::at_rest(state));
    let any_working = state.voice.working || state.crew.iter().any(|c| c.working);
    // Queue and Steer take the room of the agent's name. A command runs at once: it has one way.
    let two_ways = any_working && !input.composer_text.trim().is_empty() && input.slash.is_none();

    // The moment the note is about: a stretch, a spot on the picture, or the frame shown.
    let frame_label = match state.pointed_range {
        Some((start, end)) if input.comment_on_frame => crate::timeline::range_label(start, end),
        _ if input.comment_on_frame && state.pointed_spot.is_some() => {
            format!("Pinned {}", format_moment(state.playhead_secs))
        }
        _ => format_moment(state.playhead_secs),
    };
    let on_model = on_event.clone();
    let on_tools = on_event.clone();
    let on_comment = on_event.clone();
    // A narrow panel shows the agent's mark, and the mode steps aside for a longer row.
    let room = width - 2.0 * (COMPOSER_INSET + COMPOSER_ROW_PAD);
    let long_moment =
        input.comment_on_frame && (state.pointed_range.is_some() || state.pointed_spot.is_some());
    let mode_shown = room >= 330.0 || !(two_ways || long_moment);
    let left = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .child(crate::model_switch::render_agent_button(
                    state,
                    theme,
                    two_ways || room < 320.0,
                    move |ev, w, cx| on_model(DrawerEvent::ModelSwitch(ev), w, cx),
                ))
                .child(render_mode_button(
                    state.approval_mode,
                    mode_shown,
                    theme,
                    on_event.clone(),
                )),
        )
        .child(
            crate::cinema::button("chat-add-tool", "+", theme)
                .size(ButtonSize::Small)
                .width(34.0)
                .spoken("Add a tool")
                .lit(if state.tools_open { 0.9 } else { 0.0 })
                .on_click(move |_, window, cx| on_tools(DrawerEvent::ToggleTools, window, cx)),
        )
        .child(
            crate::cinema::button("chat-comment-frame", frame_label, theme)
                .size(ButtonSize::Small)
                .spoken(if input.comment_on_frame {
                    "The note is about this moment"
                } else {
                    "Make the note about this moment"
                })
                .lit(if input.comment_on_frame { 0.9 } else { 0.0 })
                .on_click(move |_, window, cx| {
                    on_comment(DrawerEvent::ToggleCommentOnFrame, window, cx);
                }),
        );
    // While an agent works a note can wait or go at once: Queue slides in beside the button that
    // sends, whose word changes.
    let send = |id: &'static str, label: &'static str, spoken: &'static str, event: DrawerEvent| {
        let on_send = on_event.clone();
        crate::cinema::button(id, label, theme)
            .size(ButtonSize::Small)
            .spoken(spoken)
            .on_click(move |_, window, cx| on_send(event.clone(), window, cx))
    };
    let queue = send(
        "chat-queue",
        "Queue",
        "Queue for after this turn",
        DrawerEvent::QueueChat,
    );
    let (label, spoken, event) = if two_ways {
        ("Steer", "Steer agent now", DrawerEvent::SteerChat)
    } else {
        ("Send", "Send", DrawerEvent::SendChat)
    };
    let empty = input.composer_text.trim().is_empty() && state.note_files.is_empty();
    let right = div()
        .flex()
        .flex_row()
        .items_center()
        .child(
            // The same clock as the agent's name, so the row never gets wider than its box.
            crate::motion::tween_on("chat-queue-room", two_ways, move |t| {
                let room = div()
                    .pr(px(6.0))
                    .opacity(((t - 0.4) / 0.6).clamp(0.0, 1.0))
                    .child(queue);
                div().when(t > 0.0, |el| {
                    el.child(crate::motion::ease_size(
                        "queue-width",
                        crate::motion::SizeAxis::Width,
                        t,
                        room,
                    ))
                })
            })
            .duration(COMPOSER_SWAP),
        )
        .child(send("chat-send", label, spoken, event).lit(if empty { 0.0 } else { 0.7 }));

    // What is attached to the note: who it is for, the picked clips, the tools.
    let steered = (crate::swarm_sheet::active_swarm_count(state) > 0)
        .then(|| crate::swarm_sheet::active_steer_target_label(state))
        .flatten();
    let removable = |id: SharedString, label: String, spoken: String, event: DrawerEvent| {
        let on_remove = on_event.clone();
        note_chip(0, theme, fonts)
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(spoken)
            .tab_index(0)
            .relative()
            .max_w_full()
            .cursor_pointer()
            .focus_visible(|s| s.underline())
            .child(crate::components::control_wash(10.0, false, theme))
            .on_click(move |_, window, cx| on_remove(event.clone(), window, cx))
            .child(div().min_w(px(0.0)).truncate().child(label))
            .child("x")
    };
    let target_chip = steered.as_ref().map(|role| {
        removable(
            "chat-swarm-target-chip".into(),
            format!("To {role}"),
            format!("Clear steer target {role}"),
            DrawerEvent::Swarm(crate::swarm_sheet::SwarmEvent::SetSteerTarget(None)),
        )
    });
    let pointed_chip = (!state.pointed_items.is_empty()).then(|| {
        let name = state.pointed_items[0].name.trim();
        let label = match state.pointed_items.len() {
            1 if !name.is_empty() => name.to_string(),
            n => format!("{n} selected"),
        };
        removable(
            "chat-pointed-items-chip".into(),
            label,
            "Clear selected timeline items".to_string(),
            DrawerEvent::ClearPointedItems,
        )
    });
    let tool_chips = (!state.chat_tools.is_empty())
        .then(|| render_tool_chips(&state.chat_tools, theme, fonts, on_event.clone()));
    let file_chips: Vec<_> = state
        .note_files
        .iter()
        .enumerate()
        .map(|(index, file)| {
            removable(
                SharedString::from(format!("chat-file-{index}")),
                file.name.clone(),
                format!("Take {} off the note", file.name),
                DrawerEvent::RemoveNoteFile(index),
            )
        })
        .collect();
    let attached = (target_chip.is_some()
        || pointed_chip.is_some()
        || tool_chips.is_some()
        || !file_chips.is_empty())
    .then(|| {
        div()
            .w_full()
            .px(px(8.0))
            .pt(px(8.0))
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .children(target_chip)
            .children(pointed_chip)
            .children(file_chips)
            .children(tool_chips)
    });

    // The field is known by its hint, so a hint that names the time stays out while there are
    // words: the caret would jump to the end each second of a playing video.
    let hint = if input.composer_text.is_empty() {
        composer_hint(state, input.comment_on_frame, steered.as_deref())
    } else {
        "Your note".to_string()
    };
    let hint_ink = ink;
    let on_focus = on_event.clone();
    let words = div()
        .id("chat-composer-input")
        .w_full()
        .min_h(px(54.0))
        .max_h(px(150.0))
        .overflow_y_scroll()
        .px(px(16.0))
        .pt(px(14.0))
        .pb(px(6.0))
        .text_size(px(15.0))
        .cursor_text()
        .on_click(move |_, window, cx| on_focus(DrawerEvent::FocusComposer, window, cx))
        .child(render_editable_multiline(
            input.composer_text,
            &hint,
            input.composer_focused,
            hint_ink,
            ink,
            theme,
        ));

    div()
        .relative()
        .w_full()
        .flex_shrink_0()
        .px(px(COMPOSER_INSET))
        .pt(px(8.0))
        .pb(px(COMPOSER_INSET))
        .flex()
        .flex_col()
        .children(model_popover)
        .child(render_tool_browser(
            browser,
            COMPOSER_INSET,
            theme,
            fonts,
            on_event.clone(),
        ))
        .children(render_queued_strip(
            &state.queued_messages,
            any_working,
            theme,
            fonts,
            on_event.clone(),
        ))
        // The commands behind "/" hang over the note box, from where it starts.
        .child(
            div()
                .relative()
                .w_full()
                .h(px(0.0))
                .child(render_slash_menu(
                    input.slash.cloned(),
                    width - 2.0 * COMPOSER_INSET,
                    theme,
                    on_event,
                )),
        )
        .child(
            crate::cinema::slab(crate::cinema::SlabTone::Shade, theme)
                .relative()
                .child(crate::motion::remember_place(NOTE_BOX_PLACE))
                .w_full()
                .min_h(px(104.0))
                .flex()
                .flex_col()
                .justify_between()
                .children(attached)
                .child(words)
                .child(
                    div()
                        .w_full()
                        .px(px(COMPOSER_ROW_PAD))
                        .pb(px(8.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(left)
                        .child(right),
                ),
        )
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
                Some(t) => format!("[{}] {}", format_moment(t), without_addresses(&item.text)),
                None => without_addresses(&item.text).into_owned(),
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
                            crate::cinema::button(
                                SharedString::from(format!("queued-send-{}", item.id)),
                                send_label,
                                theme,
                            )
                            .size(ButtonSize::Small)
                            .spoken(if any_working {
                                "Steer agent with this queued prompt now"
                            } else {
                                "Send this queued prompt now"
                            })
                            .on_click(move |_, window, cx| {
                                on_send_now(
                                    DrawerEvent::SendQueuedNow(send_id.clone()),
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .child(
                            crate::cinema::button(
                                SharedString::from(format!("queued-remove-{}", item.id)),
                                "Remove",
                                theme,
                            )
                            .size(ButtonSize::Small)
                            .spoken("Remove queued prompt")
                            .on_click(move |_, window, cx| {
                                on_remove(DrawerEvent::RemoveQueued(remove_id.clone()), window, cx);
                            }),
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

/// Space at each side of the chat box.
pub(crate) const COMPOSER_INSET: f32 = Geometry::PANEL_PAD;

// ============================================================================
// Inline Activity Sections (Studying references, Turn history)
// ============================================================================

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
    let was_open = edits_history_open(state);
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

        // A turn that only looked at the video is not counted as an edit.
        let edits = edits_toggle(&state).map(|(count, _)| count);
        let mut looked = state.activity_turns[0].clone();
        (looked.after_rev, looked.calls) = (0, Vec::new());
        looked.id = "looked".to_string();
        looked.looked = vec![InspectedFrame {
            label: "Intro".to_string(),
            time_secs: 1.0,
            note: String::new(),
            scene_id: String::new(),
        }];
        state.activity_turns.insert(0, looked);
        assert!(edits.is_some() && edits_toggle(&state).map(|(count, _)| count) == edits);
        // "/seen" opens it all the same, also in a video without any edit.
        let mut only_looked = state.clone();
        only_looked.activity_turns.truncate(1);
        assert!(open_looked_frames(&mut only_looked) && edits_history_open(&only_looked));
        assert_eq!(history_turns(&only_looked).count(), 1);
        only_looked.activity_turns.clear();
        assert!(!open_looked_frames(&mut only_looked));
        // "/references" shows the feed's top, also while the feed still follows a new message.
        CHAT_SCROLL.with(|scroll| scroll.set_offset(gpui::point(px(0.0), px(-900.0))));
        CHAT_FOLLOW_FRAMES.with(|frames| frames.set(2));
        show_feed_top();
        assert_eq!(CHAT_SCROLL.with(|scroll| scroll.offset().y), px(0.0));
        assert_eq!(CHAT_FOLLOW_FRAMES.with(|frames| frames.get()), 0);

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
