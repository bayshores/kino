//! Home in the workspace: going there, drawing it, and the still copy of it (or of the videos
//! page) that stays under a growing editor. What is on the page lives in `new_video.rs`.

use gpui::{AnyElement, App, Context, ObjectFit, Window, div, prelude::*};

use super::KinoWorkspaceView;
use crate::input::ActiveTextField;
use crate::new_video::render_new_video_with_motion;
use crate::projects::{
    ProjectsEvent, render_home_vault_sheet_with_focus, render_projects_with_focus,
};
use crate::state::{
    AppScreen, AppState, NewVideoPopover, StageBackgroundMode, StageMode, StageMotionMode,
};
use crate::theme::KinoTheme;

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
        self.vault_anim.animate_vault(
            false,
            crate::motion::now(),
            self.state.settings.reduce_motion,
        );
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

    /// Home, with its videos page over it while that is open.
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
        if self.state.new_video_popover != NewVideoPopover::None {
            self.last_new_video_popover = self.state.new_video_popover;
        }
        let pop_open = self.state.new_video_popover != NewVideoPopover::None;
        self.new_video_popover_anim
            .animate_popover(pop_open, crate::motion::now(), reduce_motion);
        let popover_t = self.new_video_popover_anim.sample(window, reduce_motion);
        self.vault_anim.animate_vault(
            self.state.home_vault_open,
            crate::motion::now(),
            reduce_motion,
        );
        let vault_t = self.vault_anim.sample(window, reduce_motion);
        // A playing backdrop cannot be drawn half clear, so its still picture fades instead.
        let ambient = self.current_ambient_surface().filter(|_| vault_t <= 0.01);
        let home_el = if !pop_open
            && popover_t > 0.02
            && self.last_new_video_popover != NewVideoPopover::None
        {
            let mut closing_state = self.state.clone();
            closing_state.new_video_popover = self.last_new_video_popover;
            render_new_video_with_motion(
                &closing_state,
                theme,
                &self.fonts,
                viewport_w,
                viewport_h,
                ambient,
                self.active_field == ActiveTextField::NewVideoPrompt,
                popover_t,
                Some(&focus_handler),
                Some(&stage_handler),
            )
        } else {
            if !pop_open && popover_t <= 0.02 {
                self.last_new_video_popover = NewVideoPopover::None;
            }
            render_new_video_with_motion(
                &self.state,
                theme,
                &self.fonts,
                viewport_w,
                viewport_h,
                ambient,
                self.active_field == ActiveTextField::NewVideoPrompt,
                popover_t,
                Some(&focus_handler),
                Some(&stage_handler),
            )
        };
        if self.state.home_vault_open || vault_t > 0.01 {
            let entity = cx.entity().clone();
            let sheet = render_home_vault_sheet_with_focus(
                &self.state,
                theme,
                &self.fonts,
                viewport_w,
                viewport_h,
                vault_t.max(if self.state.home_vault_open {
                    0.05
                } else {
                    0.0
                }),
                self.active_field == ActiveTextField::ProjectsSearch,
                move |event, _window, cx| {
                    entity.update(cx, |view, cx| {
                        view.handle_projects_event(event, cx);
                        cx.notify();
                    });
                },
            );
            return div()
                .size_full()
                .relative()
                .child(
                    div()
                        .size_full()
                        .opacity((1.0 - vault_t * 1.6).max(0.0))
                        .child(home_el),
                )
                .child(sheet)
                .into_any_element();
        }
        home_el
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
        if left.home_vault_open {
            // The videos page has replaced Home: nothing of Home shows under it.
            return render_home_vault_sheet_with_focus(
                left,
                theme,
                &self.fonts,
                viewport_w,
                viewport_h,
                1.0,
                false,
                ignore,
            )
            .into_any_element();
        }
        render_new_video_with_motion(
            left,
            theme,
            &self.fonts,
            viewport_w,
            viewport_h,
            None,
            false,
            0.0,
            None,
            None,
        )
    }
}
