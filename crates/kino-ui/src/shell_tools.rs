//! The tools a person can add to a note: opening and closing them, picking one, and the one clip
//! that plays. They are drawn in `tool_browser.rs`, `home_tools.rs` and `home_cards.rs`.

use gpui::{Context, KeyDownEvent, Window};

use super::KinoWorkspaceView;
use crate::input::ActiveTextField;
use crate::state::{AppScreen, DrawerTab, NewVideoPopover, OverlayState, StageMode};
use crate::tool_browser::{CLIP_REST, CLIP_STEP, ToolClip, find_tool, matching_tools};

impl KinoWorkspaceView {
    /// Opens the tools: Home's own page, or the browser over the chat box.
    pub(super) fn open_tools(&mut self) {
        self.state.overlay = OverlayState::None;
        let on_home = self.state.stage_mode == StageMode::NewVideo;
        self.state.screen = AppScreen::YourVideo;
        if on_home {
            self.close_project_row();
            self.set_new_video_popover(NewVideoPopover::None);
        } else {
            self.state.drawer_open = true;
            self.state.drawer_tab = DrawerTab::Chat;
        }
        self.state.tools_open = true;
        self.state.tool_query.clear();
        self.tool_cursor = None;
        self.tool_hovered = None;
        self.tool_scroll.scroll_to_item(0);
        self.active_field = ActiveTextField::ToolSearch;
        self.pending_focus_window = true;
    }

    /// Closes the tool browser. `to_note` puts the caret back in the note.
    pub(super) fn close_tools(&mut self, to_note: bool) {
        if !self.state.tools_open {
            return;
        }
        self.state.tools_open = false;
        self.tool_cursor = None;
        self.tool_hovered = None;
        if to_note {
            self.active_field = self.note_field();
            self.pending_focus_window = true;
        } else if self.active_field == ActiveTextField::ToolSearch {
            self.active_field = ActiveTextField::None;
        }
    }

    /// The field the tools go with: Home's prompt, or the note on a video.
    pub(super) fn note_field(&self) -> ActiveTextField {
        if self.state.stage_mode == StageMode::NewVideo {
            ActiveTextField::NewVideoPrompt
        } else {
            ActiveTextField::ChatComposer
        }
    }

    /// The pointer came onto a tool's card, or left it.
    pub(super) fn hover_tool(&mut self, id: &'static str, over: bool) {
        if over {
            self.tool_hovered = Some(id);
        } else if self.tool_hovered == Some(id) {
            self.tool_hovered = None;
        }
    }

    /// Adds a tool to the note, or takes it off.
    pub(super) fn toggle_tool(&mut self, id: &str) {
        let tools = &mut self.state.chat_tools;
        match tools.iter().position(|added| added == id) {
            Some(at) => {
                tools.remove(at);
            }
            None => {
                tools.push(id.to_string());
                self.fly_tool(id);
            }
        }
    }

