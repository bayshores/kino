//! The light behind the window, and the stage's picture with its edges melted into that light.

use std::sync::Arc;
use std::time::Instant;

use gpui::{AnyElement, Context, ImageId, RenderImage, Window};

use super::KinoWorkspaceView;
use crate::light_field::{StageRect, mood_of};
use crate::stage_frames::melted_picture;
use crate::state::StageMode;
use crate::theme::KinoTheme;

/// The stage's picture with melted edges, kept until another picture takes its place.
pub(super) struct Melted {
    /// The picture it was made from: itself for a frame that was drawn melted.
    pub of: ImageId,
    pub image: Arc<RenderImage>,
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
        if self.state.stage_mode != StageMode::Live {
            return Some(whole);
        }
        if let Some(kept) = self.melted.as_ref().filter(|kept| kept.of == whole.id) {
            return Some(kept.image.clone());
        }
        let size = whole.size(0);
        let made = whole.as_bytes(0).and_then(|bgra| {
            melted_picture(size.width.0 as u32, size.height.0 as u32, bgra.to_vec())
        });
        let Some((image, spill)) = made else {
            return Some(whole);
        };
        self.keep_melted(Some(Melted {
            of: whole.id,
            image: image.clone(),
            spill,
        }));
        Some(image)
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
            && self.state.stage_mode == StageMode::Live
            && !self.state.stage_awaiting_visuals();
        self.light.set_mood(mood_of(&self.state));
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
        self.light.layer(theme, window, cx)
    }

    /// No panel is being dragged or glides: the video has the place it keeps.
    fn layout_at_rest(&self) -> bool {
        let now = Instant::now();
        let reduce = self.state.settings.reduce_motion;
        self.active_resize.is_none()
            && ![
                Some(&self.drawer_width_anim),
                Some(&self.timeline_height_anim),
                Some(&self.timeline_shown_anim),
                Some(&self.stage_max_anim),
                self.stacked_drawer_anim.as_ref(),
            ]
            .into_iter()
            .flatten()
            .any(|anim| anim.value_at(now, reduce).1)
    }
}
