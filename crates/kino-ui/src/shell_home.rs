//! Home in the workspace: going there, drawing it with its project pictures and its tools page,
//! and where its pictures are. What is on the page lives in `new_video.rs`, `home_shelf.rs`,
//! `home_shelf_view.rs` and `home_tools.rs`.

use std::rc::Rc;

use gpui::{AnyElement, Bounds, ClickEvent, Context, ObjectFit, Pixels, Window, div, prelude::*};

use super::KinoWorkspaceView;
use crate::home_shelf::{DRIFT_TICK, ShelfEvent, ShelfHandler};
use crate::home_tools::ChipFlight;
use crate::input::ActiveTextField;
use crate::new_video::{HOME_FOOT, HomeParts, home_layout, render_home_page};
use crate::projects::{ProjectsEvent, card_picture_key};
use crate::state::{
    AppScreen, NewVideoPopover, OverlayState, StageBackgroundMode, StageMode, StageMotionMode,
};
use crate::theme::KinoTheme;
use crate::tool_browser::{BrowserView, ToolClip, find_tool};

/// Where a video's picture is on Home, in window coordinates, while it is drawn there: a video
/// that opens flies out of this rectangle and flies back into it.
///
/// Whatever draws a video's picture on Home gives it the child
/// `motion::remember_place(card_picture_key(id))` and the opacity
/// `motion::place_opacity(&card_picture_key(id))`.
pub(super) fn poster_place(project_id: &str) -> Option<Bounds<Pixels>> {
    crate::motion::place_on_screen(&card_picture_key(project_id))
}

impl KinoWorkspaceView {
    pub(super) fn enter_new_video(&mut self, cx: &mut Context<Self>) {
        if self.state.settings.stage_mode == StageBackgroundMode::Rotate {
            let themes = kino_schema::builtin_stage_themes();
            if let Some(next_theme) = kino_schema::next_stage_edition(
                &themes,
                &self.state.settings.stage_theme_id,
                &self.state.settings.disabled_stages,
                &self.state.settings.unlocked_stages,
                self.state.settings.easter_eggs,
            ) {
                self.state.settings.stage_theme_id = next_theme.id;
            }
        }
        self.state.screen = AppScreen::YourVideo;
        self.state.stage_mode = StageMode::NewVideo;
        self.state.home_vault_open = false;
        self.home_shelf.float_again();
        self.state.redo_popover_open = false;
        self.redo_popover_anim.animate_popover(
            false,
            crate::motion::now(),
            self.state.settings.reduce_motion,
        );
        self.set_new_video_popover(NewVideoPopover::None);
        self.state.drawer_open = false;
        self.state.timeline_open = false;
        self.auto_timeline_applied = false;
        self.timeline_user_toggled = false;
        self.state.playing = false;
        self.sync_playback_loop(cx);
        self.sync_ambient_player(cx);
    }