    /// Tab and Shift+Tab move the keyboard between Home's buttons and tool cards while its prompt
    /// box stays selected; Enter and Space then press that button. Any other key goes back to
    /// typing. `true` when the key is not for the words.
    pub(super) fn home_box_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let stroke = &event.keystroke;
        let mods = &stroke.modifiers;
        if mods.platform || mods.control || mods.alt {
            return false;
        }
        let on_button = !self.focus_handle.is_focused(window);
        match stroke.key.as_str() {
            "tab" if mods.shift => window.focus_prev(cx),
            "tab" => window.focus_next(cx),
            "enter" | "space" if on_button => {}
            _ => {
                if on_button {
                    window.focus(&self.focus_handle, cx);
                }
                return false;
            }
        }
        true
    }

    /// Plays the clip of the one card the pointer or the arrow keys are on; Home's cards also play
    /// by themselves, in turn. Nothing plays, and no clip stays in memory, while the cards are
    /// closed or covered, the window is not the active one, or Reduce Motion is on.
    pub(super) fn sync_tool_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on_home = self.home_cards_open();
        if !self.state.tools_open && !on_home {
            self.tool_hovered = None;
            if self.tool_clip_wanted.is_none() {
                return;
            }
        }
        let chat_box_shows = self.state.screen == AppScreen::YourVideo
            && self.state.overlay == OverlayState::None
            && (self.state.stage_mode == StageMode::NewVideo || self.state.drawer_open);
        if !chat_box_shows {
            self.close_tools(false);
        }
        let moves = !self.state.settings.reduce_motion && window.is_window_active();
        let on_turn = self.home_cards.play(
            on_home && moves && self.home_cards_uncovered(),
            self.tool_hovered,
            &self.state.chat_tools,
            self.tool_clip.as_mut(),
        );
        let wanted = (self.state.tools_open && moves)
            .then(|| {
                let cursor = self
                    .tool_cursor
                    .and_then(|at| matching_tools(&self.state.tool_query).get(at).copied());
                self.tool_hovered.and_then(find_tool).or(cursor)
            })
            .flatten()
            .or(on_turn.and_then(find_tool));
        let wanted_id = wanted.map(|tool| tool.id);
        if wanted_id == self.tool_clip_wanted {
            return;
        }
        self.tool_clip_wanted = wanted_id;
        if let Some(clip) = self.tool_clip.take() {
            if !self.state.tools_open {
                self.home_cards.drop_clip(&clip);
            }
            cx.drop_image(clip.picture, Some(window));
        }
        self.tool_clip_task = wanted.map(|tool| {
            cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(CLIP_REST).await;
                let read = cx
                    .background_executor()
                    .spawn(async move { ToolClip::read(tool) });
                let Some(clip) = read.await else { return };
                let mut alive = weak.update(cx, |this, _| this.tool_clip = Some(clip.start()));
                while alive.is_ok() {
                    alive = weak.update(cx, |_, cx| cx.notify());
                    cx.background_executor().timer(CLIP_STEP).await;
                }
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::StageEvent;
    use crate::state::{AppState, StageMotionMode};
    use crate::theme::BundledFonts;

    #[gpui::test]
    fn home_plays_its_cards_only_while_the_prompt_box_is_selected(cx: &mut gpui::TestAppContext) {
        let mut state = AppState::demo_populated();
        state.stage_mode = StageMode::NewVideo;
        state.settings.reduce_motion = false;
        state.settings.stage_motion = StageMotionMode::Ambient;
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        // Runs one pass after `change` and says which clip Home wants.
        let mut after = |change: &dyn Fn(&mut KinoWorkspaceView)| {
            view.update_in(cx, |v, window, cx| {
                change(v);
                v.sync_tool_browser(window, cx);
                v.tool_clip_wanted
            })
        };
        assert_eq!(after(&|_| ()), None);
        let select = |v: &mut KinoWorkspaceView| v.active_field = ActiveTextField::NewVideoPrompt;
        assert_eq!(after(&select), Some("animation"));
        assert_eq!(after(&|v| v.hover_tool("cutout", true)), Some("cutout"));
        assert_eq!(after(&|v| v.hover_tool("cutout", false)), Some("cutout"));
        // Nothing plays with Reduce Motion or still backgrounds, or under a menu.
        assert_eq!(after(&|v| v.state.settings.reduce_motion = true), None);
        assert_eq!(
            after(&|v| {
                v.state.settings.reduce_motion = false;
                v.state.settings.stage_motion = StageMotionMode::Still;
            }),
            None
        );
        assert_eq!(
            after(&|v| {
                v.state.settings.stage_motion = StageMotionMode::Ambient;
                v.state.new_video_popover = NewVideoPopover::Agent;
            }),
            None
        );
        assert!(after(&|v| v.state.new_video_popover = NewVideoPopover::None).is_some());
        // The project row and a box that is let go hide the cards.
        assert_eq!(after(&|v| v.state.home_vault_open = true), None);
        assert!(after(&|v| v.state.home_vault_open = false).is_some());
        assert_eq!(after(&|v| v.active_field = ActiveTextField::None), None);

        // A picked card puts the tool in the box, which stays selected.
        view.update(cx, |v, cx| {
            v.handle_stage_event(StageEvent::ToggleHomeTool("screen".into()), cx);
            assert_eq!(v.state.chat_tools, ["screen"]);
            assert!(v.home_cards_open());
            // What's new waits until the cards are gone.
            v.state.whats_new_card = true;
            assert!(!v.news_shows());
            v.active_field = ActiveTextField::None;
            assert!(v.news_shows());
        });
    }
    #[gpui::test]
    fn the_keyboard_picks_a_card_on_home(cx: &mut gpui::TestAppContext) {
        let mut state = AppState::demo_populated();
        state.stage_mode = StageMode::NewVideo;
        state.settings.reduce_motion = true;
        let (view, cx) = cx.add_window_view(|window, cx| {
            let v = KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx);
            window.focus(&v.focus_handle, cx);
            v
        });
        view.update(cx, |v, cx| {
            v.active_field = ActiveTextField::NewVideoPrompt;
            cx.notify();
        });
        cx.run_until_parked();
        // Backwards: the Shortcuts button, then the last card.
        cx.simulate_keystrokes("shift-tab shift-tab");
        let keystroke = gpui::Keystroke::parse("enter").expect("enter");
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        view.read_with(cx, |v, _| {
            assert_eq!(v.state.chat_tools, ["cutout"]);
            assert_eq!(v.state.stage_mode, StageMode::NewVideo);
        });
        // Typing goes on in the box.
        cx.simulate_keystrokes("h i");
        view.read_with(cx, |v, _| assert!(v.state.new_video_prompt.ends_with("hi")));
    }
}
