//! kino films a page or an app for this video (`kino_agent::shoot`): which picture is on the stage,
//! where kino's pointer is, and what the strips show. What the buttons do is in
//! `shell_shoot_steer.rs`, how it looks in `stage_shoot.rs`, `shoot_row.rs`, `shoot_strips.rs` and
//! `shoot_address.rs`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Context, Div, IntoElement, RenderImage, Subscription, Task, Window, div, prelude::*, px,
};
use kino_agent::shoot_screen::{ShootHand, ShootNow, ShootScreen};

use super::light::film_shadow;
use super::{KinoWorkspaceView, bgra_to_render_image};
use crate::choice_clips::{ChoiceClips, ChoiceFrame};
use crate::input::ActiveTextField;
use crate::live_bridge::LiveDesktopBridge;
use crate::motion::{MotionSpec, SoftValue, now, since};
use crate::shoot_address::Address;
use crate::shoot_row::{Camera, camera};
use crate::shoot_strips::{Film, Strip};
use crate::stage_shoot::{PagePart, Pointer, StageWords};
use crate::state::{FilmMoment, FilmScene};
use crate::theme::KinoTheme;

/// How often the window asks for the next picture while a clip is filmed, and else for the words.
const FILM_STEP: Duration = Duration::from_millis(33);
const WORDS_STEP: Duration = Duration::from_millis(120);
const DISSOLVE: Duration = Duration::from_millis(300);
/// Width of the picture in a clip's strip.
const STRIP_W: u32 = 480;
/// Pictures of a filmed clip in its strip.
const STRIP_PICTURES: usize = 3;

/// Keeps the live picture on, and turns it off when it goes, also with a closed window.
struct Watch(LiveDesktopBridge);

impl Watch {
    fn new(bridge: LiveDesktopBridge) -> Self {
        bridge.watch_filming(true);
        Self(bridge)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.0.watch_filming(false);
    }
}

/// A filmed clip that has the stage.
struct ClipOnStage {
    id: String,
    /// It plays; else a picture of it stands still.
    plays: bool,
    _clips: ChoiceClips,
    _frames: Task<()>,
}

/// What the window keeps while kino films.
pub(super) struct ShootView {
    /// 1 = the page has the stage, and its clips the timeline's place.
    shown: SoftValue,
    /// The screen as it was last, for the way out.
    last: Option<FilmScene>,
    /// What is on the stage: the page, or a filmed clip.
    picture: Option<Arc<RenderImage>>,
    /// The page: a live picture while the camera runs, else what the agent saw last.
    page: Option<Arc<RenderImage>>,
    clip: Option<ClipOnStage>,
    leaving: Option<(Arc<RenderImage>, SoftValue)>,
    /// The picture of the page is a live one of the running clip.
    live: bool,
    looks: u32,
    /// Where the pointer sets off, and when.
    from: (f64, f64),
    set_off: Instant,
    /// How much of the running clip is done.
    share: SoftValue,
    /// The first picture of the running clip, and the clips' own once they are filmed.
    first: Option<Arc<RenderImage>>,
    strips: Vec<(String, Vec<Arc<RenderImage>>)>,
    strip_job: Option<Task<()>>,
    /// The live picture is on.
    watching: Option<Watch>,
    task: Option<Task<()>>,
    look_job: Option<Task<()>>,
    /// Waits for the page of an allowed place.
    opening: Option<Task<()>>,
    /// When the person left a filmed clip for the page.
    pub(super) left_clip: Option<Instant>,
    /// Looks whether an agent still works after Go on or Done.
    pub(super) wake: Option<Task<()>>,
    in_sight: Option<Subscription>,
}

impl ShootView {
    pub fn new(films: bool) -> Self {
        Self {
            shown: SoftValue::fade(if films { 1.0 } else { 0.0 }, MotionSpec::REVEAL),
            last: None,
            picture: None,
            page: None,
            clip: None,
            leaving: None,
            live: false,
            looks: 0,
            from: (0.0, 0.0),
            set_off: now(),
            share: SoftValue::new(0.0, Duration::from_millis(700)),
            first: None,
            strips: Vec::new(),
            strip_job: None,
            watching: None,
            task: None,
            look_job: None,
            opening: None,
            left_clip: None,
            wake: None,
            in_sight: None,
        }
    }

