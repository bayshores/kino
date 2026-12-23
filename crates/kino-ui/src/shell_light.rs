//! The light behind the window, and the stage's picture with its own light around it.

use std::sync::Arc;

use gpui::{
    AnyElement, Context, ImageId, ObjectFit, RenderImage, Window, div, img, prelude::*, px,
};

use super::KinoWorkspaceView;
use crate::light_field::{MoodHold, StageFade, StageRect, glow_rect, mood_of, shown_mood};
use crate::stage_frames::{LitPicture, lit_picture};
use crate::stage_word::{WORD_STAYS, WordsSaid};
use crate::theme::KinoTheme;

/// The stage's picture, kept until another picture takes its place.
pub(super) struct Lit {
    /// The picture it was made from: itself for a frame that was drawn for the stage.
    of: ImageId,
    fade: StageFade,
    picture: LitPicture,
}

impl Lit {
    pub fn new(of: ImageId, picture: LitPicture, fade: StageFade) -> Self {
        Self { of, fade, picture }
    }
}

/// How strong the video's light is on the light theme's page.
const GLOW_ON_LIGHT: f32 = 0.45;

impl KinoWorkspaceView {
    /// The picture for the stage: the video's latest frame, or, until that is drawn, its card
    /// picture, so an opened video never shows an empty stage first.
    pub(super) fn stage_picture(&mut self) -> Option<Arc<RenderImage>> {
        let whole = self
            .video_image
            .clone()
            .or_else(|| crate::projects::cached_poster(&self.state.project.id));
        let Some(whole) = whole else {
            self.keep_lit(None);
            return None;
        };
        let fade = self.stage_fade();
        // A frame that was drawn for the stage stays until the next one is drawn.
        if let Some(kept) = self.lit.as_ref().filter(|kept| {
            kept.of == whole.id && (kept.fade == fade || kept.picture.image.id == whole.id)
        }) {
            return Some(kept.picture.image.clone());
        }
        let size = whole.size(0);
        let made = whole.as_bytes(0).and_then(|bgra| {
            lit_picture(
                size.width.0 as u32,
                size.height.0 as u32,
                bgra.to_vec(),
                fade,
            )
        });
        let Some(made) = made else {
            return Some(whole);
        };
        let image = made.image.clone();
        self.keep_lit(Some(Lit::new(whole.id, made, fade)));
        Some(image)
    }

    /// How the picture fades now: only the saved film's lower part does.
    pub(super) fn stage_fade(&self) -> StageFade {
        StageFade {
            foot: StageFade::step(self.film.saved.value_at(crate::motion::now())),
        }
    }

    /// The light comes up from the dark, once. Only the app's own window calls this, as it opens.
    pub fn rise_from_dark(&mut self) {
        self.light.rise_from_dark();
    }

    /// The film is grown over the window, so it lies under the window buttons.
    pub(super) fn picture_under_window_buttons(&self) -> bool {
        self.video_on_screen()
            && !self.state.stage_awaiting_visuals()
            && self.stage_max_anim.value_at(crate::motion::now()) > 0.5
    }

    /// Takes over what the person changed in macOS while another app was in front. "Increase
    /// contrast" has no switch in kino; "Reduce transparency" has one, so here only a change on
    /// the Mac counts.
    pub(super) fn follow_mac_accessibility(&mut self) {
        if self.live_bridge.is_none() {
            return;
        }
        let mac = kino_platform::read_display_accessibility();
        self.state.settings.increase_contrast = mac.increase_contrast;
        let before = self
            .mac_reduce_transparency
            .replace(mac.reduce_transparency);
        if before.is_some_and(|before| before != mac.reduce_transparency) {
            self.state.settings.reduce_transparency = mac.reduce_transparency;
        }
    }

    /// Puts `next` in place of the stage's picture and gives the old one's memory back. A frame
    /// that was drawn for the stage is given back where it is replaced.
    pub(super) fn keep_lit(&mut self, next: Option<Lit>) {
        if let Some(old) = std::mem::replace(&mut self.lit, next) {
            self.retired_images.push(old.picture.glow);
            if old.of != old.picture.image.id {
                self.retired_images.push(old.picture.image);
            }
        }
    }

