//! Slash commands in the chat's note box, and the commands that show or switch something in the
//! chat. What a slash finds and how the list looks is in `slash_menu.rs`.

use gpui::Context;
use kino_schema::ApprovalMode;

use super::{KinoWorkspaceView, film};
use crate::drawer;
use crate::input::ActiveTextField;
use crate::live_bridge::UiCommand;
use crate::slash_menu::{
    SlashCursor, SlashEnter, SlashRow, SlashView, completed, slash_enter, slash_rows,
};
use crate::state::{AppScreen, DrawerTab, OverlayState, StageMode};

impl KinoWorkspaceView {
    /// The rows of the open list; none while it is closed.
    fn open_slash_rows(&self) -> Vec<SlashRow> {
        let in_note = self.active_field == ActiveTextField::ChatComposer
            && self.video_on_screen()
            && self.state.overlay == OverlayState::None
            // One menu of the note box at a time.
            && !self.state.tools_open
            && !self.state.model_switch_open
            && !film::film_grown(&self.state);
        if !in_note || self.slash_cursor.is_closed(&self.chat_draft) {
            return Vec::new();
        }
        slash_rows(&self.state, &self.chat_draft)
    }

    pub(super) fn slash_view(&self) -> Option<SlashView> {
        let rows = self.open_slash_rows();
        (!rows.is_empty()).then(|| SlashView {
            rows,
            lit: self.slash_cursor.lit(&self.chat_draft),
            scroll: self.slash_scroll.clone(),
        })
    }

    /// New words in the note: the list opens again at its top, and a slash closes the agent menu.
    pub(super) fn note_words_changed(&mut self) {
        self.slash_cursor = SlashCursor::default();
        self.slash_scroll.scroll_to_item(0);
        if !slash_rows(&self.state, &self.chat_draft).is_empty() {
            self.state.model_switch_open = false;
        }
    }