    /// Where the pointer is, in points of the page.
    fn pointer(&self, hand: ShootHand, reduce_motion: bool) -> (f64, f64) {
        let share = if reduce_motion || hand.ms <= 0.0 {
            1.0
        } else {
            (since(self.set_off).as_secs_f64() * 1000.0 / hand.ms).min(1.0)
        };
        let eased = glide(share);
        let along = |from: f64, to: f64| from + (to - from) * eased;
        (along(self.from.0, hand.to.0), along(self.from.1, hand.to.1))
    }

    /// Whether the page has the stage, not a filmed clip.
    fn shows_page(&self) -> bool {
        (self.last.as_ref()).is_none_or(|scene| !scene.moment.shows_clip())
    }

    fn show_page(&mut self, image: Arc<RenderImage>, dissolves: bool) {
        self.page = Some(image.clone());
        if self.shows_page() {
            self.show(image, dissolves);
        }
    }

    fn show(&mut self, image: Arc<RenderImage>, dissolves: bool) {
        let old = self.picture.replace(image);
        if let Some(old) = old.filter(|_| dissolves) {
            let mut share = SoftValue::fade(1.0, DISSOLVE);
            share.set(0.0, now());
            self.leaving = Some((old, share));
        }
    }

    fn forget_page(&mut self) {
        self.picture = None;
        self.page = None;
        self.leaving = None;
        self.live = false;
    }
}

/// The way kino's pointer moves in the film: slow, fast, slow.
fn glide(share: f64) -> f64 {
    if share < 0.5 {
        4.0 * share.powi(3)
    } else {
        1.0 - (2.0 - 2.0 * share).powi(3) / 2.0
    }
}

impl KinoWorkspaceView {
    /// Whether the filmed page is what the person looks at.
    pub(super) fn films_here(&self) -> bool {
        self.state.films_on_stage()
    }

