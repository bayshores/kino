//! Where the stage, timeline and side panel go in wide, medium and narrow windows, and the
//! edges between them that can be dragged.

use std::time::Instant;

use gpui::{AnyElement, Context, Window, div, prelude::*, px};

use super::pages::PANEL_SETTLE_PX;
use super::timeline::SHOT_STRIP_TOTAL_H;
use super::{ActiveResize, KinoWorkspaceView, PanelResizeDrag, PanelResizeKind};
use crate::input::ActiveTextField;
use crate::motion::{AnimatedFloat, MotionSpec};
use crate::stage::{StageOptions, TRANSPORT_BELOW_H, render_stage_with_options};
use crate::theme::{Breakpoint, Geometry, KinoTheme};

impl KinoWorkspaceView {
    pub(super) fn apply_panel_resize(
        &mut self,
        kind: PanelResizeKind,
        next: f32,
        viewport_w: f32,
        viewport_h: f32,
    ) {
        let body_h = (viewport_h - Geometry::TOPBAR_H).max(200.0);
        let margin = Geometry::page_margin_for_width(viewport_w);
        let gap = Geometry::panel_gap_for_width(viewport_w);
        let pad_top = if viewport_w >= Geometry::BREAKPOINT_WIDE {
            Geometry::BODY_TOP_PAD
        } else {
            Geometry::BODY_TOP_PAD.min(margin)
        };
        let inner_w = (viewport_w - 2.0 * margin).max(360.0);
        let inner_h = (body_h - pad_top - margin).max(260.0);
        match kind {
            PanelResizeKind::DrawerWidth => {
                let clamped = match Geometry::breakpoint_for_width(viewport_w) {
                    Breakpoint::Wide => Geometry::clamp_drawer_width_wide(Some(next), inner_w, gap),
                    Breakpoint::Medium => {
                        Geometry::clamp_drawer_width_medium(Some(next), inner_w, gap)
                    }
                    Breakpoint::Narrow => {
                        next.clamp(Geometry::DRAWER_MIN_W_MED, Geometry::DRAWER_MAX_W)
                    }
                };
                self.state.panel_sizes.drawer_width = Some(clamped);
            }
            PanelResizeKind::TimelineHeight => {
                let clamped = match Geometry::breakpoint_for_width(viewport_w) {
                    Breakpoint::Wide => {
                        let default_h = Geometry::timeline_height_for_window(viewport_h);
                        Geometry::clamp_timeline_height(
                            Some(next),
                            viewport_h,
                            inner_h,
                            gap,
                            Geometry::STAGE_MIN_H_WIDE,
                            default_h,
                        )
                    }
                    Breakpoint::Medium => {
                        let default_h =
                            Geometry::timeline_height_for_window(viewport_h).min(inner_h * 0.34);
                        let min_stage = if viewport_w < 820.0
                            && self.state.drawer_open
                            && (!self.state.drawer_idle_rail || self.state.drawer_pinned)
                        {
                            180.0 + Geometry::STACKED_DRAWER_MIN_H + gap
                        } else {
                            Geometry::STAGE_MIN_H_MED
                        };
                        Geometry::clamp_timeline_height(
                            Some(next),
                            viewport_h,
                            inner_h,
                            gap,
                            min_stage,
                            default_h,
                        )
                    }
                    Breakpoint::Narrow => {
                        let default_h = Geometry::timeline_height_for_window(viewport_h).min(240.0);
                        Geometry::clamp_timeline_height(
                            Some(next),
                            viewport_h,
                            body_h,
                            10.0,
                            160.0,
                            default_h,
                        )
                    }
                };
                self.state.panel_sizes.timeline_height = Some(clamped);
            }
            PanelResizeKind::StackedDrawerHeight => {
                let default_h = if viewport_w < Geometry::BREAKPOINT_MEDIUM {
                    340.0
                } else {
                    (inner_h * 0.42).clamp(240.0, 290.0)
                };
                let scrollable = viewport_w < Geometry::BREAKPOINT_MEDIUM;
                let timeline_h = if self.state.timeline_open {
                    Geometry::clamp_timeline_height(
                        self.state.panel_sizes.timeline_height,
                        viewport_h,
                        if scrollable { body_h } else { inner_h },
                        if scrollable { 10.0 } else { gap },
                        if scrollable {
                            160.0
                        } else {
                            Geometry::STAGE_MIN_H_MED
                        },
                        Geometry::timeline_height_for_window(viewport_h).min(if scrollable {
                            240.0
                        } else {
                            inner_h * 0.34
                        }),
                    )
                } else {
                    SHOT_STRIP_TOTAL_H
                };
                let clamped = Geometry::clamp_stacked_drawer_height(
                    Some(next),
                    if scrollable { body_h } else { inner_h },
                    timeline_h,
                    if scrollable { 20.0 } else { gap * 2.0 },
                    default_h,
                    scrollable,
                );
                self.state.panel_sizes.stacked_drawer_height = Some(clamped);
            }
            PanelResizeKind::TimelineLabelWidth => {
                let available_w = self.last_timeline_w.max(200.0);
                let default_w = if available_w < 620.0 { 68.0 } else { 84.0 };
                let clamped =
                    Geometry::clamp_timeline_label_width(Some(next), available_w, default_w);
                self.state.panel_sizes.timeline_label_width = Some(clamped);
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

    /// What every layout hands the stage. The first three flags are off here: each layout sets
    /// its own and takes the rest with `..self.stage_options(..)`.
    pub(super) fn stage_options(&self, window_w: f32, redo_popover_t: f32) -> StageOptions {
        StageOptions {
            window_w,
            compact_under_stage: false,
            transport_below_video: false,
            show_voice_caption: false,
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

    /// Wide breakpoint (`w >= 1160px`): left column (`Stage + Voice + Transport + Timeline`)
    /// paired with right-docked 3-View Drawer (`400..520px`, `32px` gap, or `36px` idle rail),
    /// sharing the exact top edge of the video frame and bottom edge of the timeline.
    pub(super) fn render_wide_stage(
        &mut self,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
        body_h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reduce_motion = self.state.settings.reduce_motion;
        let margin = Geometry::page_margin_for_width(viewport_w);
        let gap = Geometry::panel_gap_for_width(viewport_w);
        let pad_top = Geometry::BODY_TOP_PAD;
        self.stage_origin = (margin, Geometry::TOPBAR_H + pad_top);
        let inner_w = (viewport_w - 2.0 * margin).max(400.0);
        let inner_h = (body_h - pad_top - margin).max(260.0);
        let open_timeline_default = Geometry::timeline_height_for_window(viewport_h);
        let open_timeline_h = Geometry::clamp_timeline_height(
            self.state.panel_sizes.timeline_height,
            viewport_h,
            inner_h,
            gap,
            Geometry::STAGE_MIN_H_WIDE,
            open_timeline_default,
        );
        let max_timeline_h =
            Geometry::max_timeline_height(inner_h, gap, Geometry::STAGE_MIN_H_WIDE);
        let timeline_h = self.timeline_height(open_timeline_h, max_timeline_h, window);

        let show_drawer = self.state.drawer_open;
        let idle_rail = self.state.drawer_idle_rail && !self.state.drawer_pinned;

        // `+` grows the stage over the timeline and drawer; `keep` is how much of them is left.
        let keep = 1.0
            - self
                .stage_max_anim
                .sample(window, reduce_motion)
                .clamp(0.0, 1.0);
        let shown = self.timeline_shown(window, reduce_motion);
        let timeline_h = timeline_h * keep * shown;
        let timeline_gap = gap * keep * shown;

        // The stage takes every pixel the timeline leaves: panels fill the page frame.
        let stage_h = (inner_h - timeline_h - timeline_gap).max(200.0);

        let full_drawer_w =
            Geometry::clamp_drawer_width_wide(self.state.panel_sizes.drawer_width, inner_w, gap);
        let drawer_w = self.side_width(full_drawer_w, window) * keep;

        let side_gap = if drawer_w > 1.0 {
            gap * (drawer_w / Geometry::DRAWER_RAIL_W).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let left_col_w = (inner_w - side_gap - drawer_w).max(320.0);
        self.last_timeline_w = left_col_w;
        let toast_right = (viewport_w - (margin + left_col_w)).max(margin);
        let toast_bottom = margin + timeline_h + timeline_gap + TRANSPORT_BELOW_H + 14.0;
        self.toast_stage_box = Some((margin, toast_right, toast_bottom));

        self.redo_popover_anim.animate_popover(
            self.state.redo_popover_open,
            Instant::now(),
            reduce_motion,
        );
        let redo_popover_t = self.redo_popover_anim.sample(window, reduce_motion);
        let aligned_row_h = (stage_h + timeline_gap + timeline_h).min(inner_h);
        let picture = self.stage_picture();
        let stage_el = render_stage_with_options(
            &self.state,
            theme,
            &self.fonts,
            left_col_w,
            stage_h,
            picture,
            StageOptions {
                compact_under_stage: false,
                transport_below_video: false,
                show_voice_caption: drawer_w <= Geometry::DRAWER_RAIL_W + 4.0,
                ..self.stage_options(viewport_w, redo_popover_t)
            },
        );
        let mut left_column = div()
            .relative()
            .w(px(left_col_w))
            .h(px(aligned_row_h))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(timeline_gap))
            .overflow_hidden()
            .child(stage_el);
        if timeline_h >= 1.0 {
            let timeline_el = self.render_timeline_interactive(
                theme,
                left_col_w,
                viewport_w,
                open_timeline_h,
                cx,
            );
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
                    .top(px(stage_h + timeline_gap - Geometry::SPLITTER_HIT_PX * 0.5))
                    .h(px(Geometry::SPLITTER_HIT_PX));
                left_column = left_column.child(splitter);
            }
        }
        self.page_grow_note_to =
            (self.page_grow_note.is_some() && drawer_w > 1.0).then(|| gpui::Bounds {
                origin: gpui::point(
                    px(margin + left_col_w + side_gap + 16.0),
                    px(Geometry::TOPBAR_H + pad_top + 56.0),
                ),
                size: gpui::size(px((drawer_w - 32.0).max(120.0)), px(48.0)),
            });

        let mut row = div()
            .relative()
            .h(px(aligned_row_h))
            .flex()
            .flex_row()
            .items_start()
            .justify_start()
            .gap(px(side_gap))
            .child(left_column);

        if drawer_w > 1.0 {
            let drawer_reveal = self.drawer_reveal.sample(window, reduce_motion);
            let drawer = self.render_gliding_drawer(
                theme,
                (drawer_w, aligned_row_h),
                full_drawer_w,
                drawer_reveal,
                (viewport_w, viewport_h),
                cx,
            );
            // While an opened video grows in, the side panel slides in from the right edge
            // just after the timeline.
            let settle = self.panel_settle(2);
            row = if settle > 0.0 {
                row.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .relative()
                        .left(px(settle * PANEL_SETTLE_PX * 1.4))
                        .opacity(1.0 - settle)
                        .child(drawer),
                )
            } else {
                row.child(drawer)
            };
            if show_drawer && !idle_rail && keep >= 0.99 {
                let hit_w =
                    (side_gap + Geometry::SPLITTER_HIT_PX * 0.5).max(Geometry::SPLITTER_HIT_PX);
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
                    .left(px(left_col_w))
                    .top_0()
                    .w(px(hit_w))
                    .h(px(aligned_row_h));
                row = row.child(splitter);
            }
        }

        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .px(px(margin))
            .pt(px(pad_top))
            .pb(px(margin))
            .flex()
            .items_start()
            .justify_start()
            .overflow_hidden()
            .child(row)
            .into_any_element()
    }

    /// Medium breakpoint (`720px <= w < 1160px`):
    /// - At `w >= 820px` (e.g. `900x700`), pairs the edge-locked Stage + ShotStrip/Timeline column
    ///   beside the 3-View Drawer so the video frame, under-stage controls (`Lock`/`Redo`), shot
    ///   strip, and full unclipped chat conversation all breathe without mismatched stacked widths.
    /// - At `720..819px`, stacks Stage -> ShotStrip/Timeline -> Drawer in one unified width with
    ///   consistent order and animated glides across all channels.
    pub(super) fn render_medium_stage(
        &mut self,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
        body_h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reduce_motion = self.state.settings.reduce_motion;
        let gutter = Geometry::page_margin_for_width(viewport_w);
        let pad_top = Geometry::BODY_TOP_PAD.min(gutter);
        let inner_w = (viewport_w - 2.0 * gutter).max(360.0);
        let inner_h = (body_h - pad_top - gutter).max(260.0);
        let stack_gap = Geometry::panel_gap_for_width(viewport_w);
        self.stage_origin = (gutter, Geometry::TOPBAR_H + pad_top);

        let show_drawer = self.state.drawer_open;
        let idle_rail = self.state.drawer_idle_rail && !self.state.drawer_pinned;

        // The open timeline is drawn at exactly this height, so its bottom edge is never cut.
        let open_timeline_default =
            Geometry::timeline_height_for_window(viewport_h).min(inner_h * 0.34);
        let med_min_stage_h = if viewport_w < 820.0 && show_drawer && !idle_rail {
            180.0 + Geometry::STACKED_DRAWER_MIN_H + stack_gap
        } else {
            Geometry::STAGE_MIN_H_MED
        };
        let open_timeline_h = Geometry::clamp_timeline_height(
            self.state.panel_sizes.timeline_height,
            viewport_h,
            inner_h,
            stack_gap,
            med_min_stage_h,
            open_timeline_default,
        );
        let max_timeline_h = Geometry::max_timeline_height(inner_h, stack_gap, med_min_stage_h);
        let timeline_h = self.timeline_height(open_timeline_h, max_timeline_h, window);

        // `+` grows the stage over the timeline and drawer; `keep` is how much of them is left.
        let keep = 1.0
            - self
                .stage_max_anim
                .sample(window, reduce_motion)
                .clamp(0.0, 1.0);
        let shown = self.timeline_shown(window, reduce_motion);
        let timeline_h = timeline_h * keep * shown;
        let timeline_gap = stack_gap * keep * shown;

        self.redo_popover_anim.animate_popover(
            self.state.redo_popover_open,
            Instant::now(),
            reduce_motion,
        );
        let redo_popover_t = self.redo_popover_anim.sample(window, reduce_motion);

        // Two-column balanced Medium layout for `w >= 820px` (fixes 900x700 clipped chat and
        // mismatched stacked widths cleanly while locking every control to video frame edges).
        if viewport_w >= 820.0 {
            let side_gap = stack_gap;
            let full_drawer_w = Geometry::clamp_drawer_width_medium(
                self.state.panel_sizes.drawer_width,
                inner_w,
                side_gap,
            );
            let animated_drawer_w = self.side_width(full_drawer_w, window) * keep;

            let max_stage_h = (inner_h - timeline_h - timeline_gap).max(200.0);
            let drawer_reserve = if animated_drawer_w > 1.0 {
                side_gap * (animated_drawer_w / Geometry::DRAWER_RAIL_W).clamp(0.0, 1.0)
                    + animated_drawer_w
            } else {
                0.0
            };
            let max_left_w = (inner_w - drawer_reserve).max(360.0);

            let (left_col_w, stage_h) = (max_left_w, max_stage_h);
            self.last_timeline_w = left_col_w;
            let toast_right = (viewport_w - (gutter + left_col_w)).max(gutter);
            let toast_bottom = gutter + timeline_h + timeline_gap + TRANSPORT_BELOW_H + 12.0;
            self.toast_stage_box = Some((gutter, toast_right, toast_bottom));
            let aligned_row_h = (stage_h + timeline_gap + timeline_h).min(inner_h);

            let picture = self.stage_picture();
            let stage_el = render_stage_with_options(
                &self.state,
                theme,
                &self.fonts,
                left_col_w,
                stage_h,
                picture,
                StageOptions {
                    compact_under_stage: true,
                    transport_below_video: false,
                    show_voice_caption: animated_drawer_w <= Geometry::DRAWER_RAIL_W + 4.0,
                    ..self.stage_options(viewport_w, redo_popover_t)
                },
            );
            let mut left_column = div()
                .relative()
                .w(px(left_col_w))
                .h(px(aligned_row_h))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .justify_between()
                .gap(px(timeline_gap))
                .overflow_hidden()
                .child(stage_el);
            if timeline_h >= 1.0 {
                let timeline_el = self.render_timeline_interactive(
                    theme,
                    left_col_w,
                    viewport_w,
                    open_timeline_h,
                    cx,
                );
                left_column = left_column.child(
                    div()
                        .w(px(left_col_w))
                        .h(px(timeline_h))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .child(timeline_el),
                );
                if self.state.timeline_open && self.state.timeline_ready() && keep >= 0.99 {
                    let splitter = self
                        .render_panel_splitter(
                            "medium-timeline-splitter",
                            PanelResizeKind::TimelineHeight,
                            open_timeline_h,
                            false,
                            theme,
                            cx,
                        )
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(stage_h + timeline_gap - Geometry::SPLITTER_HIT_PX * 0.5))
                        .h(px(Geometry::SPLITTER_HIT_PX));
                    left_column = left_column.child(splitter);
                }
            }

            let active_gap = if animated_drawer_w > 1.0 {
                side_gap * (animated_drawer_w / Geometry::DRAWER_RAIL_W).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut row = div()
                .relative()
                .h(px(aligned_row_h))
                .flex()
                .flex_row()
                .items_start()
                .justify_start()
                .gap(px(active_gap))
                .child(left_column);

            if animated_drawer_w > 1.0 {
                let drawer_reveal = self.drawer_reveal.sample(window, reduce_motion);
                row = row.child(self.render_gliding_drawer(
                    theme,
                    (animated_drawer_w, aligned_row_h),
                    full_drawer_w,
                    drawer_reveal,
                    (viewport_w, viewport_h),
                    cx,
                ));
                if show_drawer && !idle_rail && keep >= 0.99 {
                    let hit_w = (active_gap + Geometry::SPLITTER_HIT_PX * 0.5)
                        .max(Geometry::SPLITTER_HIT_PX);
                    let splitter = self
                        .render_panel_splitter(
                            "medium-drawer-splitter",
                            PanelResizeKind::DrawerWidth,
                            full_drawer_w,
                            true,
                            theme,
                            cx,
                        )
                        .absolute()
                        .left(px(left_col_w))
                        .top_0()
                        .w(px(hit_w))
                        .h(px(aligned_row_h));
                    row = row.child(splitter);
                }
            }

            return div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .px(px(gutter))
                .pt(px(pad_top))
                .pb(px(gutter))
                .flex()
                .items_start()
                .justify_start()
                .overflow_hidden()
                .child(row)
                .into_any_element();
        }

        // Compact Medium (`720..819px`): single centered column, consistent order:
        // Stage -> ShotStrip/Timeline -> Drawer, all locked to one exact column width.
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
            stacked_anim.animate_to(stacked_target, Instant::now(), reduce_motion);
        }
        let stacked_open = stacked_anim.sample(window, reduce_motion) * keep;
        let default_drawer_h = (inner_h * 0.42).clamp(240.0, 290.0);
        let gaps_total = timeline_gap + stack_gap * stacked_open;
        let full_drawer_h = Geometry::clamp_stacked_drawer_height(
            self.state.panel_sizes.stacked_drawer_height,
            inner_h,
            timeline_h,
            timeline_gap + stack_gap,
            default_drawer_h,
            false,
        );
        let drawer_h = full_drawer_h * stacked_open;
        let (col_w, stage_h) = (
            inner_w,
            (inner_h - timeline_h - drawer_h - gaps_total).max(180.0),
        );
        self.last_timeline_w = col_w;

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
                transport_below_video: false,
                show_voice_caption: stacked_open <= 0.001,
                ..self.stage_options(viewport_w, redo_popover_t)
            },
        );
        let mut col = div()
            .relative()
            .w(px(col_w))
            .h(px(inner_h))
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(timeline_gap))
            .overflow_hidden()
            .child(stage_el);
        if timeline_h >= 1.0 {
            let timeline_el =
                self.render_timeline_interactive(theme, col_w, viewport_w, open_timeline_h, cx);
            col = col.child(
                div()
                    .w(px(col_w))
                    .h(px(timeline_h))
                    .flex_shrink_0()
                    .overflow_hidden()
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
                    .top(px(stage_h + timeline_gap - Geometry::SPLITTER_HIT_PX * 0.5))
                    .h(px(Geometry::SPLITTER_HIT_PX));
                col = col.child(splitter);
            }
        }

