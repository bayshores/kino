//! The light behind the window, and the stage's picture with its edges melted into that light.

use std::sync::Arc;

use gpui::{AnyElement, Context, ImageId, RenderImage, Window, div, prelude::*};

use super::KinoWorkspaceView;
use crate::light_field::{Melt, MoodHold, StageFade, StageRect, mood_of, shown_mood};
use crate::stage_frames::melted_picture;
use crate::stage_word::{WORD_STAYS, WordsSaid};
use crate::theme::KinoTheme;

/// The stage's picture with melted edges, kept until another picture takes its place.
pub(super) struct Melted {
    /// The picture it was made from: itself for a frame that was drawn melted.
    pub of: ImageId,
    pub image: Arc<RenderImage>,
    pub fade: StageFade,
    /// The color its right and bottom edge give to the light.
    pub spill: [u8; 3],
}

impl KinoWorkspaceView {
    /// The picture for the stage: the video's latest frame, or, until that is drawn, its card
    /// picture, so an opened video never shows an empty stage first. The live stage gets it with
    /// melted edges; the views that ask something show it whole.
    pub(super) fn stage_picture(&mut self) -> Option<Arc<RenderImage>> {
        let whole = self
            .video_image
            .clone()
            .or_else(|| crate::projects::cached_poster(&self.state.project.id));
        let Some(whole) = whole else {
            self.keep_melted(None);
            return None;
        };
        let fade = self.stage_fade();
        if fade.melt == Melt::None {
            return Some(whole);
        }
        // A frame that was drawn melted stays until the next one is drawn.
        if let Some(kept) = self
            .melted
            .as_ref()
            .filter(|kept| kept.of == whole.id && (kept.fade == fade || kept.image.id == whole.id))
        {
            return Some(kept.image.clone());
        }
        let size = whole.size(0);
        let made = whole.as_bytes(0).and_then(|bgra| {
            melted_picture(
                size.width.0 as u32,
                size.height.0 as u32,
                bgra.to_vec(),
                fade,
            )
        });
        let Some((image, spill)) = made else {
            return Some(whole);
        };
        self.keep_melted(Some(Melted {
            of: whole.id,
            image: image.clone(),
            fade,
            spill,
        }));
        Some(image)
    }

    /// How the picture's edges fade now, while the film stands in its corner, grows or is saved.
    pub(super) fn stage_fade(&self) -> StageFade {
        let now = crate::motion::now();
        StageFade {
            melt: self.stage_melt(),
            open: StageFade::step(self.stage_max_anim.value_at(now)),
            bars: self.film.bars.get(),
            foot: StageFade::step(self.film.saved.value_at(now)),
        }
    }

    /// The light comes up from the dark, once. Only the app's own window calls this, as it opens.
    pub fn rise_from_dark(&mut self) {
        self.light.rise_from_dark();
    }

    /// Which edges of the picture melt: a video that fills its room's width starts in the
    /// window's corner, any other stands in the middle.
    pub(super) fn stage_melt(&self) -> Melt {
        if !self.state.stage_shows_video() {
            Melt::None
        } else if self.stage_frame_place.get().0 > 0.5 {
            Melt::Middle
        } else {
            Melt::Corner
        }
    }

    /// The film starts in the window's corner, so it lies under the window buttons.
    pub(super) fn picture_under_window_buttons(&self) -> bool {
        self.video_on_screen()
            && !self.state.stage_awaiting_visuals()
            && self.stage_melt() == Melt::Corner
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

    /// Puts `next` in place of the melted picture and gives the old one's memory back. A frame
    /// that was drawn melted is the stage's own picture, which is given back where it is replaced.
    pub(super) fn keep_melted(&mut self, next: Option<Melted>) {
        if let Some(old) = std::mem::replace(&mut self.melted, next)
            && old.of != old.image.id
        {
            self.retired_images.push(old.image);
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
            self.melted
                .as_ref()
                .filter(|_| film_shows)
                .map(|melted| melted.spill),
        );
        if film_shows && self.layout_at_rest() {
            let (left, top) = self.stage_origin;
            let (x, y) = self.stage_frame_place.get();
            let (w, h) = self.stage_frame_size.get();
            self.light.set_stage(StageRect::of_window(
                [left + x, top + y, w, h],
                viewport_w,
                viewport_h,
            ));
        }
        let light = self.light.layer(theme, window, cx);
        // A film that plays large has a dark room in both themes; a saved one keeps its light.
        let now = crate::motion::now();
        let grown = if theme.mode.is_dark() || !film_shows {
            0.0
        } else {
            self.stage_max_anim.value_at(now) * (1.0 - self.film.saved.value_at(now))
        };
        if grown < 0.01 {
            return light;
        }
        div()
            .absolute()
            .inset_0()
            .child(light)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(crate::theme::hex(0x0a0d0e).opacity(grown.min(1.0))),
            )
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