    /// A plain key while the note has the caret. `true` when the open list took it.
    pub(super) fn slash_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let rows = self.open_slash_rows();
        let step = match key {
            // One row: the arrows still move the caret.
            "up" if rows.len() > 1 => -1,
            "down" if rows.len() > 1 => 1,
            "enter" | "return" if !rows.is_empty() => return self.run_slash_draft(cx),
            "tab" if !rows.is_empty() => {
                let lit = self.slash_cursor.lit(&self.chat_draft).min(rows.len() - 1);
                self.chat_draft = completed(&rows[lit]);
                self.note_words_changed();
                return true;
            }
            _ => return false,
        };
        let draft = &self.chat_draft;
        self.slash_cursor.step(draft, step, rows.len());
        self.slash_scroll
            .scroll_to_item(self.slash_cursor.lit(draft));
        true
    }

    /// Closes the list and leaves the words. `false` when it was not open.
    pub(super) fn close_slash_menu(&mut self) -> bool {
        let open = !self.open_slash_rows().is_empty();
        if open {
            self.slash_cursor.close(&self.chat_draft);
        }
        open
    }

    /// Runs the note as a command if it is one: the lit row of the open list, or a command typed
    /// in full. `false` when it is a note for the agent.
    pub(super) fn run_slash_draft(&mut self, cx: &mut Context<Self>) -> bool {
        let open = !self.open_slash_rows().is_empty();
        let lit = open.then(|| self.slash_cursor.lit(&self.chat_draft));
        self.do_slash(slash_enter(&self.state, &self.chat_draft, lit), cx)
    }

    /// As `run_slash_draft`, for Cmd+Enter: half a command goes to the agent, as typed.
    pub(super) fn run_whole_slash_draft(&mut self, cx: &mut Context<Self>) -> bool {
        self.do_slash(slash_enter(&self.state, &self.chat_draft, None), cx)
    }

    fn do_slash(&mut self, enter: SlashEnter, cx: &mut Context<Self>) -> bool {
        match enter {
            SlashEnter::Note => return false,
            SlashEnter::Run(command) => self.run_slash_command(&command, cx),
            SlashEnter::Say(why) => {
                self.chat_draft.clear();
                self.state.status_flash = Some(why.to_string());
            }
        }
        true
    }

    /// Runs one command and empties the note. The tools and clips added to the note stay.
    pub(super) fn run_slash_command(&mut self, command: &str, cx: &mut Context<Self>) {
        self.chat_draft.clear();
        self.run_palette_command(command, cx);
        // Another page or a dialog took over: its keys are not for the note.
        let left = !self.video_on_screen() || self.state.overlay != OverlayState::None;
        if left && self.active_field == ActiveTextField::ChatComposer {
            self.active_field = ActiveTextField::None;
            crate::input::focus_changed(ActiveTextField::None);
        }
    }

    // --- Commands ---

    /// Ask or Auto: whether kino goes on by itself. The button beside the agent and "/auto" and
    /// "/ask" all come here.
    pub(super) fn switch_approval_mode(&mut self, mode: ApprovalMode) {
        if self.state.approval_mode == mode {
            self.say(match mode {
                ApprovalMode::Ask => "Ask is already on.",
                ApprovalMode::Auto => "Auto is already on.",
            });
            return;
        }
        // Nobody would save it, and no agent would hear of it.
        if self.engine_off() {
            return;
        }
        self.state.approval_mode = mode;
        // The project on screen at the click: Auto lets go on what waits there, and nowhere else.
        let shown = self.state.project.id.clone();
        self.send_bridge_cmd(UiCommand::SetApprovalMode {
            mode,
            project_id: (self.video_on_screen() && !shown.is_empty()).then_some(shown),
        });
        self.say(match mode {
            ApprovalMode::Ask => "Ask is on. kino asks before big steps.",
            ApprovalMode::Auto => {
                "Auto is on. kino still asks before sharing, deleting a video or replacing a file."
            }
        });
    }

    fn say(&mut self, words: &str) {
        self.state.status_flash = Some(words.to_string());
    }

    /// Opens the panel on the conversation, without its filters.
    fn open_chat_panel(&mut self, cx: &mut Context<Self>) {
        self.state.screen = AppScreen::YourVideo;
        self.state.drawer_open = true;
        self.state.drawer_idle_rail = false;
        self.state.drawer_tab = DrawerTab::Chat;
        self.state.chat_notes_only = false;
        if drawer::edits_history_open(&self.state) {
            drawer::toggle_edits_history(&mut self.state);
        }
        self.sync_ambient_player(cx);
    }

    pub(super) fn show_chat(&mut self, cx: &mut Context<Self>) {
        let already = self.video_on_screen()
            && self.state.stage_mode == StageMode::Live
            && self.state.drawer_open
            && !self.state.drawer_idle_rail
            && !self.state.chat_notes_only
            && !drawer::edits_history_open(&self.state)
            && self.active_field == ActiveTextField::ChatComposer;
        if already {
            self.say("This is the chat.");
        }
        self.state.stage_mode = StageMode::Live;
        self.open_chat_panel(cx);
        self.active_field = ActiveTextField::ChatComposer;
        self.pending_focus_window = true;
    }

    /// The agent's edits in the chat's place. Says so when there are none.
    pub(super) fn show_edits(&mut self, cx: &mut Context<Self>) {
        self.open_chat_panel(cx);
        if drawer::edit_count(&self.state) == 0 {
            self.say("The agent has made no edits yet.");
        } else {
            drawer::toggle_edits_history(&mut self.state);
        }
    }

    /// Every tool call of the agent, in the edit history.
    pub(super) fn show_transcript(&mut self, cx: &mut Context<Self>) {
        if drawer::edit_count(&self.state) > 0 {
            self.state.activity_raw_calls = true;
        }
        self.show_edits(cx);
    }

    /// The frames the agent looked at last, also when it changed nothing. Says so when it has
    /// looked at none.
    pub(super) fn show_looked_frames(&mut self, cx: &mut Context<Self>) {
        self.open_chat_panel(cx);
        if drawer::open_looked_frames(&mut self.state) {
            drawer::show_feed_top();
        } else {
            self.say("The agent has not looked at any frames yet.");
        }
    }

    /// What the agent studies stands at the top of the conversation.
    pub(super) fn show_references(&mut self, cx: &mut Context<Self>) {
        self.open_chat_panel(cx);
        if self.state.studying.is_empty() {
            self.say("This video has no saved references.");
        } else {
            drawer::show_feed_top();
        }
    }

    /// How many problems the check found in the video, and the first one.
    pub(super) fn say_checks(&mut self) {
        let first = (self.state.checks.iter().flatten())
            .find(|check| check.severity != crate::state::CheckSeverity::Ok)
            .map(|check| check.title.clone());
        let words = match (self.state.open_check_count(), first) {
            (None, _) => "kino is still checking the video.".to_string(),
            (Some(1), Some(first)) => format!("1 thing to fix: {first}"),
            (Some(n), Some(first)) => format!("{n} things to fix. The first: {first}"),
            _ => "No problems found.".to_string(),
        };
        self.state.status_flash = Some(words);
    }
}