        if stacked_open > 0.001 {
            let drawer_reveal = self.drawer_reveal.sample(window, reduce_motion);
            let drawer_el = self.render_drawer_interactive(
                theme,
                col_w,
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
                    .opacity(stacked_open)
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
                    .top(px(stage_h + timeline_gap + timeline_h + stack_gap
                        - Geometry::SPLITTER_HIT_PX * 0.5))
                    .h(px(Geometry::SPLITTER_HIT_PX));
                col = col.child(splitter);
            }
        }

        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .px(px(gutter))
            .pt(px(pad_top))
            .pb(px(gutter))
            .flex()
            .items_start()
            .justify_center()
            .overflow_hidden()
            .child(col)
            .into_any_element()
    }

    /// Narrow breakpoint (`w < 720px`): single vertical scrolling inner body while Topbar,
    /// StatusBar, and the root window container remain completely fixed (window never scrolls).
    pub(super) fn render_narrow_stage(
        &mut self,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
        body_h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reduce_motion = self.state.settings.reduce_motion;
        let gutter = Geometry::page_margin_for_width(viewport_w);
        let col_w = (viewport_w - 2.0 * gutter).max(280.0);
        self.stage_origin = (gutter, Geometry::TOPBAR_H + 10.0);
        let under_stage_h = TRANSPORT_BELOW_H;
        let natural_frame_h = col_w * (self.state.project.height.max(1) as f32)
            / (self.state.project.width.max(1) as f32);
        let frame_h = natural_frame_h.clamp(160.0, (body_h * 0.44).max(200.0));
        // `+` grows the stage over the timeline and drawer; `keep` is how much of them is left.
        let keep = 1.0
            - self
                .stage_max_anim
                .sample(window, reduce_motion)
                .clamp(0.0, 1.0);
        let max_frame_h = natural_frame_h
            .min(body_h - 20.0 - under_stage_h)
            .max(frame_h);
        let frame_h = frame_h + (max_frame_h - frame_h) * (1.0 - keep);
        let stage_h = frame_h + under_stage_h;

        let open_timeline_default = Geometry::timeline_height_for_window(viewport_h).min(240.0);
        let open_timeline_h = Geometry::clamp_timeline_height(
            self.state.panel_sizes.timeline_height,
            viewport_h,
            body_h,
            10.0,
            160.0,
            open_timeline_default,
        );
        let max_timeline_h = Geometry::max_timeline_height(body_h, 10.0, 160.0);
        let timeline_h = self.timeline_height(open_timeline_h, max_timeline_h, window);
        self.last_timeline_w = col_w;

        self.redo_popover_anim.animate_popover(
            self.state.redo_popover_open,
            Instant::now(),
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
                transport_below_video: true,
                show_voice_caption: !self.state.drawer_open,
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
            .px(px(gutter))
            .py(px(10.0))
            .flex()
            .flex_col()
            .gap(px(10.0 * keep))
            .child(stage_el);
        if timeline_h >= 1.0 {
            let timeline_el =
                self.render_timeline_interactive(theme, col_w, viewport_w, open_timeline_h, cx);
            let mut tl_box = div()
                .relative()
                .w(px(col_w))
                .h(px(timeline_h))
                .flex_shrink_0()
                .overflow_hidden()
                .child(timeline_el);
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
                    .h(px(Geometry::SPLITTER_HIT_PX));
                tl_box = tl_box.child(splitter);
            }
            scroll_body = scroll_body.child(tl_box);
        }

        if self.state.drawer_open && keep > 0.001 {
            let narrow_drawer_h = Geometry::clamp_stacked_drawer_height(
                self.state.panel_sizes.stacked_drawer_height,
                body_h,
                timeline_h,
                20.0,
                340.0,
                true,
            );
            let drawer_reveal = self.drawer_reveal.sample(window, reduce_motion);
            let drawer_el = self.render_drawer_interactive(
                theme,
                col_w,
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
                .opacity(keep)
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

        scroll_body.into_any_element()
    }
}