    /// Starts and ends the live picture. Called on every draw of the window.
    pub(super) fn aim_shoot(
        &mut self,
        window: &mut Window,
        reduce_motion: bool,
        cx: &mut Context<Self>,
    ) {
        let films = self.films_here();
        let at = now();
        if films && self.shoot.shown.target() < 0.5 {
            // The page takes the film's place.
            self.state.playing = false;
            self.state.stage_maximized = false;
            // A note is about the filming now, not about a moment of the video.
            self.comment_on_frame = false;
            self.state.pointed_range = None;
            self.state.pointed_spot = None;
            // Its question is about the video that is out of sight now.
            self.state.voice.inline_confirm_prompt = None;
        }
        self.shoot.shown.set(if films { 1.0 } else { 0.0 }, at);
        self.follow_shoot(cx);
        let scene = self.shoot.last.as_ref().filter(|_| films);
        if let Some(screen) = scene.and_then(|scene| scene.screen.clone()) {
            let (done, all) = screen.done;
            let share = done as f32 / all.max(1) as f32;
            match screen.now {
                ShootNow::Filming => self.shoot.share.set(share, at),
                _ => self.shoot.share.snap(0.0),
            }
            let glides = since(self.shoot.set_off).as_secs_f64() * 1000.0 < screen.hand.ms;
            if screen.now == ShootNow::Filming && glides && !reduce_motion {
                window.request_animation_frame();
            }
        }
        let shown = self.shoot.shown.sample(window, reduce_motion);
        self.shoot.share.sample(window, reduce_motion);
        if let Some((_, left)) = &mut self.shoot.leaving
            && left.sample(window, reduce_motion) <= 0.004
        {
            self.shoot.leaving = None;
        }
        if !films && shown <= 0.004 && self.shoot.last.is_some() {
            // The subscription stays with the window.
            self.shoot = ShootView {
                in_sight: self.shoot.in_sight.take(),
                watching: self.shoot.watching.take(),
                ..ShootView::new(false)
            };
        }
        let Some(bridge) = self.live_bridge.clone() else {
            self.place_fixture_pictures();
            return;
        };
        self.aim_clip(&bridge, window, cx);
        if films && self.shoot.in_sight.is_none() {
            let view = cx.weak_entity();
            let seen = window.observe_window_visibility(move |_, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    // A hidden window draws no more, so this cannot wait for its next draw.
                    if !window.is_visible() {
                        view.shoot.watching = None;
                        view.shoot.task = None;
                    }
                    cx.notify();
                });
            });
            self.shoot.in_sight = Some(seen);
        }
        // Nobody sees the picture of a hidden window, so the recorder makes none.
        let seen = films && window.is_visible() && self.state.filming.is_some();
        if !seen {
            self.shoot.watching = None;
            self.shoot.task = None;
            return;
        }
        if self.shoot.watching.is_none() {
            self.shoot.watching = Some(Watch::new(bridge.clone()));
        }
        if self.shoot.task.is_none() {
            self.shoot.task = Some(ask_for_pictures(bridge, cx));
        }
    }

    /// Takes over what changed since the last draw.
    fn follow_shoot(&mut self, cx: &mut Context<Self>) {
        self.follow_desk(cx);
        let Some(next) = self.state.film_scene() else {
            return;
        };
        let before = self.shoot.last.replace(next.clone());
        if before.as_ref() == Some(&next) {
            return;
        }
        let was_clip = before.as_ref().is_some_and(|old| old.moment.shows_clip());
        if was_clip
            && !next.moment.shows_clip()
            && let Some(page) = self.shoot.page.clone()
        {
            self.shoot.show(page, true);
        }
        if let Some(screen) = &next.screen {
            let before = before.and_then(|before| before.screen);
            self.follow_page(before.as_ref(), screen, cx);
        }
        if self.live_bridge.is_some() {
            self.read_next_strip(cx);
        }
    }

    /// What the person began on this screen ends when the shoot it was for ends.
    fn follow_desk(&mut self, cx: &mut Context<Self>) {
        if self.state.film_opening().is_none() {
            // Its page is open now.
            self.state.film_desk.opening = None;
            self.shoot.opening = None;
        } else if self.shoot.opening.is_none() {
            self.shoot.opening = Some(self.watch_opening(cx));
        }
        let shoot = self.state.filming.as_ref();
        let app = shoot.is_some_and(|screen| screen.app.is_some());
        let moment = self.state.film_moment();
        let hidden = self.state.video_on_screen() && moment != Some(FilmMoment::Changes);
        if self.state.film_desk.change.is_some() && (app || hidden) {
            self.drop_address();
        }
        // The clip they looked at was one of the shoot before.
        let place = |screen: Option<&ShootScreen>| screen.map(|screen| screen.place.clone());
        let now = place(self.state.filming.as_ref());
        let another = |last: &FilmScene| place(last.screen.as_ref()) != now;
        if self.shoot.last.as_ref().is_some_and(another) {
            self.state.film_desk.watched = None;
        }
    }

    /// The page of the open shoot: its pointer, its clip and its newest picture.
    fn follow_page(
        &mut self,
        before: Option<&ShootScreen>,
        next: &ShootScreen,
        cx: &mut Context<Self>,
    ) {
        match before {
            Some(before) if before.hand != next.hand => {
                self.shoot.from = before.hand.to;
                self.shoot.set_off = now();
            }
            Some(_) => {}
            None => self.shoot.from = next.hand.to,
        }
        let moved = before.is_some_and(|before| before.url != next.url);
        if moved || next.now == ShootNow::SigningIn {
            self.shoot.forget_page();
        }
        if before.map(|before| &before.clip) != Some(&next.clip) {
            self.shoot.live = false;
            self.shoot.first = None;
        }
        if self.live_bridge.is_none()
            || next.looks == self.shoot.looks
            || next.now == ShootNow::SigningIn
        {
            return;
        }
        self.shoot.looks = next.looks;
        let (file, bar) = (next.picture.clone(), next.top / next.size.1.max(1.0));
        self.shoot.look_job = Some(cx.spawn(async move |weak, cx| {
            let read = cx.background_executor().spawn(async move {
                let look = crate::new_video::decode_poster_image(&file)?;
                crate::new_video::below_top(look, bar)
            });
            let Some(image) = read.await else { return };
            let _ = weak.update(cx, |view, cx| {
                let now = view.state.filming.as_ref().map(|screen| screen.now);
                if now == Some(ShootNow::GettingReady) {
                    view.shoot.show_page(image, true);
                    cx.notify();
                }
            });
        }));
    }

    /// Plays the filmed clip that has the stage, and stops when the window is out of sight.
    fn aim_clip(&mut self, bridge: &LiveDesktopBridge, window: &Window, cx: &mut Context<Self>) {
        let scene = self.shoot.last.as_ref();
        let wanted = scene
            .filter(|_| self.films_here() && window.is_visible())
            .and_then(FilmScene::clip_on_stage)
            .map(|(id, plays)| (id.to_string(), plays));
        let on = self.shoot.clip.as_ref();
        if on.map(|clip| (clip.id.as_str(), clip.plays))
            == wanted.as_ref().map(|(id, plays)| (id.as_str(), *plays))
        {
            return;
        }
        // The old one ends before the new one starts.
        self.shoot.clip = None;
        let Some((id, plays)) = wanted else {
            return;
        };
        let (clips, mut frames) = ChoiceClips::watch(bridge.clip_file(&id), !plays);
        let task = cx.spawn(async move |weak, cx| {
            while let Some(frame) = frames.recv().await {
                let ChoiceFrame::Large { first, image, .. } = frame else {
                    continue;
                };
                let shown = weak.update(cx, |view, cx| {
                    if !view.shoot.shows_page() {
                        view.shoot.show(image, first);
                        cx.notify();
                    }
                });
                if shown.is_err() {
                    return;
                }
            }
        });
        self.shoot.clip = Some(ClipOnStage {
            id,
            plays,
            _clips: clips,
            _frames: task,
        });
    }

    /// Snapshot runs only: the pictures of the shoot are the `--picture` files.
    fn place_fixture_pictures(&mut self) {
        let Some(scene) = &self.shoot.last else {
            return;
        };
        let picture = crate::fixtures::fixture_choice_picture;
        let filmed = scene.clips.iter().filter_map(|clip| clip.filmed.as_ref());
        self.shoot.strips = (filmed.enumerate())
            .map(|(index, (id, _))| {
                let own = (0..STRIP_PICTURES).filter_map(|part| picture(index + part));
                (id.clone(), own.collect())
            })
            .collect();
        self.shoot.page = picture(3);
        self.shoot.first = picture(3);
        let clip = scene.clip_on_stage().map(|(id, _)| id);
        let strip = self
            .shoot
            .strips
            .iter()
            .find(|(id, _)| Some(id.as_str()) == clip);
        self.shoot.picture = match strip {
            Some((_, own)) => own.first().cloned(),
            None => self.shoot.page.clone(),
        };
        self.shoot.from = crate::fixtures::filming::POINTER_FROM;
        let done = scene.screen.as_ref().map_or((0, 1), |screen| screen.done);
        self.shoot.share.snap(done.0 as f32 / done.1.max(1) as f32);
    }

    /// Reads the pictures of one filmed clip that has none yet, and then of the next.
    fn read_next_strip(&mut self, cx: &mut Context<Self>) {
        let (Some(scene), Some(bridge)) = (&self.shoot.last, &self.live_bridge) else {
            return;
        };
        if self.shoot.strip_job.is_some() {
            return;
        }
        let strips = &self.shoot.strips;
        let next = (scene.clips.iter().filter_map(|clip| clip.filmed.as_ref()))
            .find(|(id, _)| strips.iter().all(|(known, _)| known != id));
        let Some((id, _)) = next.cloned() else {
            return;
        };
        let file = bridge.clip_file(&id);
        self.shoot.strip_job = Some(cx.spawn(async move |weak, cx| {
            let read = cx.background_executor().spawn(async move {
                crate::choice_clips::pictures(&file, STRIP_W, STRIP_PICTURES)
            });
            let images = read.await;
            let _ = weak.update(cx, |view, cx| {
                view.shoot.strips.push((id, images));
                view.shoot.strip_job = None;
                view.read_next_strip(cx);
                cx.notify();
            });
        }));
    }

    /// What the engine says now, and the newest live picture if there is one.
    fn take_shoot(
        &mut self,
        screen: Option<ShootScreen>,
        image: Option<Arc<RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        if self.state.filming != screen {
            if screen.is_none()
                && let Some(bridge) = &self.live_bridge
            {
                // The clips take the page's place at once.
                let end = bridge.filmed();
                self.state.follow_shoot_end(end);
            }
            self.state.filming = screen;
            // A new clip forgets the pictures of the one before, and only then gets its own.
            self.follow_shoot(cx);
            cx.notify();
        }
        let now = self.state.filming.as_ref().map(|screen| screen.now);
        if let Some(image) = image.filter(|_| now == Some(ShootNow::Filming)) {
            let first = !std::mem::replace(&mut self.shoot.live, true);
            if first {
                self.shoot.first = Some(image.clone());
            }
            self.shoot.show_page(image, first);
            cx.notify();
        }
    }

    pub(super) fn shoot_shown(&self) -> f32 {
        self.shoot.shown.value_at(now())
    }

    /// The stage, and over it the page that is filmed.
    pub(super) fn stage_or_page(
        &self,
        theme: &KinoTheme,
        (w, h): (f32, f32),
        stage: impl IntoElement,
    ) -> Div {
        let shown = self.shoot_shown();
        let mut both = div().relative().w(px(w)).h(px(h)).flex_shrink_0();
        if shown < 0.996 {
            both = both.child(
                div()
                    .size_full()
                    .when(shown > 0.0, |el| el.opacity(1.0 - shown))
                    .child(stage),
            );
        }
        let Some(scene) = self.shoot.last.as_ref().filter(|_| shown > 0.004) else {
            return both;
        };
        let page = scene.page();
        // An app's title bar is not in the film, and the pointer's places count from the window.
        let on_page = |(x, y): (f64, f64)| (x, y - scene.top);
        let place = crate::stage::film_place((w, h), 0.0, 0.0, (page.0 as u32, page.1 as u32));
        let filming = scene.moment == FilmMoment::Films;
        let reduce_motion = self.state.settings.reduce_motion;
        let live = self.shoot.live || self.live_bridge.is_none();
        let hand = scene.screen.as_ref().filter(|_| filming && live);
        let page = PagePart {
            place,
            page,
            picture: self.shoot.picture.clone(),
            leaving: (self.shoot.leaving.as_ref())
                .map(|(old, left)| (old.clone(), left.value_at(now()))),
            pointer: hand.map(|screen| Pointer {
                at: on_page(self.shoot.pointer(screen.hand, reduce_motion)),
                to: on_page(screen.hand.to),
                aims: screen.aim.is_some(),
            }),
            records: filming && camera(scene) == Some(Camera::Recording),
            dims: scene.moment == FilmMoment::Changes,
            words: match scene.moment {
                FilmMoment::Asks | FilmMoment::AsksOther | FilmMoment::Opening => {
                    Some(StageWords::Place {
                        place: scene.place.clone(),
                        instead: scene.instead.clone(),
                    })
                }
                FilmMoment::SignsIn => Some(StageWords::SignIn),
                _ => None,
            },
            shadow: film_shadow(theme.mode.is_dark()),
        };
        both.child(crate::stage_shoot::page(
            page,
            theme,
            shown,
            &self.stage_event_handler(),
        ))
    }

    /// The site or app that is filmed, beside the video's title, and the field to film another.
    pub(super) fn filmed_address(&self, theme: &KinoTheme) -> impl IntoElement + use<> {
        let moment = self.state.film_moment();
        let part = match (&self.state.filming, moment) {
            (_, Some(FilmMoment::Changes)) => {
                let change = self.state.film_desk.change.as_ref();
                Some(Address::Typing {
                    typed: change.map_or(String::new(), |change| change.typed.clone()),
                    focused: self.active_field == ActiveTextField::FilmAddress,
                    sends: self.state.film_desk.sends,
                })
            }
            (
                Some(screen),
                Some(
                    FilmMoment::Ready
                    | FilmMoment::Films
                    | FilmMoment::Watches
                    | FilmMoment::SignsIn,
                ),
            ) => {
                let place = crate::state::film_place(&screen.url, screen.app.as_deref());
                // While the person signs in, the page is theirs, so its address stays.
                let fixed = screen.app.is_some() || moment == Some(FilmMoment::SignsIn);
                Some(if fixed {
                    Address::Fixed(place)
                } else {
                    Address::Site(place)
                })
            }
            _ => None,
        };
        crate::shoot_address::address(part, theme, &self.stage_event_handler())
    }

    /// The height of what is under the picture: the strips never need more than `most`, so the
    /// picture of the page gets the rest.
    pub(super) fn shoot_height(&self, h: f32, most: f32) -> f32 {
        h - (h - most).max(0.0) * self.shoot_shown()
    }

    /// The clips and the buttons, over the transport row's and the timeline's place.
    pub(super) fn film_shoot(
        &self,
        theme: &KinoTheme,
        (w, h): (f32, f32),
    ) -> Option<impl IntoElement + use<>> {
        let shown = ((self.shoot_shown() - 0.4) / 0.6).max(0.0);
        let scene = self.shoot.last.as_ref().filter(|_| shown > 0.0)?;
        let h = h.min(crate::shoot_strips::UNDER_H);
        let on_event = self.stage_event_handler();
        let inside = w - 2.0 * crate::stage::FILM_SIDE;
        Some(crate::shoot_strips::under(
            crate::shoot_row::row(scene, theme, inside, &on_event),
            self.strips(scene),
            theme,
            (w, h),
            shown,
            &on_event,
        ))
    }

    fn strips(&self, scene: &FilmScene) -> Vec<Strip> {
        let pictures = |id: &str| {
            let known = self.shoot.strips.iter().find(|(known, _)| known == id);
            known.map_or_else(Vec::new, |(_, pictures)| pictures.clone())
        };
        // The place that is filmed leaves for another one.
        let leaves = matches!(scene.moment, FilmMoment::AsksOther | FilmMoment::Opening)
            && scene.instead.is_some();
        let runs = (scene.screen.as_ref())
            .filter(|screen| screen.now == ShootNow::Filming && !leaves)
            .and_then(|screen| screen.clip.as_deref());
        let strip = |clip: &kino_agent::shoot_screen::ShootClip| {
            let runs = runs == Some(clip.name.as_str());
            let film = match &clip.filmed {
                _ if runs => Film::Runs {
                    share: self.shoot.share.value_at(now()),
                    records: camera(scene) == Some(Camera::Recording),
                },
                None => Film::Planned,
                Some(_) if leaves => Film::OldSite,
                Some(_) if clip.again => Film::Again,
                Some(_) => Film::Filmed,
            };
            Strip {
                name: clip.name.clone(),
                film,
                seconds: clip.filmed.as_ref().map(|(_, seconds)| *seconds),
                pictures: match &clip.filmed {
                    _ if runs => self.shoot.first.iter().cloned().collect(),
                    Some((id, _)) => pictures(id),
                    None => Vec::new(),
                },
                plays: scene.moment.plays_clips() && clip.filmed.is_some() && !runs,
                watched: scene.watched.as_ref() == Some(&clip.name),
            }
        };
        scene.clips.iter().map(strip).collect()
    }
}

