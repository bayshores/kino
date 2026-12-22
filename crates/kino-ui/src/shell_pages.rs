//! Going from one page to another: noticing the change, and growing an opened video's editor
//! out of what was clicked while the page that was left fades under it.

use gpui::{AnyElement, Window, div, prelude::*, px};

use super::KinoWorkspaceView;
use crate::motion::MotionSpec;
use crate::state::{AppScreen, AppState, SettingsSection, StageMode};
use crate::theme::{Geometry, KinoTheme};

/// What a video's editor grows out of when it opens.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum PageGrowFrom {
    /// A place noted by `motion::remember_place`: a video card's picture
    /// (`projects::card_picture_key`) or Home's prompt box (`HOME_PROMPT_PLACE`).
    Place(String),
    /// What is under the pointer (a menu row).
    Pointer,
}

/// The `motion::remember_place` key of Home's prompt box: a new video grows out of it.
pub const HOME_PROMPT_PLACE: &str = "home-prompt";

/// How far the timeline (and, a little further, the side panel) slides in from its edge as
/// an opened video's editor grows.
pub(super) const PANEL_SETTLE_PX: f32 = 28.0;

/// Size of the rectangle grown out of when the opener's own place is not known (a menu row).
pub(super) const POINTER_GROW_W: f32 = 240.0;
pub(super) const POINTER_GROW_H: f32 = 135.0;

/// The rectangle, in window coordinates, that an opened video's editor grows out of: the
/// card picture or prompt box it came from when that was drawn on screen, otherwise a small
/// 16:9 frame at the pointer.
pub(super) fn page_grow_rect(
    from: &PageGrowFrom,
    pointer: gpui::Point<gpui::Pixels>,
    viewport_w: f32,
    viewport_h: f32,
) -> gpui::Bounds<gpui::Pixels> {
    if let PageGrowFrom::Place(key) = from
        && let Some(place) = crate::motion::remembered_place(key)
    {
        let center = place.center();
        let x = f32::from(center.x);
        let y = f32::from(center.y);
        if (0.0..viewport_w).contains(&x) && (0.0..viewport_h).contains(&y) {
            return place;
        }
    }
    let w = POINTER_GROW_W.min(viewport_w);
    let h = POINTER_GROW_H.min(viewport_h);
    let x = (f32::from(pointer.x) - w * 0.5).clamp(0.0, viewport_w - w);
    let y = (f32::from(pointer.y) - h * 0.5).clamp(0.0, viewport_h - h);
    gpui::Bounds {
        origin: gpui::point(px(x), px(y)),
        size: gpui::size(px(w), px(h)),
    }
}

/// The screen without its section: moving between Settings sections
/// animates only the changed pane (`motion::entrance`), not the whole page.
pub(super) fn page_of(screen: AppScreen) -> AppScreen {
    match screen {
        AppScreen::Settings(_) => AppScreen::Settings(SettingsSection::General),
        other => other,
    }
}

/// What `sync_page_change` compares: the page, and whether it is Home. The stage's other modes are
/// one page, so a question that opens or closes does not fade the video out and in.
pub(super) fn page_key_of(state: &AppState) -> (AppScreen, bool) {
    (
        page_of(state.screen),
        state.stage_mode == StageMode::NewVideo,
    )
}

