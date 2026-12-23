//! The commands behind "/" in the chat's note box: what a typed slash finds, what Enter does with
//! it, and the list over the note box. The commands themselves are the command palette's
//! (`overlays::palette_commands`), run by the shell's `run_palette_command`.

use gpui::{
    Anchor, App, FontWeight, Role, ScrollHandle, SharedString, Window, anchored, deferred, div,
    point, prelude::*, px,
};

use kino_schema::ApprovalMode;

use crate::drawer::DrawerEvent;
use crate::motion::{MotionSpec, lerp, place_on_screen, presence_keep, tween, tween_on};
use crate::overlays::{
    PALETTE_PICK, PaletteCommand, hold_note, overlay_glass_sheet, palette_commands, picked_fill,
    sheet_fill,
};
use crate::reach::Reach;
use crate::state::AppState;
use crate::theme::KinoTheme;

/// Where the note box was drawn, for `place_on_screen`.
pub(crate) const NOTE_BOX_PLACE: &str = "chat-note-box";

const ROW_H: f32 = 48.0;
const ROW_GAP: f32 = 2.0;
const PAD: f32 = 6.0;
/// Between the list and the note box.
const OVER_BOX: f32 = 8.0;
/// Six rows and the top half of the seventh's word, which shows that the list scrolls.
const MAX_H: f32 = 328.0;
/// Kept free over the list, for the window's own buttons.
const TOP_ROOM: f32 = 48.0;

// ---------------------------------------------------------------------------
// What is typed
// ---------------------------------------------------------------------------

/// One command the typed words found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashRow {
    pub id: &'static str,
    /// What is typed after the slash.
    pub word: &'static str,
    pub hint: &'static str,
    /// What `run_palette_command` gets: the id, or "hold" with a note after it.
    pub run: String,
}

/// What Enter does with the note box's words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlashEnter {
    /// They are a note for the agent, sent as they are.
    Note,
    /// A command, in the words `run_palette_command` takes.
    Run(String),
    /// A command that cannot do anything now, and why.
    Say(&'static str),
}

/// The one word that is typed for a command: its name, or its short id when the name is more
/// than one word ("/safe" for "safe area").
pub fn typed_word(command: &PaletteCommand) -> &'static str {
    if command.words.contains(' ') {
        command.id
    } else {
        command.words
    }
}

/// The words after the slash, in small letters. `None` when the note is not a slash command: the
/// slash has to be its first letter, with something other than a space after it.
fn slash_query(draft: &str) -> Option<String> {
    let typed = draft.strip_prefix('/')?;
    if typed.starts_with(char::is_whitespace) || typed.contains('\n') {
        return None;
    }
    Some(typed.trim_end().to_ascii_lowercase())
}

/// Every name a command is found by, the one that is typed first. "/export" is a render too.
fn names(command: &PaletteCommand) -> impl Iterator<Item = &'static str> {
    let second = (command.id == "render").then_some("export");
    [typed_word(command), command.words]
        .into_iter()
        .chain(second)
}

/// How well a command fits, the best lowest: 0 a name starts with the typed words, 1 a later word
/// of its name does, 2 a word of its description does. With it the length of the name that fits:
/// a shorter one is closer to what is typed.
fn match_rank(command: &PaletteCommand, query: &str) -> Option<(u8, usize)> {
    let starts = |word: &&str| word.to_ascii_lowercase().starts_with(query);
    let word = typed_word(command);
    let mut hint = command.hint.split(|c: char| !c.is_alphanumeric());
    if let Some(name) = names(command).find(starts) {
        Some((0, name.len()))
    } else if command.words.split(' ').any(|part| starts(&part)) {
        Some((1, word.len()))
    } else if hint.any(|part| starts(&part)) {
        Some((2, word.len()))
    } else {
        None
    }
}

/// The commands "/" shows first, before a letter is typed. The mode is the one that is off.
fn first_commands(state: &AppState) -> [&'static str; 6] {
    let other_mode = match state.approval_mode {
        ApprovalMode::Ask => "auto",
        ApprovalMode::Auto => "ask",
    };
    ["render", "draft", other_mode, "hold", "rewind", "tools"]
}

