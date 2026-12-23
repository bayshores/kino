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

/// Where the person was in a video when they went to look at all projects.
pub(super) struct EditorPlace {
    project: String,
    stage: StageMode,
    drawer_open: bool,
    timeline_open: bool,
    /// `auto_timeline_applied` and `timeline_user_toggled`.
    timeline_kept: (bool, bool),
}

impl KinoWorkspaceView {
    pub(super) fn enter_new_video(&mut self, cx: &mut Context<Self>) {
        self.editor_left = None;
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
        self.start_over_for(&self.state.project.id.clone());
        self.state.select_nothing();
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

    /// Whether Home's tool cards take the place of its project pictures: while the prompt box is
    /// selected.
    pub(super) fn home_cards_open(&self) -> bool {
        self.on_home()
            && self.active_field == ActiveTextField::NewVideoPrompt
            && !self.state.tools_open
            && !self.state.home_vault_open
    }

    /// Whether the What's new card shows. One thing at a time: the news waits behind the
    /// permissions, the row of projects, the tools page and the tool cards.
    pub(super) fn news_shows(&self) -> bool {
        self.state.whats_new_card
            && self.state.overlay != OverlayState::Permissions
            && !(self.state.home_vault_open || self.state.tools_open || self.home_cards_open())
    }

    /// Whether nothing is over the cards and Home's pictures may move.
    pub(super) fn home_cards_uncovered(&self) -> bool {
        self.state.overlay == OverlayState::None
            && self.state.new_video_popover == NewVideoPopover::None
            && self.state.settings.stage_motion != StageMotionMode::Still
    }

    /// Home, with its project pictures, its tool cards and its tools page.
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
        let picking = self.home_cards_open();
        let cards =
            self.home_cards
                .view(picking, self.tool_clip.as_ref(), reduce_motion, window, cx);
        let away = tools.max(cards.pictures_away());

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
            .update(&self.state, frame, drifting, away, window, cx);
        self.sync_home_drift(cx);
        let shelf = (away < 0.99).then(|| {
            let entity = cx.entity().clone();
            let on_shelf: ShelfHandler = Rc::new(move |event, window, cx| {
                entity.update(cx, |view, cx| view.handle_shelf_event(event, window, cx));
            });
            self.home_shelf.draw(
                &self.state,
                &over,
                self.active_field == ActiveTextField::ProjectsSearch,
                (!self.state.tools_open && !picking).then_some(&on_shelf),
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
            .then(|| self.light.veil(line, reduce_motion));
        let parts = HomeParts {
            ambient,
            veil,
            shelf,
            tools_page,
            line,
            tools,
            cards,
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

    /// A click beside everything lets go of the prompt box, and sends the pictures back to
    /// floating or closes the tools page.
    fn click_home_ground(&mut self, at: gpui::Point<Pixels>) {
        let in_prompt = crate::motion::remembered_place(super::HOME_PROMPT_PLACE)
            .is_some_and(|place| place.contains(&at));
        if in_prompt || self.state.new_video_popover != NewVideoPopover::None {
            return;
        }
        if self.active_field == ActiveTextField::NewVideoPrompt {
            self.active_field = ActiveTextField::None;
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

    /// Every way to "all projects" ends here: Home, with its pictures lined up. From a video the
    /// row stands around that one, and `go_your_video` leads back to it.
    pub(super) fn go_projects(&mut self, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        let from_video = self.state.stage_mode != StageMode::NewVideo;
        let left = if from_video {
            Some(EditorPlace {
                project: self.state.project.id.clone(),
                stage: self.state.stage_mode,
                drawer_open: self.state.drawer_open,
                timeline_open: self.state.timeline_open,
                timeline_kept: (
                    self.shown.auto_timeline_applied,
                    self.shown.timeline_user_toggled,
                ),
            })
        } else {
            self.editor_left.take()
        };
        if !self.on_home() {
            self.enter_new_video(cx);
        }
        self.editor_left = left;
        let video = from_video.then(|| self.state.project.id.clone());
        self.open_project_row(video.as_deref());
        self.sync_ambient_player(cx);
    }

    /// Whether the person came to Home from the open video to look at all projects.
    pub(super) fn can_go_back_to_video(&self) -> bool {
        self.state.stage_mode == StageMode::NewVideo
            && (self.editor_left.as_ref()).is_some_and(|left| left.project == self.state.project.id)
    }

    /// Back to the video, as it was left when the person came to Home for all projects.
    pub(super) fn go_your_video(&mut self, cx: &mut Context<Self>) {
        self.state.overlay = OverlayState::None;
        self.state.screen = AppScreen::YourVideo;
        if self.can_go_back_to_video()
            && let Some(left) = self.editor_left.take()
        {
            self.close_tools(false);
            self.set_new_video_popover(NewVideoPopover::None);
            self.close_project_row();
            // Space plays the video now; it no longer types in Home's prompt.
            self.active_field = ActiveTextField::None;
            // The question on the stage may have been answered or replaced meanwhile.
            self.state.stage_mode = match (left.stage, &self.state.decision) {
                (StageMode::Decision(_), Some(open)) => StageMode::Decision(open.kind),
                (StageMode::Decision(_), None) => StageMode::Live,
                (stage, _) => stage,
            };
            self.state.drawer_open = left.drawer_open;
            self.state.timeline_open = left.timeline_open;
            (
                self.shown.auto_timeline_applied,
                self.shown.timeline_user_toggled,
            ) = left.timeline_kept;
        }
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
    use crate::state::{AppState, CloseOverlay, GoProjects, GoSettings, GoYourVideo};
    use crate::theme::BundledFonts;
    use crate::topbar::TopbarEvent;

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

    /// A video on the stage of a 1440 x 940 window, with eight others beside it.
    fn editor(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui::Entity<KinoWorkspaceView>,
        &mut gpui::VisualTestContext,
    ) {
        let mut state = AppState::demo_populated();
        state.projects = (0..9)
            .map(|n| crate::state::ProjectMeta {
                id: format!("row-{n}"),
                title: format!("Video {n}"),
                duration_secs: 20.0,
                ..state.project.clone()
            })
            .collect();
        state.project = state.projects[0].clone();
        state.screen = AppScreen::YourVideo;
        state.stage_mode = StageMode::Live;
        state.decision = None;
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        cx.simulate_resize(gpui::size(gpui::px(1440.0), gpui::px(940.0)));
        cx.refresh().ok();
        (view, cx)
    }

    #[gpui::test]
    fn the_open_video_stands_first_in_the_row_that_comes_in(cx: &mut gpui::TestAppContext) {
        let (view, cx) = editor(cx);
        type Change = fn(&mut KinoWorkspaceView, &mut Context<KinoWorkspaceView>) -> &'static str;
        let changes: [Change; 3] = [
            |_, _| "row-0",
            // From the row, where the pointer made the fourth picture the large one.
            |v, cx| {
                v.home_shelf.point_at("row-3", crate::motion::now());
                v.handle_projects_event(ProjectsEvent::OpenProject("row-3".into()), cx);
                "row-3"
            },
            // From the menu under the title, which the row knows nothing of.
            |v, cx| {
                v.handle_overlay_event(OverlayEvent::SwitchProject("row-5".into()), cx);
                "row-5"
            },
        ];
        for change in changes {
            let open = view.update(cx, |v, cx| {
                cx.notify();
                change(v, cx)
            });
            cx.refresh().ok();
            view.update_in(cx, |v, window, cx| {
                v.on_go_projects(&GoProjects, window, cx)
            });
            cx.refresh().ok();
            view.read_with(cx, |v, _| {
                assert_eq!(v.home_shelf.focused(), Some(open));
                let place = v.home_shelf.place_of(open).expect("the open video");
                // The row's margin, and the large picture's width.
                assert!((f32::from(place.left()) - 48.0).abs() < 1.0, "{place:?}");
                assert!((f32::from(place.size.width) - 440.0).abs() < 1.0);
                let whole = v.state.projects.iter().filter(|p| {
                    let place = v.home_shelf.place_of(&p.id);
                    place
                        .is_some_and(|p| f32::from(p.left()) > 0.0 && f32::from(p.right()) < 1440.0)
                });
                assert_eq!(whole.count(), 4);
            });
        }
    }

    #[gpui::test]
    fn the_row_opened_from_a_video_leads_back_to_where_the_person_was(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = editor(cx);
        type Way = fn(&mut KinoWorkspaceView, &mut Window, &mut Context<KinoWorkspaceView>);
        let back: [Way; 4] = [
            |v, window, cx| v.on_close_overlay(&CloseOverlay, window, cx),
            |v, window, cx| v.on_go_your_video(&GoYourVideo, window, cx),
            |v, window, cx| v.handle_topbar_event(TopbarEvent::GoYourVideo, window, cx),
            // Over Settings and back to the row: Escape takes one step at a time.
            |v, window, cx| {
                v.on_go_settings(&GoSettings, window, cx);
                v.on_close_overlay(&CloseOverlay, window, cx);
                assert!(v.on_home() && v.state.home_vault_open);
                v.on_go_projects(&GoProjects, window, cx);
                v.on_close_overlay(&CloseOverlay, window, cx);
            },
        ];
        for way in back {
            view.update_in(cx, |v, window, cx| {
                v.state.stage_mode = StageMode::Storyboard;
                v.state.playhead_secs = 3.5;
                v.state.seen_rev = 1;
                v.state.drawer_open = true;
                v.state.timeline_open = false;
                v.shown.timeline_user_toggled = true;
                v.on_go_projects(&GoProjects, window, cx);
            });
            cx.refresh().ok();
            view.update_in(cx, |v, window, cx| {
                assert!(v.on_home() && v.can_go_back_to_video());
                way(v, window, cx);
            });
            cx.refresh().ok();
            view.read_with(cx, |v, _| {
                assert_eq!(v.state.screen, AppScreen::YourVideo);
                assert_eq!(v.state.stage_mode, StageMode::Storyboard);
                assert_eq!(v.state.playhead_secs, 3.5);
                assert_eq!(v.state.seen_rev, 1);
                assert!(v.state.drawer_open && !v.state.timeline_open);
                assert!(!v.state.home_vault_open);
            });
        }

        // The button says so on the row, and not on a Home that was opened for a new video.
        cx.simulate_accessibility_activation();
        let says_back = |cx: &mut gpui::VisualTestContext| {
            let tree = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.debug_a11y_tree_json()
            });
            tree.expect("a tree").contains("Back to video")
        };
        view.update_in(cx, |v, window, cx| {
            v.on_go_projects(&GoProjects, window, cx)
        });
        assert!(says_back(cx));
        view.update_in(cx, |v, window, cx| {
            v.handle_overlay_event(OverlayEvent::NewVideo, cx);
            v.on_go_your_video(&GoYourVideo, window, cx);
            assert!(v.on_home());
        });
        assert!(!says_back(cx));
    }
}
