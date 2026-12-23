//! The timeline in the workspace: how high its box is and what the shell hands it. What is
//! inside it lives in `timeline.rs`.

use gpui::{AnyElement, Context, Window};

use super::{KinoWorkspaceView, PanelResizeKind};
use crate::theme::KinoTheme;
use crate::timeline::{
    TimelineDragPreview, TimelineEditUi, TimelineFrame, TimelineMarqueeRect, render_timeline,
};
use crate::timeline_glide::TimelineHands;

/// Height of the closed timeline: one strip of shots.
pub(super) const SHOT_STRIP_TOTAL_H: f32 = 50.0;

impl KinoWorkspaceView {
    /// How high the timeline's box is this frame: gliding between the shot strip and
    /// `open_h`, or right at the pointer while its edge is dragged. All three layouts use it.
    /// `max_h` is the most the window has room for. The stage's grow (`+`) and
    /// `timeline_shown` are not in it; multiply them in after.
    pub(super) fn timeline_height(&mut self, open_h: f32, max_h: f32, window: &mut Window) -> f32 {
        let reduce_motion = self.state.settings.reduce_motion;
        // The pictures of a film being saved, and choices, take the open timeline's room.
        let open = self.state.timeline_open
            || self.saving_render().is_some()
            || self.state.picks_on_film();
        let target_h = if open { open_h } else { SHOT_STRIP_TOTAL_H };
        let resizing_timeline = self
            .active_resize
            .is_some_and(|r| r.kind == PanelResizeKind::TimelineHeight);
        if resizing_timeline {
            self.last_timeline_open = open;
            self.timeline_height_anim.snap(target_h);
        } else if open != self.last_timeline_open {
            self.last_timeline_open = open;
            self.timeline_height_anim
                .animate_to(target_h, crate::motion::now(), reduce_motion);
        } else if !self
            .timeline_height_anim
            .value_at(crate::motion::now(), reduce_motion)
            .1
        {
            self.timeline_height_anim.snap(target_h);
        }
        self.timeline_height_anim
            .sample(window, reduce_motion)
            .clamp(
                SHOT_STRIP_TOTAL_H,
                max_h.max(open_h).max(SHOT_STRIP_TOTAL_H),
            )
    }

    /// How much of the timeline to show (0 to 1). A new video with nothing built yet has none;
    /// it glides in with the agent's first edit. Opening another video snaps.
    pub(super) fn timeline_shown(&mut self, window: &mut Window, reduce_motion: bool) -> f32 {
        let target = if self.state.timeline_ready() {
            1.0
        } else {
            0.0
        };
        if self.timeline_shown_for != self.state.project.id {
            self.timeline_shown_for = self.state.project.id.clone();
            self.timeline_shown_anim.snap(target);
        } else {
            self.timeline_shown_anim
                .animate_to(target, crate::motion::now(), reduce_motion);
        }
        self.timeline_shown_anim.sample(window, reduce_motion)
    }

    /// `by` times nearer, from the whole film in view to 32 times the size at rest.
    pub(super) fn zoom_timeline(&mut self, by: f32) {
        let floor = crate::timeline::zoom_floor(
            self.state.project.duration_secs,
            self.timeline_glide.track_w,
        );
        self.timeline_zoom = (self.zoom_aim() * by).clamp(floor, 32.0);
    }

    /// The zoom the timeline belongs at: the person's own, or the whole film while its first
    /// shots are laid out, so the empty ones to come are in view.
    pub(super) fn zoom_aim(&self) -> f32 {
        let laying_out = self.state.scenes.iter().any(|scene| scene.empty);
        if laying_out && self.timeline_zoom == 1.0 {
            let (secs, track_w) = (
                self.state.project.duration_secs,
                self.timeline_glide.track_w,
            );
            crate::timeline::zoom_floor(secs, track_w).max(0.2)
        } else {
            self.timeline_zoom
        }
    }

    pub(super) fn render_timeline_interactive(
        &mut self,
        theme: &KinoTheme,
        available_w: f32,
        panel_h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity().clone();
        let preview = self.timeline_drag.as_ref().map(|d| TimelineDragPreview {
            kind: d.kind.clone(),
            delta_secs: d.delta_secs,
            snap_time: d.snap_time,
            target_shot_index: d.target_shot_index,
        });
        let marquee = self.timeline_marquee.as_ref().map(|m| TimelineMarqueeRect {
            left: m.start_x.min(m.cur_x),
            top: m.start_y.min(m.cur_y),
            right: m.start_x.max(m.cur_x),
            bottom: m.start_y.max(m.cur_y),
        });
        let reduce_motion = self.state.settings.reduce_motion;
        let zoom = self
            .timeline_zoom_anim
            .value_at(crate::motion::now(), reduce_motion)
            .0;
        let ruler_held = crate::timeline::ruler_held();
        if !ruler_held {
            self.timeline_glide.rests_on = None;
        }
        self.timeline_glide.track_w = available_w;
        self.timeline_glide.step(
            &self.state,
            zoom,
            TimelineHands {
                playing: self.state.playing,
                pressed: ruler_held || preview.is_some() || marquee.is_some(),
                preview: preview.as_ref(),
            },
            window,
            reduce_motion,
        );
        render_timeline(
            TimelineFrame {
                state: &self.state,
                theme,
                fonts: &self.fonts,
                glide: &self.timeline_glide,
                width: available_w,
                open: self.film.rows.value_at(crate::motion::now()),
                height: panel_h,
                zoom,
                edit: TimelineEditUi {
                    preview: preview.as_ref(),
                    marquee,
                    context_menu: self.timeline_context_menu.as_ref(),
                    show_selection_bar: self.timeline_selection_active,
                },
            },
            move |event, _window, cx| {
                entity.update(cx, |view, cx| {
                    view.handle_timeline_event(event, cx);
                    cx.notify();
                });
            },
        )
    }
}
