//! Home in the workspace: going there, drawing it with its project pictures and its tools page, and
//! the still copy of it (or of the videos page) that stays under a growing editor. What is on the
//! page lives in `new_video.rs`, `home_shelf.rs` and `home_tools.rs`.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, ObjectFit, Pixels, RenderImage, Window, div,
    prelude::*, px,
};

use super::KinoWorkspaceView;
use crate::home_shelf::{DRIFT_TICK, ShelfEvent, ShelfHandler};
use crate::home_tools::ChipFlight;
use crate::input::ActiveTextField;
use crate::motion::{MotionSpec, SoftValue};
use crate::new_video::{HomeParts, home_layout, render_home_page};
use crate::projects::{ProjectsEvent, render_projects_with_focus};
use crate::state::{
    AppScreen, AppState, NewVideoPopover, StageBackgroundMode, StageMode, StageMotionMode,
};
use crate::theme::KinoTheme;
use crate::tool_browser::{BrowserView, ToolClip, find_tool};

/// The video's picture on its way from the editor back to its place among the project pictures.
pub(super) struct Homecoming {
    id: String,
    image: Arc<RenderImage>,
    from: Bounds<Pixels>,
    way: SoftValue,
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
        self.home_shelf.landing = self.homecoming.as_ref().map(|home| {
            let t = home.way.value_at(now);
            (home.id.clone(), ((t - 0.75) / 0.1).clamp(0.0, 1.0))
        });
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

    /// Lines the project pictures up, all of them, around project `id` when one is given.
    pub(super) fn open_project_row(&mut self, id: Option<&str>) {
        if let Some(id) = id {
            self.home_shelf.focus_on(id);
        }
        self.close_tools(false);
        self.set_new_video_popover(NewVideoPopover::None);
        self.state.projects_query.clear();
        self.state.projects_filter = crate::state::ProjectsFilter::Mine;
        self.state.projects_trash_tab = false;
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
            ShelfEvent::Projects(event) => self.handle_projects_event(event, cx),
        }
        cx.notify();
    }

    /// Left, right and Enter on the row of projects. Whether the key was used.
    pub(super) fn key_on_project_row(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let on_home = self.state.screen == AppScreen::YourVideo
            && self.state.stage_mode == StageMode::NewVideo;
        if !on_home || !self.state.home_vault_open {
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
                        let keep = this.drift_live
                            && this.window_active
                            && this.state.screen == AppScreen::YourVideo
                            && this.state.stage_mode == StageMode::NewVideo;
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

    /// Where the video's picture stands in the editor, in window coordinates.
    fn stage_picture_place(&self) -> Option<Bounds<Pixels>> {
        let (w, h) = self.stage_frame_size.get();
        let (x, y) = self.stage_frame_place.get();
        (w > 1.0 && h > 1.0).then(|| Bounds {
            origin: gpui::point(px(self.stage_origin.0 + x), px(self.stage_origin.1 + y)),
            size: gpui::size(px(w), px(h)),
        })
    }

    /// Notes where the video's picture stands, so it can fly home while Home comes in.
    pub(super) fn leave_for_home(&mut self) {
        let shows = self.state.screen == AppScreen::YourVideo && self.state.stage_shows_video();
        let image = self.stage_picture();
        let (true, false, Some(image), Some(from)) = (
            shows,
            self.state.settings.reduce_motion,
            image,
            self.stage_picture_place(),
        ) else {
            return;
        };
        let mut way = SoftValue::new(0.0, MotionSpec::TRAVEL);
        way.set(1.0, crate::motion::now());
        self.homecoming = Some(Homecoming {
            id: self.state.project.id.clone(),
            image,
            from,
            way,
        });
    }

    /// What flies over Home in this frame: a video on its way back, and a picked tool's chip.
    pub(super) fn home_flights(&mut self, window: &mut Window) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some(from) = self.page_grow_from.filter(|_| self.page_grow_flies)
            && let Some(image) = self.stage_picture()
        {
            let t = self.page_grow_anim.sample(window, false);
            // The stage has not been laid out in the very first frame.
            let to = self.stage_picture_place().unwrap_or(from);
            out.push(
                crate::motion::fly_picture(image, from, to, t)
                    .radii(12.0, 0.0)
                    .into_any_element(),
            );
        }
        let on_home = self.state.screen == AppScreen::YourVideo
            && self.state.stage_mode == StageMode::NewVideo;
        if let Some(home) = &mut self.homecoming {
            let (t, moving) = home.way.step(crate::motion::now(), false);
            match self.home_shelf.place_of(&home.id) {
                Some(to) if on_home && moving => {
                    // It thins out over its last part, on top of the picture that waits there.
                    let alpha = 1.0 - ((t - 0.85) / 0.15).clamp(0.0, 1.0);
                    out.push(
                        crate::motion::fly_picture(home.image.clone(), home.from, to, t)
                            .radii(0.0, 10.0)
                            .opacities(alpha, alpha)
                            .into_any_element(),
                    );
                }
                _ => self.homecoming = None,
            }
            window.request_animation_frame();
        }
        if let Some(flight) = &self.chip_flight {
            match flight.draw(&KinoTheme::dark()).filter(|_| on_home) {
                Some(chip) => out.push(chip),
                None => self.chip_flight = None,
            }
            window.request_animation_frame();
        }
        out
    }

    /// Sends a tool that was just picked on Home into the prompt box.
    pub(super) fn fly_tool(&mut self, id: &str) {
        let on_home = self.state.screen == AppScreen::YourVideo
            && self.state.stage_mode == StageMode::NewVideo;
        if on_home && !self.state.settings.reduce_motion && find_tool(id).is_some() {
            self.chip_flight = ChipFlight::new(id, self.state.tools_open);
        }
    }

    /// The page a video was opened from (Home, Home with its videos page, or the videos
    /// page), drawn still: its controls do nothing, as it only shows while it fades away.
    pub(super) fn render_left_page(
        &self,
        left: &AppState,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
    ) -> AnyElement {
        let ignore = |_: ProjectsEvent, _: &mut Window, _: &mut App| {};
        if left.screen == AppScreen::Projects {
            return render_projects_with_focus(left, theme, &self.fonts, viewport_w, false, ignore)
                .into_any_element();
        }
        let line = if left.home_vault_open { 1.0 } else { 0.0 };
        let over = if left.settings.stage_mode == StageBackgroundMode::Plain {
            *theme
        } else {
            KinoTheme::dark()
        };
        render_home_page(
            left,
            theme,
            &self.fonts,
            (viewport_w, viewport_h),
            HomeParts {
                shelf: (!left.tools_open).then(|| {
                    let flown = self
                        .picture_flies()
                        .then_some(self.state.project.id.as_str());
                    self.home_shelf.draw_without(flown, left, &over)
                }),
                line,
                tools: if left.tools_open { 1.0 } else { 0.0 },
                ..HomeParts::default()
            },
            false,
            0.0,
            None,
            None,
        )
    }
}