impl KinoWorkspaceView {
    /// Starts the page and view transitions whenever the screen, filter or drawer tab
    /// changed since the last frame. `viewport` is the window's
    /// width and height.
    pub(super) fn sync_page_change(&mut self, viewport: (f32, f32), window: &Window) {
        let page_key = page_key_of(&self.state);
        if page_key != self.last_page_key {
            self.last_page_key = page_key;
            let opens_editor = page_key.0 == AppScreen::YourVideo && !page_key.1;
            match self.page_grow_pending.take() {
                // A video opened from Home or the videos page grows out of what was clicked
                // instead of fading in.
                Some(from)
                    if opens_editor
                        && !self.state.settings.reduce_motion
                        && self.page_grow_left.is_some() =>
                {
                    self.page_grow_flies = self.state.stage_shows_video()
                        && matches!(&from, PageGrowFrom::Place(key) if key != HOME_PROMPT_PLACE
                            && crate::motion::remembered_place(key).is_some());
                    self.page_grow_from = Some(page_grow_rect(
                        &from,
                        window.mouse_position(),
                        viewport.0,
                        viewport.1,
                    ));
                    self.page_grow_anim.snap(0.0);
                    self.page_grow_anim.animate_to_with_curve(
                        1.0,
                        MotionSpec::PAGE_GROW,
                        crate::motion::EASE_TRAVEL,
                        crate::motion::now(),
                        false,
                    );
                }
                _ => {
                    self.page_grow_left = None;
                    self.page_grow_from = None;
                    self.page_grow_note = None;
                    self.page_reveal.trigger();
                }
            }
        }
        let subview_key = (
            self.state.drawer_tab,
            self.state.projects_filter,
            self.state.projects_trash_tab,
        );
        if subview_key != self.last_subview_key {
            let drawer_changed = subview_key.0 != self.last_subview_key.0;
            let page_sub_changed = subview_key.1 != self.last_subview_key.1
                || subview_key.2 != self.last_subview_key.2;
            self.last_subview_key = subview_key;
            if drawer_changed {
                self.drawer_reveal.trigger();
            }
            // On Home the row of projects follows the filter by itself.
            if page_sub_changed && self.state.screen == AppScreen::Projects {
                self.page_reveal.trigger();
            }
        }
    }

    /// While a video's editor grows out of the card or menu row that opened it, the page that
    /// was left stays under it, still and fading, and the editor shows through a window that
    /// widens from that card to the whole body (`motion::grow_clip`). Otherwise `body` as is.
    pub(super) fn grow_page(
        &mut self,
        body: gpui::Div,
        theme: &KinoTheme,
        viewport_w: f32,
        viewport_h: f32,
        window: &mut Window,
    ) -> AnyElement {
        let Some(from) = self.page_grow_from else {
            return body.into_any_element();
        };
        let reduce_motion = self.state.settings.reduce_motion;
        let t = self.page_grow_anim.sample(window, reduce_motion);
        let left = self.page_grow_left.clone();
        let (true, Some(left)) = (t < 1.0 && !reduce_motion, left) else {
            self.page_grow_from = None;
            self.page_grow_left = None;
            self.page_grow_note = None;
            self.page_grow_note_to = None;
            return body.into_any_element();
        };
        let left_el = crate::motion::settled_entrances(|| {
            crate::ui_rules::without_claims(|| {
                self.render_left_page(&left, theme, viewport_w, viewport_h)
            })
        });
        // The editor starts at the window's top edge, as Home does; the videos page stood under
        // its strip, so it stays where it was on screen.
        let left_top = if left.screen == AppScreen::Projects {
            Geometry::TOPBAR_H
        } else {
            0.0
        };
        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(left_top))
                    .h(px(viewport_h - left_top))
                    .opacity((1.0 - t * 1.4).max(0.0))
                    .child(left_el),
            )
            .child(if self.page_grow_flies {
                // The picture itself flies over this (`home_flights`); the rest fades in.
                body.opacity(((t - 0.15) / 0.6).clamp(0.0, 1.0))
                    .into_any_element()
            } else {
                // No fill or rim: the page grows out of the light, which stays one for both.
                crate::motion::grow_clip(from, t, body).into_any_element()
            })
            .into_any_element()
    }

    /// Whether the opened video's picture is on its way from its card to the stage.
    pub(super) fn picture_flies(&self) -> bool {
        self.page_grow_flies && self.page_grow_from.is_some()
    }

    /// While an opened video's editor grows, how far panel number `order` (1 = the timeline,
    /// 2 = the side panel) still has to slide in from its edge: 1 = all the way, 0 = in place.
    /// Each starts `PANEL_STAGGER` after the one before and all land as the growth ends.
    pub(super) fn panel_settle(&self, order: u32) -> f32 {
        if self.page_grow_from.is_none() {
            return 0.0;
        }
        match self.page_grow_anim.elapsed(crate::motion::now()) {
            Some(elapsed) => {
                crate::motion::panel_settle_left(elapsed, MotionSpec::PANEL_STAGGER * order)
            }
            None => 0.0,
        }
    }
}