    fn current_ambient_surface(&self) -> Option<AnyElement> {
        #[cfg(target_os = "macos")]
        {
            if self.state.settings.reduce_motion
                || self.state.settings.stage_motion == StageMotionMode::Still
                || self.state.settings.stage_mode == StageBackgroundMode::Plain
            {
                return None;
            }
            self.ambient_player
                .as_ref()
                .and_then(|p| p.surface_element(ObjectFit::Cover))
                .map(|surface| surface.size_full().into_any_element())
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    /// Home, with its project pictures and its tools page.
    pub(super) fn render_home(
        &mut self,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus_handler = self.prompt_focus_handler();
        let stage_handler = self.stage_event_handler();
        let reduce_motion = self.state.settings.reduce_motion;
        let now = crate::motion::now();
        if self.state.new_video_popover != NewVideoPopover::None {
            self.last_new_video_popover = self.state.new_video_popover;
        }
        let pop_open = self.state.new_video_popover != NewVideoPopover::None;
        self.new_video_popover_anim
            .animate_popover(pop_open, now, reduce_motion);
        let popover_t = self.new_video_popover_anim.sample(window, reduce_motion);
        let as_amount = |on: bool| if on { 1.0 } else { 0.0 };
        self.home_line
            .set(as_amount(self.state.home_vault_open), now);
        self.home_tools.set(as_amount(self.state.tools_open), now);
        let line = self.home_line.sample(window, reduce_motion);
        let tools = self.home_tools.sample(window, reduce_motion);

        // Over a picture Home's words are light on both themes.
        let over = if self.state.settings.stage_mode == StageBackgroundMode::Plain {
            *theme
        } else {
            KinoTheme::dark()
        };
        let frame = (viewport_w, viewport_h);
        let drifting =
            self.window_active && self.state.settings.stage_motion != StageMotionMode::Still;
        self.home_shelf
            .update(&self.state, frame, drifting, tools, window, cx);
        self.sync_home_drift(cx);
        let shelf = (tools < 0.99).then(|| {
            let entity = cx.entity().clone();
            let on_shelf: ShelfHandler = Rc::new(move |event, window, cx| {
                entity.update(cx, |view, cx| view.handle_shelf_event(event, window, cx));
            });
            self.home_shelf.draw(
                &self.state,
                &over,
                self.active_field == ActiveTextField::ProjectsSearch,
                (!self.state.tools_open).then_some(&on_shelf),
            )
        });
        // What the rows of tools fade into: the light, or the dark foot of a whole picture.
        let foot = (over.mode != theme.mode).then(|| crate::theme::hex(HOME_FOOT));
        let tools_page = (tools > 0.01).then(|| {
            let view = BrowserView {
                search_focused: self.active_field == ActiveTextField::ToolSearch,
                cursor: self.tool_cursor,
                hovered: self.tool_hovered,
                clip: self.tool_clip.as_ref().map(ToolClip::now),
                window: frame,
                ..BrowserView::at_rest(&self.state)
            };
            let entity = cx.entity().clone();
            crate::home_tools::render_tools_page(
                &view,
                &self.tool_scroll,
                tools.clamp(0.0, 1.0),
                home_layout(viewport_w, viewport_h, line, 1.0).prompt_top,
                foot,
                &over,
                move |event, window, cx| {
                    entity.update(cx, |view, cx| {
                        view.handle_drawer_event(event, window, cx);
                        cx.notify();
                    });
                },
            )
        });

        let ambient = self.current_ambient_surface();
        let veil = (ambient.is_some() && theme.mode.is_dark())
            .then(|| self.light.veil(line, reduce_motion, window, cx));
        let parts = HomeParts {
            ambient,
            veil,
            shelf,
            tools_page,
            line,
            tools,
            flying: self.chip_flight.as_ref().map(|flight| flight.id.clone()),
        };
        let closing =
            !pop_open && popover_t > 0.02 && self.last_new_video_popover != NewVideoPopover::None;
        if !pop_open && !closing {
            self.last_new_video_popover = NewVideoPopover::None;
        }
        // A closing menu still shows what it was.
        let closing_state = closing.then(|| {
            let mut state = self.state.clone();
            state.new_video_popover = self.last_new_video_popover;
            state
        });
        let page = render_home_page(
            closing_state.as_ref().unwrap_or(&self.state),
            theme,
            &self.fonts,
            frame,
            parts,
            self.active_field == ActiveTextField::NewVideoPrompt,
            popover_t,
            Some(&focus_handler),
            Some(&stage_handler),
        );
        div()
            .id("home-ground")
            .size_full()
            .relative()
            .on_click(cx.listener(|view, event: &ClickEvent, _, cx| {
                view.click_home_ground(event.position());
                cx.notify();
            }))
            .child(page)
            .into_any_element()
    }

    /// A click beside everything sends the pictures back to floating, or closes the tools page.
    fn click_home_ground(&mut self, at: gpui::Point<Pixels>) {
        let in_prompt = crate::motion::remembered_place(super::HOME_PROMPT_PLACE)
            .is_some_and(|place| place.contains(&at));
        if in_prompt || self.state.new_video_popover != NewVideoPopover::None {
            return;
        }
        if self.state.tools_open {
            self.close_tools(true);
        } else if self.state.home_vault_open && !self.home_shelf.holds(at) {
            self.close_project_row();
        }
    }

    /// The pictures of the row go back to where they float.
    pub(super) fn close_project_row(&mut self) {
        self.state.home_vault_open = false;
        if self.active_field == ActiveTextField::ProjectsSearch {
            self.active_field = ActiveTextField::None;
        }
    }

    /// Every way to "all projects" ends here: Home, with its pictures lined up.
    pub(super) fn go_projects(&mut self, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        if !self.on_home() {
            self.enter_new_video(cx);
        }
        self.open_project_row(None);
        self.sync_ambient_player(cx);
    }

    pub(super) fn on_home(&self) -> bool {
        self.state.screen == AppScreen::YourVideo && self.state.stage_mode == StageMode::NewVideo
    }

    /// Lines the project pictures up, all of them, around project `id` when one is given.
    pub(super) fn open_project_row(&mut self, id: Option<&str>) {
        if let Some(id) = id {
            self.home_shelf.focus_on(id);
        }
        self.close_tools(false);
        self.set_new_video_popover(NewVideoPopover::None);
        self.state.projects_query.clear();
        self.state.projects_filter = crate::state::ProjectsFilter::Mine;
        self.state.home_vault_open = true;
        // The arrow keys move along the row now, and Enter opens the large one.
        self.active_field = ActiveTextField::None;
        self.pending_focus_window = true;
    }

    fn handle_shelf_event(
        &mut self,
        event: ShelfEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = crate::motion::now();
        match event {
            ShelfEvent::LineUp(id) => {
                self.home_shelf.rest_pointer(window.mouse_position(), now);
                self.open_project_row(Some(&id));
            }
            ShelfEvent::Point(id) => {
                if !self
                    .home_shelf
                    .pointer_moved(&id, window.mouse_position(), now)
                {
                    return;
                }
            }
            ShelfEvent::Scroll(by) => {
                self.home_shelf.scroll(by, window.mouse_position(), now);
            }
            ShelfEvent::Projects(event) => {
                // "Find a project" stands on Home itself while no picture floats there.
                if event == ProjectsEvent::FocusSearch && !self.state.home_vault_open {
                    self.open_project_row(None);
                }
                self.handle_projects_event(event, cx);
            }
        }
        cx.notify();
    }

    /// Left, right and Enter on the row of projects. Whether the key was used.
    pub(super) fn key_on_project_row(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if !self.on_home() || !self.state.home_vault_open {
            return false;
        }
        let now = crate::motion::now();
        match key {
            "left" => self.home_shelf.step(-1, now),
            "right" => self.home_shelf.step(1, now),
            "enter" => {
                let Some(id) = self.home_shelf.focused().map(str::to_string) else {
                    return false;
                };
                if self.state.projects.iter().any(|p| p.id == id && p.trashed) {
                    return false;
                }
                self.handle_projects_event(ProjectsEvent::OpenProject(id), cx);
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Redraws for the drift alone, a few times a second. The moving backdrop's own redraws carry
    /// the drift while it plays.
    fn sync_home_drift(&mut self, cx: &mut Context<Self>) {
        self.drift_live = self.home_shelf.drifts() && self.ambient_player.is_none();
        if !self.drift_live || self.drift_task.is_some() {
            return;
        }
        self.drift_task = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(DRIFT_TICK).await;
                let keep = weak
                    .update(cx, |this, cx| {
                        let keep = this.drift_live && this.window_active && this.on_home();
                        if keep {
                            cx.notify();
                        } else {
                            this.drift_task = None;
                        }
                        keep
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    /// A picked tool's chip on its way into the prompt box, over everything.
    pub(super) fn chip_in_flight(&mut self, window: &mut Window) -> Option<AnyElement> {
        let flight = self.chip_flight.as_ref()?;
        window.request_animation_frame();
        let chip = flight.draw(&KinoTheme::dark()).filter(|_| self.on_home());
        if chip.is_none() {
            self.chip_flight = None;
        }
        chip
    }

    /// Sends a tool that was just picked on Home into the prompt box.
    pub(super) fn fly_tool(&mut self, id: &str) {
        if self.on_home() && !self.state.settings.reduce_motion && find_tool(id).is_some() {
            self.chip_flight = ChipFlight::new(id, self.state.tools_open);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlays::OverlayEvent;
    use crate::state::{AppState, GoProjects};
    use crate::theme::BundledFonts;

    #[gpui::test]
    fn every_way_to_all_projects_ends_at_the_row_on_home(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(
                AppState::demo_populated(),
                BundledFonts::default(),
                None,
                cx,
            )
        });
        type Way = fn(&mut KinoWorkspaceView, &mut Window, &mut Context<KinoWorkspaceView>);
        let ways: [Way; 3] = [
            |v, window, cx| v.on_go_projects(&GoProjects, window, cx),
            |v, _, cx| v.handle_overlay_event(OverlayEvent::AllProjects, cx),
            |v, _, cx| v.run_palette_command("projects", cx),
        ];
        for way in ways {
            cx.update(|window, cx| {
                view.update(cx, |v, cx| {
                    v.state.screen = AppScreen::YourVideo;
                    v.state.stage_mode = StageMode::Live;
                    v.state.home_vault_open = false;
                    way(v, window, cx);
                    assert_eq!(v.state.screen, AppScreen::YourVideo);
                    assert_eq!(v.state.stage_mode, StageMode::NewVideo);
                    assert!(v.state.home_vault_open);
                });
            });
        }
    }
}
