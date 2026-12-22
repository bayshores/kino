//! Where the stage, timeline and side panel go in wide, medium and narrow windows, and the
//! edges between them that can be dragged.

use gpui::{AnyElement, Context, Window, div, prelude::*, px};

use super::pages::PANEL_SETTLE_PX;
use super::side::PanelRoom;
use super::timeline::SHOT_STRIP_TOTAL_H;
use super::{ActiveResize, KinoWorkspaceView, PanelResizeDrag, PanelResizeKind};
use crate::input::ActiveTextField;
use crate::motion::{AnimatedFloat, MotionSpec};
use crate::stage::{StageOptions, TRANSPORT_BELOW_H, render_stage_with_options};
use crate::theme::{Breakpoint, Geometry, KinoTheme};

/// The width from which the side panel stands beside the video; below it, it is under it.
pub(super) const SIDE_BY_SIDE_W: f32 = 820.0;
/// Space between the boxes of the scrolling page of a narrow window.
const NARROW_GAP: f32 = 10.0;
/// The room under the window's top right corner while the title and Export stand there, over the
/// video, because the side panel is shut or under the stage.
const FLOATING_HEAD_ROOM: f32 = 66.0;

/// The side panel's own height where it stands under the stage.
fn stacked_panel_default_h(body_h: f32) -> f32 {
    (body_h * 0.42).clamp(240.0, 290.0)
}

impl KinoWorkspaceView {
    /// The least height of the stage in a window where the panel stands under it.
    fn stacked_stage_min_h(&self) -> f32 {
        if self.state.drawer_open && (!self.state.drawer_idle_rail || self.state.drawer_pinned) {
            180.0 + Geometry::STACKED_DRAWER_MIN_H
        } else {
            Geometry::STAGE_MIN_H_MED
        }
    }

    pub(super) fn apply_panel_resize(
        &mut self,
        kind: PanelResizeKind,
        next: f32,
        viewport_w: f32,
        viewport_h: f32,
    ) {
        let body_h = viewport_h;
        match kind {
            PanelResizeKind::DrawerWidth => {
                let clamped = match Geometry::breakpoint_for_width(viewport_w) {
                    Breakpoint::Wide => {
                        Geometry::clamp_drawer_width_wide(Some(next), viewport_w, 0.0)
                    }
                    Breakpoint::Medium => {
                        Geometry::clamp_drawer_width_medium(Some(next), viewport_w, 0.0)
                    }
                    Breakpoint::Narrow => {
                        next.clamp(Geometry::DRAWER_MIN_W_MED, Geometry::DRAWER_MAX_W)
                    }
                };
                self.state.panel_sizes.drawer_width = Some(clamped);
            }
            PanelResizeKind::TimelineHeight => {
                let (min_stage, gap) = match Geometry::breakpoint_for_width(viewport_w) {
                    Breakpoint::Wide => (Geometry::STAGE_MIN_H_WIDE, 0.0),
                    Breakpoint::Medium if viewport_w >= SIDE_BY_SIDE_W => {
                        (Geometry::STAGE_MIN_H_MED, 0.0)
                    }
                    Breakpoint::Medium => (self.stacked_stage_min_h(), 0.0),
                    Breakpoint::Narrow => (160.0, NARROW_GAP),
                };
                let clamped = Geometry::clamp_timeline_height(
                    Some(next),
                    body_h,
                    body_h,
                    gap,
                    min_stage,
                    next,
                );
                self.state.panel_sizes.timeline_height = Some(clamped);
            }
            PanelResizeKind::StackedDrawerHeight => {
                let default_h = if viewport_w < Geometry::BREAKPOINT_MEDIUM {
                    340.0
                } else {
                    stacked_panel_default_h(body_h)
                };
                let scrollable = viewport_w < Geometry::BREAKPOINT_MEDIUM;
                let timeline_h = if self.state.timeline_open {
                    Geometry::clamp_timeline_height(
                        self.state.panel_sizes.timeline_height,
                        viewport_h,
                        body_h,
                        if scrollable { NARROW_GAP } else { 0.0 },
                        if scrollable {
                            160.0
                        } else {
                            Geometry::STAGE_MIN_H_MED
                        },
                        Geometry::timeline_height_for_window(viewport_h).min(if scrollable {
                            240.0
                        } else {
                            body_h * 0.34
                        }),
                    )
                } else {
                    SHOT_STRIP_TOTAL_H
                };
                let clamped = Geometry::clamp_stacked_drawer_height(
                    Some(next),
                    body_h,
                    timeline_h,
                    if scrollable { 2.0 * NARROW_GAP } else { 0.0 },
                    default_h,
                    scrollable,
                );
                self.state.panel_sizes.stacked_drawer_height = Some(clamped);
            }
        }
    }

