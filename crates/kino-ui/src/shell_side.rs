//! The side panel in the workspace: how wide its box is, how it glides, and the new video's
//! prompt that lands in it. What is inside the panel lives in `drawer.rs`.

use std::time::Instant;

use gpui::{AnyElement, Context, Window, div, prelude::*, px};

use super::{KinoWorkspaceView, PanelResizeKind};
use crate::drawer::{DrawerInputState, render_drawer_with};
use crate::input::ActiveTextField;
use crate::theme::{Geometry, KinoTheme};
use crate::tool_browser::{BrowserView, ToolClip};

/// How the side panel is drawn while its box is `shown_w` wide: the width to lay it out at
/// and its opacity. The rail keeps the box's own width; the full panel keeps `full_w` and
/// fades with how much of it shows.
pub(super) fn gliding_drawer_layout(shown_w: f32, full_w: f32, rail: bool) -> (f32, f32) {
    if rail || full_w <= shown_w {
        (shown_w, 1.0)
    } else {
        (full_w, (shown_w / full_w).clamp(0.0, 1.0))
    }
}

impl KinoWorkspaceView {
    /// How wide the side panel's box is this frame when it docks beside the stage: gliding
    /// between closed (0), the rail and `full_w`, or right at the pointer while its edge is
    /// dragged. The stage's grow (`+`) is not in it; multiply that in after.
    pub(super) fn side_width(&mut self, full_w: f32, window: &mut Window) -> f32 {
        let reduce_motion = self.state.settings.reduce_motion;
        let show_drawer = self.state.drawer_open;
        let idle_rail = self.state.drawer_idle_rail && !self.state.drawer_pinned;
        let target_w = if !show_drawer {
            0.0
        } else if idle_rail {
            Geometry::DRAWER_RAIL_W
        } else {
            full_w
        };

        let drawer_state = (show_drawer, idle_rail);
        let resizing_drawer = self
            .active_resize
            .is_some_and(|r| r.kind == PanelResizeKind::DrawerWidth);
        if resizing_drawer {
            self.last_drawer_state = drawer_state;
            self.drawer_width_anim.snap(target_w);
        } else if drawer_state != self.last_drawer_state {
            self.last_drawer_state = drawer_state;
            self.drawer_width_anim
                .animate_to(target_w, Instant::now(), reduce_motion);
        } else if !self
            .drawer_width_anim
            .value_at(Instant::now(), reduce_motion)
            .1
        {
            self.drawer_width_anim.snap(target_w);
        }
        self.drawer_width_anim
            .sample(window, reduce_motion)
            .max(0.0)
    }

    /// The side panel in a box whose width glides. The panel is laid out at `full_w`, the width
    /// it opens to, and the box clips and fades it, so its text does not re-wrap on the way.
    pub(super) fn render_gliding_drawer(
        &self,
        theme: &KinoTheme,
        (shown_w, height): (f32, f32),
        full_w: f32,
        body_reveal: (f32, f32),
        window: (f32, f32),
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let rail = self.state.drawer_idle_rail && !self.state.drawer_pinned;
        let (layout_w, alpha) = gliding_drawer_layout(shown_w, full_w, rail);
        let drawer_el = self.render_drawer_interactive(theme, layout_w, body_reveal, window, cx);
        div()
            .w(px(shown_w))
            .h(px(height))
            .flex()
            .flex_shrink_0()
            .overflow_hidden()
            .child(
                div()
                    .w(px(layout_w))
                    .h_full()
                    .flex_shrink_0()
                    .opacity(alpha)
                    .child(drawer_el),
            )
    }

    /// `body_reveal` is the fade and rise of the view under the tabs while it changes.
    pub(super) fn render_drawer_interactive(
        &self,
        theme: &KinoTheme,
        width: f32,
        body_reveal: (f32, f32),
        window: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity().clone();
        let tools = BrowserView {
            search_focused: self.active_field == ActiveTextField::ToolSearch,
            cursor: self.tool_cursor,
            hovered: self.tool_hovered,
            clip: self.tool_clip.as_ref().map(ToolClip::now),
            scroll: Some(self.tool_scroll.clone()),
            window,
            ..BrowserView::at_rest(&self.state)
        };
        render_drawer_with(
            &self.state,
            theme,
            &self.fonts,
            width,
            DrawerInputState {
                tools: Some(&tools),
                composer_text: &self.chat_draft,
                composer_focused: self.active_field == ActiveTextField::ChatComposer,
                comment_on_frame: self.comment_on_frame,
                body_reveal: Some(body_reveal),
                activity_filter_focused: self.active_field == ActiveTextField::ActivityFilter,
            },
            move |event, window, cx| {
                entity.update(cx, |view, cx| {
                    view.handle_drawer_event(event, window, cx);
                    cx.notify();
                });
            },
        )
    }

    /// A new video's prompt rising out of the prompt box into the top of the Notes panel,
    /// where it lands as the first note, while the editor grows.
    pub(super) fn flying_note(&self, theme: &KinoTheme) -> Option<AnyElement> {
        let from = self.page_grow_from?;
        let text = self.page_grow_note.clone()?;
        let (t, running) = self.page_grow_anim.value_at(Instant::now(), false);
        if !running {
            return None;
        }
        // Without a side panel to land in, it rises a little and fades where it was.
        let to = self.page_grow_note_to.unwrap_or(gpui::Bounds {
            origin: gpui::point(from.origin.x, from.origin.y - px(40.0)),
            size: from.size,
        });
        let at = crate::motion::grow_window(from, to, t);
        let alpha = ((1.0 - t) / 0.3).clamp(0.0, 1.0);
        Some(
            div()
                .absolute()
                .left(at.origin.x)
                .top(at.origin.y)
                .w(at.size.width)
                .h(at.size.height)
                .rounded(px(crate::motion::lerp(26.0, 12.0, t)))
                .bg(theme.bg1)
                .border_1()
                .border_color(theme.line_soft)
                .px(px(14.0))
                .py(px(10.0))
                .overflow_hidden()
                .opacity(alpha)
                .text_size(px(14.0))
                .text_color(theme.fg0)
                .child(text)
                .into_any_element(),
        )
    }
}