    /// Settles the mood on screen, and plays its word over the stage when it is a new one.
    pub(super) fn settle_mood(&mut self, cx: &mut Context<Self>) {
        let now = crate::motion::now();
        let working = self.state.voice.working || self.state.crew.iter().any(|c| c.working);
        if working {
            self.last_worked = Some(now);
        }
        let rest = self
            .last_worked
            .and_then(|at| MoodHold::WAIT.checked_sub(now.saturating_duration_since(at)));
        self.state.just_worked = rest.is_some_and(|rest| !rest.is_zero());
        let (mood, wait) = self
            .mood_hold
            .step(&self.state.project.id, mood_of(&self.state), now);
        self.state.shown_mood = Some(mood);
        // Nothing else may draw the window when the wait is over.
        let wait = wait.or(rest.filter(|rest| !working && !rest.is_zero()));
        self.mood_task = wait.map(|wait| {
            cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(wait).await;
                let _ = weak.update(cx, |_, cx| cx.notify());
            })
        });
        if let Some(word) = self.words_said.step(&self.state, now) {
            self.stage_word = Some((word, crate::drawer::state_ink(&self.state)));
            self.word_task = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(WORD_STAYS).await;
                let _ = weak.update(cx, |this, cx| {
                    this.stage_word = None;
                    cx.notify();
                });
            }));
        } else if !WordsSaid::may_show(&self.state) {
            self.stage_word = None;
        }
    }

    /// The light for what kino does now, over the full window: the root's first child. Call it
    /// after the body is laid out, which says where the video is.
    pub(super) fn light_layer(
        &mut self,
        theme: &KinoTheme,
        (viewport_w, viewport_h): (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let film_shows = self.video_on_screen()
            && self.state.stage_shows_video()
            && !self.state.stage_awaiting_visuals();
        self.light.set_mood(shown_mood(&self.state));
        self.light.set_spill(
            self.lit
                .as_ref()
                .filter(|_| film_shows)
                .map(|lit| lit.picture.spill),
        );
        let (left, top) = self.stage_origin;
        let (x, y) = self.stage_frame_place.get();
        let (w, h) = self.stage_frame_size.get();
        let place = [left + x, top + y, w, h];
        if film_shows && self.layout_at_rest() {
            self.light
                .set_stage(StageRect::of_window(place, viewport_w, viewport_h));
        }
        let light = self.light.layer(theme, window, cx);
        // A film that plays large has a dark room in both themes; a saved one keeps its light.
        let now = crate::motion::now();
        let grown = if theme.mode.is_dark() || !film_shows {
            0.0
        } else {
            self.stage_max_anim.value_at(now) * (1.0 - self.film.saved.value_at(now))
        };
        let glow = self.lit.as_ref().map(|lit| lit.picture.glow.clone());
        // The saved film's words stand where its lower edge was.
        let most = 1.0 - self.film.saved.value_at(now).clamp(0.0, 1.0);
        // On the light page a dark film's light reads as a heavy shadow, so it is fainter there.
        let most = if theme.mode.is_dark() {
            most
        } else {
            most * (GLOW_ON_LIGHT + (1.0 - GLOW_ON_LIGHT) * grown.clamp(0.0, 1.0))
        };
        let around = crate::motion::presence(
            "stage-glow",
            film_shows && glow.is_some() && !self.stage_picture_away(),
            move |t| {
                let [x, y, w, h] = glow_rect(place);
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .opacity(t * most)
                    .children(glow.map(|glow| img(glow).size_full().object_fit(ObjectFit::Fill)))
            },
        );
        div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .child(light)
            .when(grown >= 0.01, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(crate::theme::hex(0x0a0d0e).opacity(grown.min(1.0))),
                )
            })
            .child(around)
            .into_any_element()
    }

    /// No panel is being dragged or glides: the video has the place it keeps.
    fn layout_at_rest(&self) -> bool {
        let now = crate::motion::now();
        let reduce = self.state.settings.reduce_motion;
        self.active_resize.is_none()
            && !self.stage_max_anim.is_moving()
            && !self.film.saved.is_moving()
            && ![
                &self.drawer_width_anim,
                &self.timeline_height_anim,
                &self.timeline_shown_anim,
            ]
            .into_iter()
            .any(|anim| anim.value_at(now, reduce).1)
    }
}