/// The commands the note box's words find, best first. Empty when the words are a normal note.
pub fn slash_rows(state: &AppState, draft: &str) -> Vec<SlashRow> {
    let Some(query) = slash_query(draft) else {
        return Vec::new();
    };
    // "/hold keep the logo": the words after it go with the hold.
    if let Some(note) = hold_note(&draft[1..]) {
        return vec![SlashRow {
            id: "hold",
            word: "hold",
            hint: "Pause agent edits and leave this note",
            run: format!("hold {note}"),
        }];
    }
    let first = first_commands(state);
    let mut found: Vec<((u8, usize), SlashRow)> = palette_commands(state)
        .iter()
        // The person is in the chat: "/chat" is found by its name only.
        .filter(|command| !query.is_empty() || command.id != "chat")
        .filter_map(|command| {
            let rank = if query.is_empty() {
                let place = first.iter().position(|id| *id == command.id);
                (0, place.unwrap_or(first.len()))
            } else {
                match_rank(command, &query)?
            };
            let row = SlashRow {
                id: command.id,
                word: typed_word(command),
                hint: command.hint,
                run: command.id.to_string(),
            };
            Some((rank, row))
        })
        .collect();
    // Commands that fit as well keep the palette's order.
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, row)| row).collect()
}

/// What Enter does. `lit` is the row with the light on it while the list is open; with the list
/// closed only a command typed in full runs.
pub fn slash_enter(state: &AppState, draft: &str, lit: Option<usize>) -> SlashEnter {
    let Some(query) = slash_query(draft) else {
        return SlashEnter::Note;
    };
    let rows = slash_rows(state, draft);
    if let Some(row) = lit.and_then(|lit| rows.get(lit)) {
        return SlashEnter::Run(row.run.clone());
    }
    // A hold with a note after it is typed in full.
    if let Some(note) = hold_note(&draft[1..]) {
        return SlashEnter::Run(format!("hold {note}"));
    }
    let in_full = palette_commands(state)
        .into_iter()
        .find(|command| names(command).any(|name| name == query));
    match in_full {
        Some(command) => SlashEnter::Run(command.id.to_string()),
        None if query == "hold" => SlashEnter::Say("Agent edits are on hold. Type /release."),
        None if query == "release" => SlashEnter::Say("Agent edits are not on hold."),
        None => SlashEnter::Note,
    }
}

/// What Tab makes of the note: the row's command in full. A hold gets a space, for its note.
pub fn completed(row: &SlashRow) -> String {
    if row.word == "hold" {
        "/hold ".to_string()
    } else {
        format!("/{}", row.word)
    }
}

/// Which row has the light, and whether Escape closed the list. Both belong to the words they
/// were set for, so one more letter puts the light on the first row and opens the list again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlashCursor {
    draft: String,
    lit: usize,
    closed: bool,
}

impl SlashCursor {
    pub fn lit(&self, draft: &str) -> usize {
        if self.draft == draft { self.lit } else { 0 }
    }

    pub fn is_closed(&self, draft: &str) -> bool {
        self.closed && self.draft == draft
    }

    /// Moves the light `by` rows among `count`, around the ends.
    pub fn step(&mut self, draft: &str, by: isize, count: usize) {
        let from = self.lit(draft) as isize;
        *self = Self {
            draft: draft.to_string(),
            lit: (from + by).rem_euclid(count.max(1) as isize) as usize,
            closed: false,
        };
    }

    pub fn close(&mut self, draft: &str) {
        *self = Self {
            draft: draft.to_string(),
            lit: 0,
            closed: true,
        };
    }
}

// ---------------------------------------------------------------------------
// The list
// ---------------------------------------------------------------------------

/// The open list, as it is drawn.
#[derive(Clone, Debug)]
pub struct SlashView {
    pub rows: Vec<SlashRow>,
    pub lit: usize,
    pub scroll: ScrollHandle,
}

impl SlashView {
    /// What a screen reader says when the list opens, gets shorter or its light moves. The typing
    /// stays in the note box, so nothing else tells about the list.
    pub(crate) fn spoken(&self) -> String {
        let lit = self.lit.min(self.rows.len().saturating_sub(1));
        let Some(row) = self.rows.get(lit) else {
            return String::new();
        };
        let (at, count) = (lit + 1, self.rows.len());
        let commands = if count == 1 { "command" } else { "commands" };
        format!("{}. {}. {at} of {count} {commands}", row.word, row.hint)
    }
}

/// How high the list may be: it never reaches the top of the window.
fn list_height(rows: usize, note_box_top: Option<f32>) -> f32 {
    let all = rows as f32 * (ROW_H + ROW_GAP) - ROW_GAP + 2.0 * PAD;
    let two = 2.0 * ROW_H + ROW_GAP + 2.0 * PAD;
    let room = note_box_top.map_or(MAX_H, |top| top - OVER_BOX - TOP_ROOM);
    all.min(room.clamp(two, MAX_H))
}