    fn render_panel_splitter(
        &self,
        id: &'static str,
        kind: PanelResizeKind,
        start_size: f32,
        vertical: bool,
        theme: &KinoTheme,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let active = self.active_resize.is_some_and(|r| r.kind == kind);
        let cursor = if vertical {
            gpui::CursorStyle::ResizeLeftRight
        } else {
            gpui::CursorStyle::ResizeUpDown
        };
        let line = if vertical {
            div().w(px(2.0)).h_full()
        } else {
            div().h(px(2.0)).w_full()
        }
        .bg(if active {
            theme.accent.opacity(0.8)
        } else {
            theme.fg1.opacity(0.35)
        })
        .opacity(if active { 1.0 } else { 0.0 })
        .group_hover(id, |s| s.opacity(1.0));

        div()
            .id(id)
            .group(id)
            .flex()
            .items_center()
            .justify_center()
            .cursor(cursor)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, _window, cx| {
                    if event.click_count == 2 {
                        view.reset_panel_size(kind, cx);
                    } else {
                        let start_pointer = if vertical {
                            f32::from(event.position.x)
                        } else {
                            f32::from(event.position.y)
                        };
                        view.active_resize = Some(ActiveResize {
                            kind,
                            start_pointer,
                            start_size,
                        });
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_drag(
                PanelResizeDrag {
                    kind,
                    start_pointer: 0.0,
                    start_size: 0.0,
                },
                |_, _, _, cx| cx.new(|_| gpui::Empty),
            )
            .child(line)
    }

    /// What every layout hands the stage. The first two flags are off here: each layout sets
    /// its own and takes the rest with `..self.stage_options(..)`.
    pub(super) fn stage_options(&self, window_w: f32, redo_popover_t: f32) -> StageOptions {
        StageOptions {
            window_w,
            compact_under_stage: false,
            grow: self.stage_max_anim.value_at(crate::motion::now()),
            saved: self.film.saved.value_at(crate::motion::now()),
            row_gone: self.row_gone(),
            film_bars: self.film.bars.clone(),
            show_voice_caption: false,
            corner_top: 14.0,
            show_safe_area: self.show_safe_area,
            show_grid: self.show_grid,
            show_bounds: self.show_bounds,
            pin_armed: self.comment_on_frame,
            shot_note_draft: Some(self.shot_note_draft.clone()),
            shot_note_focused: self.active_field == ActiveTextField::ShotNote,
            decision_note_focused: self.active_field == ActiveTextField::DecisionNote,
            redo_popover_t,
            new_video_popover_t: 0.0,
            ambient_surface: None,
            frame_size: self.stage_frame_size.clone(),
            frame_place: self.stage_frame_place.clone(),
            on_event: Some(self.stage_event_handler()),
        }
    }

    /// Windows from `SIDE_BY_SIDE_W` up: the video starts in the window's top left corner, the
    /// transport row and the timeline are under it, and the side panel takes the full height on
    /// the right. No margin, gap or bar: at 1440x940 the video is 1120x630 and the panel 320.
    pub(super) fn render_wide_stage(
        &mut self,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reduce_motion = self.state.settings.reduce_motion;
        self.stage_origin = (0.0, 0.0);
        let wide = viewport_w >= Geometry::BREAKPOINT_WIDE;
        let sizes = &self.state.panel_sizes;
        let (full_drawer_w, min_stage_h) = if wide {
            (
                Geometry::clamp_drawer_width_wide(sizes.drawer_width, viewport_w, 0.0),
                Geometry::STAGE_MIN_H_WIDE,
            )
        } else {
            (
                Geometry::clamp_drawer_width_medium(sizes.drawer_width, viewport_w, 0.0),
                Geometry::STAGE_MIN_H_MED,
            )
        };
        let open_timeline_h = Geometry::clamp_timeline_height(
            sizes.timeline_height,
            viewport_h,
            viewport_h,
            0.0,
            min_stage_h,
            Geometry::editor_timeline_height(viewport_h, viewport_w - full_drawer_w),
        );
        let max_timeline_h = Geometry::max_timeline_height(viewport_h, 0.0, min_stage_h);
        let timeline_h = self.timeline_height(open_timeline_h, max_timeline_h, window);

        let show_drawer = self.state.drawer_open;
        let idle_rail = self.state.drawer_idle_rail && !self.state.drawer_pinned;

        // A film that plays grows over the timeline and the panel; `keep` is what is left of them.
        let keep = 1.0
            - self
                .stage_max_anim
                .sample(window, reduce_motion)
                .clamp(0.0, 1.0);
        let timeline_h = timeline_h * keep * self.timeline_shown(window, reduce_motion);
        let stage_h = (viewport_h - timeline_h).max(200.0);

        let drawer_w = self.side_width(full_drawer_w, window) * keep;
        let left_col_w = (viewport_w - drawer_w).max(320.0);
        self.toast_stage_box = Some((
            0.0,
            viewport_w - left_col_w,
            // Above the bar of a grown film.
            timeline_h + TRANSPORT_BELOW_H + 14.0 + 40.0 * (1.0 - keep),
        ));

        self.redo_popover_anim.animate_popover(
            self.state.redo_popover_open,
            crate::motion::now(),
            reduce_motion,
        );
        let redo_popover_t = self.redo_popover_anim.sample(window, reduce_motion);
        let head_floats = !show_drawer || idle_rail;
        // The panel and the timeline are gone halfway, so they never stand over the grown film.
        let shown = (keep * 2.0 - 1.0).clamp(0.0, 1.0);
        let row_gone = self.row_gone();
        let picture = self.stage_picture();
        let stage_el = render_stage_with_options(
            &self.state,
            theme,
            &self.fonts,
            left_col_w,
            stage_h,
            picture,
            StageOptions {
                compact_under_stage: !wide,
                show_voice_caption: head_floats
                    && keep > 0.5
                    && drawer_w <= Geometry::DRAWER_RAIL_W + 4.0,
                corner_top: if head_floats {
                    FLOATING_HEAD_ROOM
                } else {
                    14.0
                },
                ..self.stage_options(viewport_w, redo_popover_t)
            },
        );
        let mut left_column = div()
            .relative()
            .w(px(left_col_w))
            .h(px(viewport_h))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(stage_el);
        if timeline_h >= 1.0 && row_gone > 0.996 {
            left_column = left_column.child(div().h(px(timeline_h)).flex_shrink_0());
        } else if timeline_h >= 1.0 {
            // Its width stays what it is beside the panel, so nothing in it moves as it fades.
            let timeline_w = (viewport_w - self.side_width(full_drawer_w, window)).max(320.0);
            let timeline_el =
                self.render_timeline_interactive(theme, timeline_w, open_timeline_h, window, cx);
            let settle = self.panel_settle(1);
            left_column = left_column.child(
                div()
                    .w(px(left_col_w))
                    .h(px(timeline_h))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .when(settle > 0.0, |el| {
                        el.relative()
                            .top(px(settle * PANEL_SETTLE_PX))
                            .opacity(1.0 - settle)
                    })
                    .when(row_gone > 0.0, |el| el.opacity(1.0 - row_gone))
                    .child(timeline_el),
            );
            if self.state.timeline_open && self.state.timeline_ready() && keep >= 0.99 {
                let splitter = self
                    .render_panel_splitter(
                        "wide-timeline-splitter",
                        PanelResizeKind::TimelineHeight,
                        open_timeline_h,
                        false,
                        theme,
                        cx,
                    )
                    .absolute()
                    .left_0()
                    .right_0()
                    // Over the edge, so the ruler under it takes every press on it.
                    .top(px(stage_h - Geometry::SPLITTER_HIT_PX))
                    .h(px(Geometry::SPLITTER_HIT_PX));
                left_column = left_column.child(splitter);
            }
        }
        left_column = left_column
            .child(self.film_saving(theme, (left_col_w, open_timeline_h + TRANSPORT_BELOW_H)));
        self.page_grow_note_to =
            (self.page_grow_note.is_some() && drawer_w > 1.0).then(|| gpui::Bounds {
                origin: gpui::point(px(left_col_w + 16.0), px(FLOATING_HEAD_ROOM)),
                size: gpui::size(px((drawer_w - 32.0).max(120.0)), px(48.0)),
            });

        let mut row = div()
            .relative()
            .w_full()
            .h(px(viewport_h))
            .flex()
            .flex_row()
            .items_start()
            .overflow_hidden()
            .child(left_column);

        if drawer_w > 1.0 {
            let drawer_reveal = self.drawer_reveal.sample(window, reduce_motion);
            let drawer = self.render_gliding_drawer(
                theme,
                (drawer_w, full_drawer_w),
                PanelRoom {
                    height: viewport_h,
                    head: !head_floats,
                    controls: !head_floats,
                },
                drawer_reveal,
                (viewport_w, viewport_h),
                cx,
            );
            // While an opened video grows in, the side panel slides in from the right edge
            // just after the timeline.
            let settle = self.panel_settle(2);
            row = row.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .relative()
                    .left(px(settle * PANEL_SETTLE_PX * 1.4))
                    .when(settle > 0.0 || shown < 1.0, |el| {
                        el.opacity((1.0 - settle) * shown)
                    })
                    .child(drawer),
            );
            if show_drawer && !idle_rail && keep >= 0.99 {
                let splitter = self
                    .render_panel_splitter(
                        "wide-drawer-splitter",
                        PanelResizeKind::DrawerWidth,
                        full_drawer_w,
                        true,
                        theme,
                        cx,
                    )
                    .absolute()
                    .left(px(left_col_w - Geometry::SPLITTER_HIT_PX * 0.5))
                    .top_0()
                    .w(px(Geometry::SPLITTER_HIT_PX))
                    .h(px(viewport_h));
                row = row.child(splitter);
            }
        }
        if head_floats && shown > 0.01 {
            let head = self.floating_head(theme, drawer_w, left_col_w, false, cx);
            row = row.child(head.when(shown < 1.0, |el| el.opacity(shown)));
        }
        row.children(self.film_overlay(theme, (viewport_w, viewport_h), window, cx))
            .into_any_element()
    }

    /// The title, Export and what needs the person, over the video's top right corner: for when
    /// the side panel, their usual place, is shut, folded or under the stage. `right` is what the
    /// panel's rail takes there.
    fn floating_head(
        &self,
        theme: &KinoTheme,
        right: f32,
        room_w: f32,
        panel_open: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (left, _, pill_w, _) = crate::cinema::TRAFFIC_PILL;
        let max_w = (room_w - left - pill_w - 2.0 * Geometry::PANEL_PAD).max(200.0);
        div()
            .absolute()
            .top(px(Geometry::PANEL_PAD))
            .right(px(right + Geometry::PANEL_PAD))
            .max_w(px(max_w))
            .child(self.panel_head(theme, !panel_open, cx))
    }

    /// The window from `BREAKPOINT_MEDIUM` to `SIDE_BY_SIDE_W`: the video, the timeline and the
    /// side panel under each other, all as wide as the window.
    pub(super) fn render_medium_stage(
        &mut self,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reduce_motion = self.state.settings.reduce_motion;
        self.stage_origin = (0.0, 0.0);
        let show_drawer = self.state.drawer_open;
        let idle_rail = self.state.drawer_idle_rail && !self.state.drawer_pinned;

        // The open timeline is drawn at exactly this height, so its bottom edge is never cut.
        let min_stage_h = self.stacked_stage_min_h();
        let open_timeline_h = Geometry::clamp_timeline_height(
            self.state.panel_sizes.timeline_height,
            viewport_h,
            viewport_h,
            0.0,
            min_stage_h,
            Geometry::timeline_height_for_window(viewport_h).min(viewport_h * 0.34),
        );
        let max_timeline_h = Geometry::max_timeline_height(viewport_h, 0.0, min_stage_h);
        let timeline_h = self.timeline_height(open_timeline_h, max_timeline_h, window);

        // A film that plays grows over the timeline and the panel; `keep` is what is left of them.
        let keep = 1.0
            - self
                .stage_max_anim
                .sample(window, reduce_motion)
                .clamp(0.0, 1.0);
        let timeline_h = timeline_h * keep * self.timeline_shown(window, reduce_motion);
        let shown = (keep * 2.0 - 1.0).clamp(0.0, 1.0);
        let row_gone = self.row_gone();

        self.redo_popover_anim.animate_popover(
            self.state.redo_popover_open,
            crate::motion::now(),
            reduce_motion,
        );
        let redo_popover_t = self.redo_popover_anim.sample(window, reduce_motion);

        let show_stacked_drawer = show_drawer && !idle_rail;
        // The panel under the stage opens and closes by height, at its full layout.
        let stacked_target = if show_stacked_drawer { 1.0 } else { 0.0 };
        let stacked_anim = self
            .stacked_drawer_anim
            .get_or_insert_with(|| AnimatedFloat::settled(stacked_target, MotionSpec::PANEL_GLIDE));
        let resizing_stacked = self
            .active_resize
            .is_some_and(|r| r.kind == PanelResizeKind::StackedDrawerHeight);
        if resizing_stacked {
            stacked_anim.snap(stacked_target);
        } else {
            stacked_anim.animate_to(stacked_target, crate::motion::now(), reduce_motion);
        }
        let stacked_open = stacked_anim.sample(window, reduce_motion) * keep;
        let full_drawer_h = Geometry::clamp_stacked_drawer_height(
            self.state.panel_sizes.stacked_drawer_height,
            viewport_h,
            timeline_h,
            0.0,
            stacked_panel_default_h(viewport_h),
            false,
        );
        let drawer_h = full_drawer_h * stacked_open;
        let (col_w, stage_h) = (viewport_w, (viewport_h - timeline_h - drawer_h).max(180.0));

        self.toast_stage_box = Some((0.0, 0.0, 84.0));
        let picture = self.stage_picture();
        let stage_el = render_stage_with_options(
            &self.state,
            theme,
            &self.fonts,
            col_w,
            stage_h,
            picture,
            StageOptions {
                compact_under_stage: true,
                show_voice_caption: stacked_open <= 0.001 && keep > 0.5,
                corner_top: FLOATING_HEAD_ROOM,
                ..self.stage_options(viewport_w, redo_popover_t)
            },
        );
        let mut col = div()
            .relative()
            .w(px(col_w))
            .h(px(viewport_h))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(stage_el);
        if timeline_h >= 1.0 && row_gone > 0.996 {
            col = col.child(div().h(px(timeline_h)).flex_shrink_0());
        } else if timeline_h >= 1.0 {
            let timeline_el =
                self.render_timeline_interactive(theme, col_w, open_timeline_h, window, cx);
            col = col.child(
                div()
                    .w(px(col_w))
                    .h(px(timeline_h))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .when(row_gone > 0.0, |el| el.opacity(1.0 - row_gone))
                    .child(timeline_el),
            );
            if self.state.timeline_open && self.state.timeline_ready() && keep >= 0.99 {
                let splitter = self
                    .render_panel_splitter(
                        "compact-timeline-splitter",
                        PanelResizeKind::TimelineHeight,
                        open_timeline_h,
                        false,
                        theme,
                        cx,
                    )
                    .absolute()
                    .left_0()
                    .right_0()
                    // Over the edge, so the ruler under it takes every press on it.
                    .top(px(stage_h - Geometry::SPLITTER_HIT_PX))
                    .h(px(Geometry::SPLITTER_HIT_PX));
                col = col.child(splitter);
            }
        }

        if stacked_open > 0.001 {
            let drawer_reveal = self.drawer_reveal.sample(window, reduce_motion);
            let drawer_el = self.render_drawer_interactive(
                theme,
                col_w,
                PanelRoom {
                    height: full_drawer_h,
                    head: false,
                    controls: show_stacked_drawer,
                },
                drawer_reveal,
                (viewport_w, viewport_h),
                cx,
            );
            col = col.child(
                div()
                    .w(px(col_w))
                    .h(px(drawer_h))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .opacity(stacked_open * shown)
                    .child(
                        div()
                            .w(px(col_w))
                            .h(px(full_drawer_h))
                            .flex_shrink_0()
                            .child(drawer_el),
                    ),
            );
            if show_stacked_drawer && stacked_open >= 0.99 && keep >= 0.99 {
                let splitter = self
                    .render_panel_splitter(
                        "compact-drawer-splitter",
                        PanelResizeKind::StackedDrawerHeight,
                        full_drawer_h,
                        false,
                        theme,
                        cx,
                    )
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(stage_h + timeline_h - Geometry::SPLITTER_HIT_PX * 0.5))
                    .h(px(Geometry::SPLITTER_HIT_PX));
                col = col.child(splitter);
            }
        }

        col = col.child(
            div()
                .absolute()
                .left_0()
                .bottom(px(drawer_h))
                .w(px(col_w))
                .h(px(open_timeline_h + TRANSPORT_BELOW_H))
                .child(self.film_saving(theme, (col_w, open_timeline_h + TRANSPORT_BELOW_H))),
        );
        if shown > 0.01 {
            let head = self.floating_head(theme, 0.0, col_w, show_stacked_drawer, cx);
            col = col.child(head.when(shown < 1.0, |el| el.opacity(shown)));
        }
        col.children(self.film_overlay(theme, (viewport_w, viewport_h), window, cx))
            .into_any_element()
    }