/// Asks the engine what is on screen now, until the task is dropped. The picture is read and made
/// ready off the window's thread, and the next one is asked for only after that.
fn ask_for_pictures(bridge: LiveDesktopBridge, cx: &mut Context<KinoWorkspaceView>) -> Task<()> {
    cx.spawn(async move |weak, cx| {
        loop {
            let Ok(project) = weak.read_with(cx, |view, _| view.state.project.id.clone()) else {
                return;
            };
            let screen = bridge.filming(&project);
            let films = screen.as_ref().map(|screen| screen.now) == Some(ShootNow::Filming);
            let recorder = bridge.service().recorder().clone();
            let read = cx.background_executor().spawn(async move {
                let live = recorder.live_frame().filter(|_| films)?;
                bgra_to_render_image(live.width, live.height, live.bgra)
            });
            let image = read.await;
            let took = weak.update(cx, |view, cx| {
                if view.state.project.id == project {
                    view.take_shoot(screen, image, cx);
                }
            });
            if took.is_err() {
                return;
            }
            let step = if films { FILM_STEP } else { WORDS_STEP };
            cx.background_executor().timer(step).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use crate::shell::KinoWorkspaceView;
    use crate::theme::BundledFonts;

    /// The first live picture of a clip stays the clip's own on the next draw, and an older
    /// clip's never does.
    #[gpui::test]
    fn a_new_clip_keeps_its_first_picture(cx: &mut gpui::TestAppContext) {
        let state = crate::fixtures::fixture("filming").expect("the fixture");
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        view.update(cx, |view, cx| {
            let picture = || crate::shell::bgra_to_render_image(1, 1, vec![0, 0, 0, 255]);
            let mut screen = view.state.filming.clone().expect("a shoot");
            view.take_shoot(Some(screen.clone()), picture(), cx);
            let old = view.shoot.first.clone().expect("the first picture").id;
            screen.clip = Some("Download button".into());
            view.take_shoot(Some(screen), picture(), cx);
            let first = view.shoot.first.clone().expect("the new clip's").id;
            assert_ne!(first, old);
            view.follow_shoot(cx);
            let kept = view.shoot.first.as_ref().map(|image| image.id);
            assert_eq!(kept, Some(first));
        });
    }
}