/// The list of commands over the note box. It goes in a `relative` parent that starts where the
/// note box does, and draws over what is above it. `None` lets it leave.
pub(crate) fn render_slash_menu<F>(
    view: Option<SlashView>,
    width: f32,
    theme: &KinoTheme,
    on_event: F,
) -> impl IntoElement
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let theme = *theme;
    presence_keep("slash-menu", view, move |view, t| {
        let top = place_on_screen(NOTE_BOX_PLACE).map(|place| f32::from(place.origin.y));
        let height = list_height(view.rows.len(), top);
        let rise = lerp(MotionSpec::ITEM_RISE_PX, 0.0, t);
        div().absolute().top_0().left_0().child(
            deferred(
                anchored()
                    .anchor(Anchor::BottomLeft)
                    .offset(point(px(0.0), px(rise - OVER_BOX)))
                    .snap_to_window_with_margin(px(8.0))
                    // Fewer rows after one more letter: the list eases to its new height.
                    .child(tween("slash-height", height, move |height| {
                        slash_sheet(&view, width, height, &theme, on_event).opacity(t)
                    })),
            )
            .with_priority(1),
        )
    })
}

fn slash_sheet<F>(
    view: &SlashView,
    width: f32,
    height: f32,
    theme: &KinoTheme,
    on_event: F,
) -> gpui::Stateful<gpui::Div>
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut rows = div()
        .id("slash-rows")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&view.scroll)
        .flex()
        .flex_col()
        .gap(px(ROW_GAP));
    for (at, row) in view.rows.iter().enumerate() {
        let place = (at + 1, view.rows.len());
        rows = rows.child(slash_row(
            row,
            place,
            at == view.lit,
            theme,
            on_event.clone(),
        ));
    }
    overlay_glass_sheet(theme, 16.0, 0.0)
        // It lies on the conversation: none of its words may show through.
        .bg(sheet_fill(theme).alpha(1.0))
        .id("slash-menu-sheet")
        .role(Role::ListBox)
        .aria_label("Commands")
        .w(px(width))
        .h(px(height))
        // Around the scrolled rows, so the last one keeps its distance from the edge too.
        .p(px(PAD))
        .occlude()
        .on_mouse_down_out(move |press, window, cx| {
            // A press on the note box goes on with the words: its Send runs the lit command.
            let on_box = place_on_screen(NOTE_BOX_PLACE)
                .is_some_and(|place| place.contains(&press.position));
            if !on_box {
                on_event(DrawerEvent::CloseSlashMenu, window, cx);
            }
        })
        .child(rows)
}