    /// Narrow windows (`w < 720px`): the video, timeline and side panel under each other on one
    /// page that scrolls; the title and Export stay in the top right corner.
    pub(super) fn render_narrow_stage(
        &mut self,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reduce_motion = self.state.settings.reduce_motion;
        let (body_h, col_w) = (viewport_h, viewport_w);
        self.stage_origin = (0.0, 0.0);
        let under_stage_h = TRANSPORT_BELOW_H;
        let natural_frame_h = col_w * (self.state.project.height.max(1) as f32)
            / (self.state.project.width.max(1) as f32);
        let frame_h = natural_frame_h.clamp(160.0, (body_h * 0.44).max(200.0));
        // A film that plays grows over the timeline and the panel; `keep` is what is left of them.
        let keep = 1.0
            - self
                .stage_max_anim
                .sample(window, reduce_motion)
                .clamp(0.0, 1.0);
        let stage_h = frame_h + under_stage_h;
        let stage_h = stage_h + (body_h - stage_h) * (1.0 - keep);
        let shown = (keep * 2.0 - 1.0).clamp(0.0, 1.0);
        let row_gone = self.row_gone();

        let open_timeline_default = Geometry::timeline_height_for_window(viewport_h).min(240.0);
        let open_timeline_h = Geometry::clamp_timeline_height(
            self.state.panel_sizes.timeline_height,
            viewport_h,
            body_h,
            NARROW_GAP,
            160.0,
            open_timeline_default,
        );
        let max_timeline_h = Geometry::max_timeline_height(body_h, NARROW_GAP, 160.0);
        let timeline_h = self.timeline_height(open_timeline_h, max_timeline_h, window);

        self.redo_popover_anim.animate_popover(
            self.state.redo_popover_open,
            crate::motion::now(),
            reduce_motion,
        );
        let redo_popover_t = self.redo_popover_anim.sample(window, reduce_motion);

        self.toast_stage_box = Some((0.0, 0.0, 84.0));
        let picture = self.stage_picture();
        let stage_el = render_stage_with_options(
            &self.state,
            theme,
            &self.fonts,
            col_w,
            stage_h,
            picture,
            StageOptions {
                compact_under_stage: true,
                show_voice_caption: !self.state.drawer_open && keep > 0.5,
                corner_top: FLOATING_HEAD_ROOM,
                ..self.stage_options(viewport_w, redo_popover_t)
            },
        );
        let timeline_h = timeline_h * keep * self.timeline_shown(window, reduce_motion);

        let mut scroll_body = div()
            .id("narrow-workspace-scroll")
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(NARROW_GAP * keep))
            .child(stage_el);
        if timeline_h >= 1.0 {
            let timeline_el =
                self.render_timeline_interactive(theme, col_w, open_timeline_h, window, cx);
            let mut tl_box = div()
                .relative()
                .w(px(col_w))
                .h(px(timeline_h))
                .flex_shrink_0()
                .overflow_hidden()
                .child(
                    div()
                        .size_full()
                        .when(row_gone > 0.0, |el| el.opacity(1.0 - row_gone))
                        .child(timeline_el),
                )
                .child(self.film_saving(theme, (col_w, timeline_h)));
            if self.state.timeline_open && self.state.timeline_ready() && keep >= 0.99 {
                let splitter = self
                    .render_panel_splitter(
                        "narrow-timeline-splitter",
                        PanelResizeKind::TimelineHeight,
                        open_timeline_h,
                        false,
                        theme,
                        cx,
                    )
                    .absolute()
                    .left_0()
                    .right_0()
                    .top_0()
                    .h(px(Geometry::SPLITTER_HIT_PX * 0.5));
                tl_box = tl_box.child(splitter);
            }
            scroll_body = scroll_body.child(tl_box);
        }

