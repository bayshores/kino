//! Where the stage, timeline and side panel go in wide, medium and narrow windows, and the
//! edges between them that can be dragged.

use gpui::{AnyElement, Context, Window, div, prelude::*, px};

use super::pages::PANEL_SETTLE_PX;
use super::side::PanelRoom;
use super::timeline::SHOT_STRIP_TOTAL_H;
use super::{ActiveResize, KinoWorkspaceView, PanelResizeDrag, PanelResizeKind};
use crate::input::ActiveTextField;
use crate::shoot_strips::UNDER_H;
use crate::stage::{
    FILM_SIDE, FILM_TOP, StageOptions, TRANSPORT_BELOW_H, render_stage_with_options, transport_row,
};
use crate::theme::{Breakpoint, Geometry, KinoTheme};

/// Space between the boxes of the scrolling page of a narrow window.
const NARROW_GAP: f32 = 10.0;
/// The least height of the side panel beside the film: its head, a message and the note box.
const PANEL_BESIDE_FILM_MIN_H: f32 = 340.0;
/// The panel ends with the film, over a timeline as wide as the window, only where a question
/// with all its answers fits beside the film; in a lower window it takes the full height.
const PANEL_ENDS_WITH_FILM_H: f32 = 520.0;
/// How near the timeline's height has to be to the one that fits the picture to snap to it.
const TIMELINE_SNAP: f32 = 16.0;

/// How far the side panel stands in from the right: its right edge is then `FILM_SIDE` from the
/// window's, as far as the film is from the left.
const PANEL_IN: f32 = FILM_SIDE - Geometry::PANEL_PAD;