fn slash_row<F>(
    row: &SlashRow,
    (at, count): (usize, usize),
    lit: bool,
    theme: &KinoTheme,
    on_event: F,
) -> impl IntoElement
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + 'static,
{
    let (theme, row) = (*theme, row.clone());
    tween_on(
        SharedString::from(format!("slash-lit-{}", row.id)),
        lit,
        move |t| {
            let run = row.run.clone();
            div()
                .id(SharedString::from(format!("slash-row-{}", row.id)))
                .control(
                    Role::ListBoxOption,
                    format!("{}. {}", row.word, row.hint),
                    &theme,
                )
                .aria_selected(lit)
                .aria_position_in_set(at)
                .aria_size_of_set(count)
                .relative()
                .w_full()
                .h(px(ROW_H))
                .flex_shrink_0()
                .px(px(10.0))
                .py(px(5.0))
                .rounded(px(10.0))
                .flex()
                .flex_col()
                .cursor_pointer()
                .bg(picked_fill(&theme, t))
                .on_click(move |_, window, cx| {
                    on_event(DrawerEvent::RunSlashCommand(run.clone()), window, cx);
                })
                .children((!lit).then(|| crate::components::control_wash(10.0, false, &theme)))
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(15.0))
                        .line_height(px(20.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(row.word),
                )
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(14.0))
                        .line_height(px(18.0))
                        .child(row.hint),
                )
        },
    )
    .duration(PALETTE_PICK)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(state: &AppState, draft: &str) -> Vec<&'static str> {
        slash_rows(state, draft)
            .iter()
            .map(|row| row.word)
            .collect()
    }

    #[test]
    fn a_slash_finds_commands_by_name_first() {
        let state = AppState::demo_populated();
        // The slash alone lists what is used most first, then every other command but "chat", in
        // the palette's order, each as one word.
        let all = slash_rows(&state, "/");
        assert_eq!(all.len(), palette_commands(&state).len() - 1);
        let first = ["render", "draft", "auto", "hold", "rewind", "tools"];
        assert_eq!(&words(&state, "/")[..7], [&first[..], &["notes"]].concat());
        assert!(!all.iter().any(|row| row.id == "chat"));
        assert_eq!(words(&state, "/chat")[0], "chat");
        let mut in_auto = state.clone();
        in_auto.approval_mode = ApprovalMode::Auto;
        assert_eq!(words(&in_auto, "/")[2], "ask");
        for (at, row) in all.iter().enumerate() {
            assert!(!row.word.contains(' '), "{} is not one word", row.word);
            assert!(!all[..at].iter().any(|other| other.word == row.word));
            // Typed in full it is the first one, so Enter runs what the person typed.
            assert_eq!(words(&state, &format!("/{}", row.word))[0], row.word);
        }

        // Names that start with the letters, the shorter first; then the other matches.
        let found = words(&state, "/re");
        assert_eq!(&found[..3], ["render", "rewind", "references"]);
        assert!(found[3..].contains(&"cancel"), "{found:?}");
        assert_eq!(words(&state, "/REN")[0], "render");
        // "Export" is a second name of the render, not only a word of the draft.
        assert_eq!(&words(&state, "/export")[..2], ["render", "draft"]);
        assert_eq!(
            slash_enter(&state, "/export", None),
            SlashEnter::Run("render".to_string())
        );
        // The whole name works too, for the commands that are typed as one word of it.
        assert_eq!(words(&state, "/safe ar"), ["safe"]);
        assert_eq!(words(&state, "/au")[0], "auto");
        assert_eq!(words(&state, "/ask")[0], "ask");
    }

    #[test]
    fn words_that_are_no_command_stay_a_note() {
        let state = AppState::demo_populated();
        for note in [
            "",
            "render",
            " /render",
            "/ render",
            "/foo bar",
            "/render it now",
            "/render\nplease",
            "/Users/me/clip.mp4 use this",
            "//",
        ] {
            assert!(slash_rows(&state, note).is_empty(), "{note:?} opened");
            assert_eq!(
                slash_enter(&state, note, None),
                SlashEnter::Note,
                "{note:?}"
            );
            assert_eq!(slash_enter(&state, note, Some(0)), SlashEnter::Note);
        }
    }

    #[test]
    fn enter_runs_the_lit_row_or_a_command_typed_in_full() {
        let mut state = AppState::demo_populated();
        state.held = false;
        let run = |id: &str| SlashEnter::Run(id.to_string());
        assert_eq!(slash_enter(&state, "/ren", Some(0)), run("render"));
        assert_eq!(slash_enter(&state, "/re", Some(1)), run("rewind"));
        // The list was closed: half a command is a note, a whole one still runs.
        assert_eq!(slash_enter(&state, "/ren", None), SlashEnter::Note);
        assert_eq!(slash_enter(&state, "/render ", None), run("render"));
        assert_eq!(slash_enter(&state, "/cancel render", None), run("cancel"));

        // A screen reader hears the lit row and how many the letters found.
        let mut view = SlashView {
            rows: slash_rows(&state, "/rew"),
            lit: 0,
            scroll: ScrollHandle::new(),
        };
        let rewind = "rewind. Roll back chat and video to an earlier note.";
        assert_eq!(view.spoken(), format!("{rewind} 1 of 1 command"));
        view.rows = slash_rows(&state, "/re");
        view.lit = 1;
        assert!(view.spoken().starts_with(&format!("{rewind} 2 of ")));

        // A hold takes the words after it along.
        let hold = run("hold keep the logo");
        assert_eq!(slash_enter(&state, "/hold keep the logo", None), hold);
        assert_eq!(slash_enter(&state, "/Hold keep the logo", Some(0)), hold);
        assert_eq!(slash_enter(&state, "/hold", None), run("hold"));
        assert!(matches!(
            slash_enter(&state, "/release", None),
            SlashEnter::Say(_)
        ));
        // On hold the command is "release", and "/hold" must not let the agent go on.
        state.held = true;
        assert_eq!(slash_enter(&state, "/release", None), run("hold"));
        assert!(matches!(
            slash_enter(&state, "/hold", Some(0)),
            SlashEnter::Say(_)
        ));
    }

    #[test]
    fn the_light_and_a_closed_list_belong_to_the_typed_words() {
        let mut cursor = SlashCursor::default();
        cursor.step("/re", -1, 5);
        assert_eq!(cursor.lit("/re"), 4);
        cursor.step("/re", 1, 5);
        assert_eq!(cursor.lit("/re"), 0);
        cursor.step("/re", 1, 5);
        assert_eq!(cursor.lit("/ren"), 0, "new words start at the top");
        cursor.close("/re");
        assert!(cursor.is_closed("/re") && !cursor.is_closed("/ren"));
    }

    #[test]
    fn the_list_keeps_clear_of_the_window_top() {
        assert_eq!(list_height(1, None), 60.0);
        assert_eq!(list_height(27, Some(700.0)), MAX_H);
        // The row that is cut off shows part of its word (it starts 5 pt down, 20 pt high).
        let cut = (MAX_H - 2.0 * PAD) % (ROW_H + ROW_GAP);
        assert!((14.0..20.0).contains(&cut), "{cut}");
        assert_eq!(list_height(27, Some(300.0)), 300.0 - OVER_BOX - TOP_ROOM);
        assert!(list_height(27, Some(60.0)) >= 2.0 * ROW_H);
    }
}