        if self.state.drawer_open && keep > 0.001 {
            let narrow_drawer_h = Geometry::clamp_stacked_drawer_height(
                self.state.panel_sizes.stacked_drawer_height,
                body_h,
                timeline_h,
                2.0 * NARROW_GAP,
                340.0,
                true,
            );
            let drawer_reveal = self.drawer_reveal.sample(window, reduce_motion);
            let drawer_el = self.render_drawer_interactive(
                theme,
                col_w,
                PanelRoom {
                    height: narrow_drawer_h,
                    head: false,
                    controls: true,
                },
                drawer_reveal,
                (viewport_w, viewport_h),
                cx,
            );
            let mut drawer_box = div()
                .relative()
                .w(px(col_w))
                .h(px(narrow_drawer_h * keep))
                .flex_shrink_0()
                .overflow_hidden()
                .opacity(shown)
                .child(div().w(px(col_w)).h(px(narrow_drawer_h)).child(drawer_el));
            if keep >= 0.99 {
                let splitter = self
                    .render_panel_splitter(
                        "narrow-drawer-splitter",
                        PanelResizeKind::StackedDrawerHeight,
                        narrow_drawer_h,
                        false,
                        theme,
                        cx,
                    )
                    .absolute()
                    .left_0()
                    .right_0()
                    .top_0()
                    .h(px(Geometry::SPLITTER_HIT_PX));
                drawer_box = drawer_box.child(splitter);
            }
            scroll_body = scroll_body.child(drawer_box);
        }

        let drawer_open = self.state.drawer_open;
        div()
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .child(scroll_body)
            .when(shown > 0.01, |el| {
                let head = self.floating_head(theme, 0.0, col_w, drawer_open, cx);
                el.child(head.when(shown < 1.0, |el| el.opacity(shown)))
            })
            .children(self.film_overlay(theme, (viewport_w, viewport_h), window, cx))
            .into_any_element()
    }
}