impl KinoWorkspaceView {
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
                    Breakpoint::Medium => (Geometry::STAGE_MIN_H_MED, 0.0),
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
                let timeline_h = if self.state.timeline_open {
                    Geometry::clamp_timeline_height(
                        self.state.panel_sizes.timeline_height,
                        viewport_h,
                        body_h,
                        NARROW_GAP,
                        160.0,
                        Geometry::timeline_height_for_window(viewport_h).min(240.0),
                    )
                } else {
                    SHOT_STRIP_TOTAL_H
                };
                let clamped = Geometry::clamp_stacked_drawer_height(
                    Some(next),
                    body_h,
                    timeline_h,
                    2.0 * NARROW_GAP,
                    340.0,
                    true,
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
            row_apart: false,
            show_voice_caption: false,
            show_safe_area: self.show_safe_area,
            show_grid: self.show_grid,
            show_bounds: self.show_bounds,
            pin_armed: self.comment_on_frame,
            shot_note_draft: Some(self.shot_note_draft.clone()),
            shot_note_focused: self.active_field == ActiveTextField::ShotNote,
            redo_popover_t,
            frame_size: self.stage_frame_size.clone(),
            frame_place: self.stage_frame_place.clone(),
            picture_away: self.stage_picture_away(),
            leaving: self.leaving_picture(),
            word: self.stage_word,
            on_event: Some(self.stage_event_handler()),
        }
    }

    /// Windows from `BREAKPOINT_MEDIUM` up: the video stands under the window buttons, the side
    /// panel beside it, and the transport row and the timeline under both, as wide as the window.
    /// Where that would leave the panel less than `PANEL_ENDS_WITH_FILM_H`, it takes the full
    /// height on the right and the row and the timeline stay under the video.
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
        let across = wide
            && viewport_h - Geometry::EDITOR_TIMELINE_MIN_H - TRANSPORT_BELOW_H
                >= PANEL_ENDS_WITH_FILM_H;
        let sizes = &self.state.panel_sizes;
        let (full_drawer_w, min_stage_h) = if wide {
            (
                Geometry::clamp_drawer_width_wide(
                    Some(sizes.drawer_width.unwrap_or_else(|| {
                        Geometry::drawer_width_beside_film(viewport_w, viewport_h)
                    })),
                    viewport_w,
                    0.0,
                ),
                if across {
                    PANEL_BESIDE_FILM_MIN_H + TRANSPORT_BELOW_H
                } else {
                    Geometry::STAGE_MIN_H_WIDE
                },
            )
        } else {
            (
                Geometry::clamp_drawer_width_medium(sizes.drawer_width, viewport_w, 0.0),
                Geometry::STAGE_MIN_H_MED,
            )
        };
        let mut fits_film =
            Geometry::editor_timeline_height(viewport_h, viewport_w - full_drawer_w);
        if across {
            // The panel keeps its room when it is so wide that the picture gets small.
            fits_film = fits_film.min(viewport_h - min_stage_h);
        }
        let open_timeline_h = Geometry::clamp_timeline_height(
            // A height close to the one that lets the picture fill its column snaps to it.
            sizes
                .timeline_height
                .filter(|h| (h - fits_film).abs() > TIMELINE_SNAP),
            viewport_h,
            viewport_h,
            0.0,
            min_stage_h,
            fits_film,
        );
        let max_timeline_h = Geometry::max_timeline_height(viewport_h, 0.0, min_stage_h);
        let timeline_h = self.timeline_height(open_timeline_h, max_timeline_h, window);
        let timeline_h = self.shoot_height(timeline_h, UNDER_H - TRANSPORT_BELOW_H);

        let show_drawer = self.state.drawer_open;

        // A film that plays grows over the timeline and the panel; `keep` is what is left of them.
        let keep = 1.0
            - self
                .stage_max_anim
                .sample(window, reduce_motion)
                .clamp(0.0, 1.0);
        let timeline_h = timeline_h * self.timeline_shown(window, reduce_motion);
        // What is in the panel stays where it is while the film grows over it.
        let panel_h = if across {
            // The room under the note box lies below the film, so both end on one line.
            (viewport_h - timeline_h - TRANSPORT_BELOW_H).max(200.0) + Geometry::PANEL_PAD
        } else {
            viewport_h
        };
        let timeline_h = timeline_h * keep;
        let stage_h = (viewport_h - timeline_h).max(200.0);

        let drawer_w = self.side_width(full_drawer_w, window) * keep;
        let left_col_w = (viewport_w - drawer_w).max(320.0);
        // The width of what is under the film.
        let under_w = if across { viewport_w } else { left_col_w };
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
        // Edits and Export stay in the panel while it glides and come up at its place as
        // the last of it goes, so they never jump from one place to the other.
        const PANEL_GONE_W: f32 = 36.0;
        let side = ((drawer_w - PANEL_GONE_W)
            / (full_drawer_w * keep.max(0.01) - PANEL_GONE_W).max(1.0))
        .clamp(0.0, 1.0);
        let head_shown = (1.0 - side / 0.35).clamp(0.0, 1.0);
        let head_floats = !show_drawer;
        // The panel and the timeline are gone halfway, so they never stand over the grown film.
        let shown = (keep * 2.0 - 1.0).clamp(0.0, 1.0);
        let row_gone = self.row_gone();
        let picture = self.stage_picture();
        let row_options = self.stage_options(viewport_w, redo_popover_t);
        let transport = self
            .state
            .stage_shows_video()
            .then(|| transport_row(&self.state, theme, under_w, &row_options))
            .flatten()
            .filter(|_| self.shoot_shown() < 0.5);
        let stage_el = render_stage_with_options(
            &self.state,
            theme,
            &self.fonts,
            left_col_w,
            stage_h,
            picture,
            StageOptions {
                compact_under_stage: !wide,
                row_apart: true,
                show_voice_caption: head_floats
                    && keep > 0.5
                    // Only once the panel's own words are gone.
                    && drawer_w <= 1.0
                    && self.agent_acts(),
                ..self.stage_options(viewport_w, redo_popover_t)
            },
        );
        let left_column = div()
            .relative()
            .w(px(left_col_w))
            .h(px(stage_h))
            .flex_shrink_0()
            // The growing film reaches past this column, under the panel that fades away.
            .when(keep >= 1.0, |el| el.overflow_hidden())
            .child(self.stage_or_page(theme, (left_col_w, stage_h), stage_el));

        let mut row = div()
            .relative()
            .w_full()
            .h(px(viewport_h))
            .flex()
            .flex_row()
            .items_start()
            .overflow_hidden()
            .child(left_column);

        if timeline_h >= 1.0 && row_gone <= 0.996 {
            // Its width stays what it is beside the panel, so nothing in it moves as it fades.
            let timeline_w = if across {
                viewport_w
            } else {
                (viewport_w - self.side_width(full_drawer_w, window)).max(320.0)
            };
            let timeline_el =
                self.render_timeline_interactive(theme, timeline_w, open_timeline_h, window, cx);
            let settle = self.panel_settle(1);
            row = row.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(stage_h + settle * PANEL_SETTLE_PX))
                    .w(px(under_w))
                    .h(px(timeline_h))
                    .overflow_hidden()
                    .when(settle > 0.0 || row_gone > 0.0, |el| {
                        el.opacity((1.0 - settle) * (1.0 - row_gone))
                    })
                    .child(timeline_el),
            );
            if self.timeline_resizes() && keep >= 0.99 {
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
                    .w(px(under_w))
                    // Over the edge, so the ruler under it takes every press on it.
                    .top(px(stage_h - Geometry::SPLITTER_HIT_PX))
                    .h(px(Geometry::SPLITTER_HIT_PX));
                row = row.child(splitter);
            }
        }

        if drawer_w > 1.0 {
            let drawer_reveal = self.drawer_reveal.sample(window, reduce_motion);
            let drawer = self.render_gliding_drawer(
                theme,
                (drawer_w, full_drawer_w),
                PanelRoom {
                    height: panel_h,
                    head: true,
                    controls: true,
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
                    .left(px(settle * PANEL_SETTLE_PX * 1.4 - PANEL_IN))
                    .when(settle > 0.0 || shown < 1.0, |el| {
                        el.opacity((1.0 - settle) * shown)
                    })
                    .child(drawer),
            );
            if show_drawer && keep >= 0.99 {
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
                    .h(px(panel_h));
                row = row.child(splitter);
            }
        }
        // Over the panel, so the reasons to redo a shot may open in front of it.
        let under_film = (under_w, open_timeline_h + TRANSPORT_BELOW_H);
        row = row
            .children(transport.map(|transport| {
                div()
                    .absolute()
                    .left_0()
                    .top(px(stage_h - TRANSPORT_BELOW_H))
                    .w(px(under_w))
                    .h(px(TRANSPORT_BELOW_H))
                    .child(transport)
            }))
            .child(self.film_saving(theme, under_film))
            .child(self.film_choices(theme, under_film))
            .children(self.film_shoot(theme, under_film));
        let head_shown = head_shown * shown;
        if head_shown > 0.01 {
            let mut build = || self.floating_head(theme, drawer_w, left_col_w, false, cx);
            // The panel's own row still counts until the last of it is gone.
            let head = if drawer_w > 1.0 {
                crate::ui_rules::without_claims(&mut build)
            } else {
                build()
            };
            row = row.child(head.when(head_shown < 1.0, |el| el.opacity(head_shown)));
        }
        row.children(self.title_pill(theme, (viewport_w, left_col_w), shown, cx))
            .children(self.film_overlay(theme, (viewport_w, viewport_h), window, cx))
            .into_any_element()
    }

    /// The agent works or is paused: worth a word on the video while the panel is shut.
    fn agent_acts(&self) -> bool {
        self.state.voice.working || self.state.held
    }

    /// Edits, Export and what needs the person, at the window's top right: for when the side
    /// panel, their usual place, is shut, folded or under the stage. `right` is what the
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
        let taken = left + pill_w + crate::topbar::title_w(room_w + right);
        let max_w = (room_w - taken - 2.0 * Geometry::PANEL_PAD).max(200.0);
        div()
            .absolute()
            .top(px(Geometry::PANEL_PAD))
            .right(px(right + FILM_SIDE))
            .max_w(px(max_w))
            .child(self.panel_head(&theme.over_picture(), !panel_open, cx))
    }

    /// Narrow windows (`w < 720px`): the video, timeline and side panel under each other on one
    /// page that scrolls; the title and Export stay at the top.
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
        self.stage_origin = (0.0, f32::from(self.narrow_scroll.offset().y));
        let around_film_h = FILM_TOP + TRANSPORT_BELOW_H;
        let natural_frame_h = (col_w - 2.0 * FILM_SIDE) * (self.state.project.height.max(1) as f32)
            / (self.state.project.width.max(1) as f32);
        let frame_h = natural_frame_h.clamp(160.0, (body_h * 0.44).max(200.0));
        // A film that plays grows over the timeline and the panel; `keep` is what is left of them.
        let keep = 1.0
            - self
                .stage_max_anim
                .sample(window, reduce_motion)
                .clamp(0.0, 1.0);
        let stage_h = frame_h + around_film_h;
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
        let timeline_h = self.shoot_height(timeline_h, UNDER_H - TRANSPORT_BELOW_H);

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
                show_voice_caption: !self.state.drawer_open && keep > 0.5 && self.agent_acts(),
                ..self.stage_options(viewport_w, redo_popover_t)
            },
        );
        let timeline_h = timeline_h * keep * self.timeline_shown(window, reduce_motion);

        let mut scroll_body = div()
            .id("narrow-workspace-scroll")
            .track_scroll(&self.narrow_scroll)
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(NARROW_GAP * keep))
            .child(self.stage_or_page(theme, (col_w, stage_h), stage_el));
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
                .child(self.film_saving(theme, (col_w, timeline_h)))
                .child(self.film_choices(theme, (col_w, timeline_h)));
            if self.timeline_resizes() && keep >= 0.99 {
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
            // The filming row has the transport row's place too, over the end of the stage.
            let under_film = (col_w, timeline_h + NARROW_GAP + TRANSPORT_BELOW_H);
            let shoot = self.film_shoot(theme, under_film);
            let both = div().relative().flex_shrink_0().child(tl_box);
            scroll_body = scroll_body.child(both.children(shoot));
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
            .children(self.title_pill(&theme.over_picture(), (viewport_w, col_w), shown, cx))
            .children(self.film_overlay(theme, (viewport_w, viewport_h), window, cx))
            .into_any_element()
    }
}
