//! The side panel in the workspace: how wide its box is and how it glides. What is
//! inside the panel lives in `drawer.rs`.

use gpui::{AnyElement, Context, PathPromptOptions, Window, div, prelude::*, px};

use super::{KinoWorkspaceView, PanelResizeKind};
use crate::decision::render_panel_question;
use crate::drawer::{
    DrawerInputState, PanelEvent, render_drawer_with, render_panel_problem, render_panel_status,
};
use crate::input::ActiveTextField;
use crate::live_bridge::UiCommand;
use crate::motion::{MotionSpec, entrance};
use crate::stage::FILM_SIDE;
use crate::state::StageMode;
use crate::theme::{Geometry, KinoTheme};
use crate::tool_browser::{BrowserView, ToolClip};
use crate::topbar::{render_panel_head, render_title_pill, title_w};

/// How far the light of a button reaches under it.
const GLOW_ROOM: f32 = 30.0;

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

/// What the side panel holds and how high it is.
#[derive(Clone, Copy)]
pub(super) struct PanelRoom {
    pub(super) height: f32,
    /// Edits and Export are in it; else they float at the window's top right.
    pub(super) head: bool,
    /// Pause and Stop are in it; else they are in the floating row.
    pub(super) controls: bool,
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
                .animate_to(target_w, crate::motion::now(), reduce_motion);
        } else if !self
            .drawer_width_anim
            .value_at(crate::motion::now(), reduce_motion)
            .1
        {
            self.drawer_width_anim.snap(target_w);
        }
        self.drawer_width_anim
            .sample(window, reduce_motion)
            .max(0.0)
    }

    /// The side panel in a box whose width glides: `widths` is the width shown now and the full
    /// width. The panel is laid out at the full one, the width it opens to, and the box clips and fades it, so its text does not re-wrap on the way.
    pub(super) fn render_gliding_drawer(
        &self,
        theme: &KinoTheme,
        (shown_w, full_w): (f32, f32),
        room: PanelRoom,
        body_reveal: (f32, f32),
        window: (f32, f32),
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let rail = self.state.drawer_idle_rail && !self.state.drawer_pinned;
        let (layout_w, alpha) = gliding_drawer_layout(shown_w, full_w, rail);
        let drawer_el =
            self.render_drawer_interactive(theme, layout_w, room, body_reveal, window, cx);
        div()
            .w(px(shown_w))
            .h(px(room.height))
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

    /// The side panel: Edits and Export, the agent's state, an open question, and the
    /// conversation with the composer; or only the rail while it is folded. See
    /// `PanelRoom` for `room`.
    /// `body_reveal` is the fade and rise of the conversation while it changes.
    pub(super) fn render_drawer_interactive(
        &self,
        theme: &KinoTheme,
        width: f32,
        room: PanelRoom,
        body_reveal: (f32, f32),
        window: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rail = (self.state.drawer_idle_rail && !self.state.drawer_pinned)
            || width <= Geometry::DRAWER_RAIL_W + 4.0;
        let entity = cx.entity().clone();
        let on_event = move |event, window: &mut Window, cx: &mut gpui::App| {
            entity.update(cx, |view: &mut Self, cx| {
                view.handle_panel_event(event, window, cx);
                cx.notify();
            });
        };
        // A question about pictures or takes is answered on the stage; the panel asks it.
        let on_stage = matches!(self.state.stage_mode, StageMode::Decision(_));
        let asks = self.state.decision.is_some() && (on_stage || self.state.asks_in_panel());
        let status = (!rail).then(|| {
            // However many agents there are, the conversation keeps its room. In a low panel an
            // open question comes before the agents' rows.
            let team_h = if asks && room.height < 760.0 {
                0.0
            } else {
                (room.height * 0.34).clamp(110.0, 330.0)
            };
            let on_event = on_event.clone();
            render_panel_status(&self.state, theme, team_h, room.controls, on_event)
                .into_any_element()
        });
        let chat = self.render_chat_panel(theme, width, status, body_reveal, window, cx);
        if rail {
            return chat;
        }
        let top = div()
            .id("panel-top")
            .w_full()
            // Whatever stands in it, the conversation and the composer keep their room.
            .flex_shrink(1.0)
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px(px(Geometry::PANEL_PAD))
            // Room for the glow under Export, which this box would cut; it takes none from below.
            .pb(px(GLOW_ROOM))
            .mb(px(-GLOW_ROOM))
            .when(room.head, |top| {
                top.pt(px(Geometry::PANEL_PAD))
                    .child(self.panel_head(theme, false, cx).mb(px(12.0)))
            })
            .flex()
            .flex_col()
            .child(render_panel_problem(&self.state, theme, on_event));
        let question = self
            .state
            .decision
            .as_ref()
            .filter(|_| asks)
            .map(|decision| {
                let id = gpui::SharedString::from(format!("question-in-{}", decision.question));
                let question = div()
                    .id("panel-question")
                    .w_full()
                    // It gives way before the conversation and the composer lose their room.
                    .flex_shrink(1.0)
                    .min_h(px(if on_stage { 60.0 } else { 100.0 }))
                    .overflow_y_scroll()
                    .px(px(Geometry::PANEL_PAD))
                    .pb(px(Geometry::PANEL_PAD))
                    // In a column the box is as tall as its words are once they wrap.
                    .flex()
                    .flex_col()
                    .child(render_panel_question(
                        decision,
                        theme,
                        self.active_field == ActiveTextField::DecisionNote,
                        &self.stage_event_handler(),
                    ));
                entrance(id, question).duration(MotionSpec::REVEAL)
            });
        // While the panel asks, its answers come first: the note box and Pause and Stop stay.
        let part = if asks { 0.34 } else { 0.5 };
        let chat_h = (room.height * part).clamp(212.0, 330.0);
        div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(top)
            .children(question)
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .flex_basis(px(0.0))
                    .min_h(px(chat_h))
                    .flex()
                    .flex_col()
                    .child(chat),
            )
            .into_any_element()
    }

    fn handle_panel_event(
        &mut self,
        event: PanelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PanelEvent::Topbar(event) => self.handle_topbar_event(event, window, cx),
            PanelEvent::Drawer(event) => self.handle_drawer_event(event, window, cx),
            PanelEvent::ClearPreviews => {
                self.state.status_flash = Some("Clearing old previews...".to_string());
                self.send_bridge_cmd(UiCommand::ClearCacheTarget {
                    target: "preview".to_string(),
                });
            }
            PanelEvent::SaveAgain => self.save_again(None),
            PanelEvent::SaveElsewhere => {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Save here".into()),
                });
                cx.spawn(async move |weak, cx| {
                    if let Ok(Ok(Some(paths))) = rx.await
                        && let Some(folder) = paths.into_iter().next()
                    {
                        let _ = weak.update(cx, |view, cx| {
                            // The title names the file; a slash in it would name a folder.
                            let name = view.state.project.title.replace(['/', ':'], "-");
                            view.save_again(Some(folder.join(name.trim())));
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
        }
    }

    /// Exports once more in the last chosen format, into the file `out` when one is given.
    fn save_again(&mut self, out: Option<std::path::PathBuf>) {
        let (label, format, quality) = self
            .last_export
            .clone()
            .unwrap_or_else(|| ("MP4".into(), "mp4".into(), "final".into()));
        let out = out.map(|path| path.display().to_string());
        self.begin_render_to(label, format, quality, out);
    }

    /// Edits and Export; see `topbar::render_panel_head`.
    pub(super) fn panel_head(
        &self,
        theme: &KinoTheme,
        alone: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let entity = cx.entity().clone();
        render_panel_head(&self.state, theme, alone, move |event, window, cx| {
            entity.update(cx, |view, cx| {
                view.handle_topbar_event(event, window, cx);
                cx.notify();
            });
        })
    }

    /// The project's title beside the window buttons, `shown` (0 to 1) while a film grows over it.
    pub(super) fn title_pill(
        &self,
        theme: &KinoTheme,
        window_w: f32,
        shown: f32,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let entity = cx.entity().clone();
        let left = if self.fullscreen {
            FILM_SIDE
        } else {
            Geometry::MAC_LEFT_PAD
        };
        (shown > 0.01).then(|| {
            div()
                .absolute()
                .top(px(Geometry::PANEL_PAD))
                .left(px(left))
                .when(shown < 1.0, |el| el.opacity(shown))
                .child(render_title_pill(
                    &self.state,
                    theme,
                    title_w(window_w),
                    move |event, window, cx| {
                        entity.update(cx, |view, cx| {
                            view.handle_topbar_event(event, window, cx);
                            cx.notify();
                        });
                    },
                ))
        })
    }

    /// The conversation and the composer: the rest of the panel, or its folded rail.
    fn render_chat_panel(
        &self,
        theme: &KinoTheme,
        width: f32,
        status: Option<AnyElement>,
        body_reveal: (f32, f32),
        window: (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity().clone();
        let slash = self.slash_view();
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
                slash: slash.as_ref(),
                composer_text: &self.chat_draft,
                composer_focused: self.active_field == ActiveTextField::ChatComposer,
                comment_on_frame: self.comment_on_frame,
                body_reveal: Some(body_reveal),
                activity_filter_focused: self.active_field == ActiveTextField::ActivityFilter,
            },
            status,
            move |event, window, cx| {
                entity.update(cx, |view, cx| {
                    view.handle_drawer_event(event, window, cx);
                    cx.notify();
                });
            },
        )
    }
}
