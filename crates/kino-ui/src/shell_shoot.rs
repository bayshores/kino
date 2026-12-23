//! kino films a page or an app for this video (`kino_agent::shoot`): which picture of the page is on
//! the stage, where kino's pointer is, and what the buttons ask. How it looks is in
//! `stage_shoot.rs`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Context, Div, IntoElement, RenderImage, Subscription, Task, Window, div, prelude::*, px,
};
use kino_agent::shoot_screen::{ShootButton, ShootHand, ShootNow, ShootScreen, ShootWish};

use super::light::film_shadow;
use super::{ChatSendIntent, KinoWorkspaceView, bgra_to_render_image};
use crate::live_bridge::{LiveDesktopBridge, UiCommand};
use crate::motion::{MotionSpec, SoftValue, now, since};
use crate::stage_shoot::{PagePart, Pointer, Strip, UnderPart};
use crate::theme::KinoTheme;

/// How often the window asks for the next picture while a clip is filmed, and else for the words.
const FILM_STEP: Duration = Duration::from_millis(33);
const WORDS_STEP: Duration = Duration::from_millis(120);
const DISSOLVE: Duration = Duration::from_millis(300);
/// Width of the picture in a clip's strip.
const STRIP_W: u32 = 480;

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

/// What the window keeps while kino films.
pub(super) struct ShootView {
    /// 1 = the page has the stage, and its clips the timeline's place.
    shown: SoftValue,
    /// The shoot as it was last, for the way out.
    last: Option<ShootScreen>,
    /// The clip that is filmed, or was filmed last.
    last_clip: Option<String>,
    /// The page: a live picture while the camera runs, else what the agent saw last.
    picture: Option<Arc<RenderImage>>,
    leaving: Option<(Arc<RenderImage>, SoftValue)>,
    /// The picture on the stage is a live one of the running clip.
    live: bool,
    looks: u32,
    /// Where the pointer sets off, and when.
    from: (f64, f64),
    set_off: Instant,
    /// How much of the running clip is done.
    share: SoftValue,
    /// The first picture of the running clip, and the clips' own once they are filmed.
    first: Option<Arc<RenderImage>>,
    strips: Vec<(String, Option<Arc<RenderImage>>)>,
    strip_job: Option<Task<()>>,
    /// The live picture is on.
    watching: Option<Watch>,
    task: Option<Task<()>>,
    look_job: Option<Task<()>>,
    in_sight: Option<Subscription>,
}

impl ShootView {
    pub fn new(films: bool) -> Self {
        Self {
            shown: SoftValue::fade(if films { 1.0 } else { 0.0 }, MotionSpec::REVEAL),
            last: None,
            last_clip: None,
            picture: None,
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
        if let Some(screen) = self.shoot.last.clone().filter(|_| films) {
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
        let seen = films && window.is_visible();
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

    /// Takes over what changed in the shoot since the last draw.
    fn follow_shoot(&mut self, cx: &mut Context<Self>) {
        let Some(next) = self.state.filming.clone().filter(|_| self.films_here()) else {
            return;
        };
        let before = self.shoot.last.replace(next.clone());
        if before.as_ref() == Some(&next) {
            return;
        }
        match &before {
            Some(before) if before.hand != next.hand => {
                self.shoot.from = before.hand.to;
                self.shoot.set_off = now();
            }
            Some(_) => {}
            None => self.shoot.from = next.hand.to,
        }
        if next.now == ShootNow::SigningIn {
            self.shoot.forget_page();
        }
        let filmed_before = before.and_then(|before| before.clip);
        if next.clip != filmed_before {
            self.shoot.live = false;
            self.shoot.first = None;
        }
        if next.clip.is_some() {
            self.shoot.last_clip = next.clip.clone();
        }
        if self.live_bridge.is_none() {
            return;
        }
        if next.looks != self.shoot.looks && next.now != ShootNow::SigningIn {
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
                        view.shoot.show(image, true);
                        cx.notify();
                    }
                });
            }));
        }
        self.read_next_strip(cx);
    }

    /// Snapshot runs only: the pictures of the shoot are the `--picture` files.
    fn place_fixture_pictures(&mut self) {
        let Some(screen) = &self.shoot.last else {
            return;
        };
        let picture = crate::fixtures::fixture_choice_picture;
        self.shoot.picture = picture(0).filter(|_| screen.now != ShootNow::SigningIn);
        self.shoot.first = picture(0);
        let (done, all) = screen.done;
        self.shoot.share.snap(done as f32 / all.max(1) as f32);
        let filmed = screen.clips.iter().filter_map(|clip| clip.filmed.as_ref());
        self.shoot.strips = (filmed.enumerate())
            .map(|(index, (id, _))| (id.clone(), picture(index + 1)))
            .collect();
    }

    /// Reads the picture of one filmed clip that has none yet, and then of the next.
    fn read_next_strip(&mut self, cx: &mut Context<Self>) {
        let (Some(screen), Some(bridge)) = (&self.shoot.last, &self.live_bridge) else {
            return;
        };
        if self.shoot.strip_job.is_some() {
            return;
        }
        let strips = &self.shoot.strips;
        let next = (screen.clips.iter().filter_map(|clip| clip.filmed.as_ref()))
            .find(|(id, _)| strips.iter().all(|(known, _)| known != id));
        let Some((id, _)) = next.cloned() else {
            return;
        };
        let file = bridge.clip_file(&id);
        self.shoot.strip_job = Some(cx.spawn(async move |weak, cx| {
            let read = cx
                .background_executor()
                .spawn(async move { crate::choice_clips::middle_picture(&file, STRIP_W) });
            let image = read.await;
            let _ = weak.update(cx, |view, cx| {
                view.shoot.strips.push((id, image));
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
            self.shoot.show(image, first);
            cx.notify();
        }
    }

    pub(super) fn steer_shoot(&mut self, mut button: ShootButton) {
        let Some(screen) = &mut self.state.filming else {
            return;
        };
        let mut words = None;
        if button == ShootButton::Again && screen.now != ShootNow::Filming {
            // The camera is off already: the agent films the clip anew, and no pause stops it.
            let Some(name) = &self.shoot.last_clip else {
                return;
            };
            words = Some(format!("Film the clip \u{201c}{name}\u{201d} again."));
            button = ShootButton::GoOn;
        }
        // The engine says the same a moment later.
        screen.wish = match button {
            ShootButton::Pause => Some(ShootWish::Pause),
            ShootButton::Again => Some(ShootWish::Again),
            ShootButton::Stop => Some(ShootWish::Stop),
            ShootButton::GoOn | ShootButton::SignedIn => None,
        };
        if let Some(bridge) = &self.live_bridge {
            bridge.steer_shoot(button);
        }
        if button != ShootButton::GoOn {
            return;
        }
        if std::mem::take(&mut screen.nobody_waits) && words.is_none() {
            words = Some("Go on filming.".to_string());
        }
        if self.state.held {
            // The person holds the whole video, and the camera with it.
            self.state.held = false;
            self.send_bridge_cmd(UiCommand::ToggleHold { held: false });
        }
        if let Some(words) = words {
            self.send_note(super::Note::new(words, None), ChatSendIntent::Steer);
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
        let Some(screen) = self.shoot.last.as_ref().filter(|_| shown > 0.004) else {
            return both;
        };
        // An app's title bar is not in the film, and the pointer's places count from the window.
        let page = (
            screen.size.0.max(1.0),
            (screen.size.1 - screen.top).max(1.0),
        );
        let on_page = |(x, y): (f64, f64)| (x, y - screen.top);
        let size = (page.0 as u32, page.1 as u32);
        let place = crate::stage::film_place((w, h), 0.0, 0.0, size);
        let filming = screen.now == ShootNow::Filming;
        let reduce_motion = self.state.settings.reduce_motion;
        let page = PagePart {
            place,
            page,
            picture: self.shoot.picture.clone(),
            leaving: (self.shoot.leaving.as_ref())
                .map(|(old, left)| (old.clone(), left.value_at(now()))),
            pointer: (filming && (self.shoot.live || self.live_bridge.is_none())).then(|| {
                Pointer {
                    at: on_page(self.shoot.pointer(screen.hand, reduce_motion)),
                    to: on_page(screen.hand.to),
                    aims: screen.aim.is_some(),
                }
            }),
            signs_in: screen.now == ShootNow::SigningIn,
            shadow: film_shadow(theme.mode.is_dark()),
        };
        both.child(crate::stage_shoot::page(
            page,
            theme,
            shown,
            &self.stage_event_handler(),
        ))
    }

    /// The site or app that is filmed, beside the video's title.
    pub(super) fn filmed_address(&self, theme: &KinoTheme) -> impl IntoElement + use<> {
        let shoot = self.state.filming.as_ref().filter(|_| self.films_here());
        let site = shoot.map(crate::stage_shoot::place);
        let ink = crate::cinema::ink(theme);
        crate::motion::presence_keep("filmed-address", site, move |site, t| {
            div()
                .opacity(t)
                .whitespace_nowrap()
                .text_size(px(15.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(ink)
                .child(crate::reach::says(site))
        })
    }

    /// The clips and the buttons, over the transport row's and the timeline's place.
    pub(super) fn film_shoot(
        &self,
        theme: &KinoTheme,
        size: (f32, f32),
    ) -> Option<impl IntoElement + use<>> {
        let shown = ((self.shoot_shown() - 0.4) / 0.6).max(0.0);
        let screen = self.shoot.last.as_ref().filter(|_| shown > 0.0)?;
        let picture = |id: &str| {
            let strips = self.shoot.strips.iter();
            strips
                .filter(|(known, _)| known == id)
                .find_map(|(_, image)| image.clone())
        };
        let strips = (screen.clips.iter())
            .map(|clip| Strip {
                name: clip.name.clone(),
                seconds: clip.filmed.as_ref().map(|(_, seconds)| *seconds),
                picture: clip.filmed.as_ref().and_then(|(id, _)| picture(id)),
                runs: None,
            })
            .map(|strip| {
                let runs = screen.now == ShootNow::Filming
                    && screen.clip.as_deref() == Some(strip.name.as_str());
                Strip {
                    runs: runs.then(|| self.shoot.share.value_at(now())),
                    picture: if runs {
                        self.shoot.first.clone()
                    } else {
                        strip.picture
                    },
                    ..strip
                }
            })
            .collect();
        let part = UnderPart {
            screen: screen.clone(),
            strips,
            asks: self.state.asks_in_panel(),
            held: self.state.held,
            again: self.shoot.last_clip.is_some(),
        };
        Some(crate::stage_shoot::under(
            &part,
            theme,
            size,
            shown,
            &self.stage_event_handler(),
        ))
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
    use kino_agent::shoot_screen::ShootWish;

    use crate::shell::{KinoWorkspaceView, register_workspace_keybindings};
    use crate::theme::BundledFonts;

    /// While kino films, its buttons steer the shoot and the video's own keys do nothing.
    #[gpui::test]
    fn pause_steers_the_shoot_and_space_leaves_the_video_alone(cx: &mut gpui::TestAppContext) {
        cx.update(register_workspace_keybindings);
        let mut state = crate::fixtures::fixture("filming").expect("the fixture");
        state.settings.reduce_motion = true;
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        let wish = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            view.read_with(cx, |view, _| {
                let filming = view.state.filming.as_ref().expect("a shoot");
                (filming.wish, view.state.playing)
            })
        };
        cx.simulate_resize(gpui::size(gpui::px(1280.0), gpui::px(800.0)));
        cx.simulate_keystrokes("space");
        assert_eq!(wish(cx), (None, false));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let pause = cx.debug_bounds("shoot-pause").expect("the Pause button");
        cx.simulate_click(pause.center(), gpui::Modifiers::none());
        assert_eq!(wish(cx), (Some(ShootWish::Pause), false));

        // No key and no media key reaches the video that is out of sight.
        view.update_in(cx, |view, _, cx| {
            view.handle_media_key(kino_platform::MediaKeyAction::Play, cx);
        });
        let before = view.read_with(cx, |view, _| view.state.layers.clone());
        cx.simulate_keystrokes("cmd-a backspace e n s cmd-z");
        view.read_with(cx, |view, _| {
            assert!(!view.state.playing);
            assert!(view.state.layers == before);
            assert_eq!(view.state.overlay, crate::state::OverlayState::None);
            assert_eq!(view.state.voice.inline_confirm_prompt, None);
        });

        // Held with H, Go on is the way out. So it is after a pause no step waits for.
        cx.simulate_keystrokes("h");
        view.update(cx, |view, cx| {
            assert!(view.state.held);
            let shoot = view.state.filming.as_mut().expect("a shoot");
            shoot.nobody_waits = true;
            view.steer_shoot(kino_agent::shoot_screen::ShootButton::GoOn);
            let shoot = view.state.filming.as_ref().expect("a shoot");
            assert!(!view.state.held && !shoot.nobody_waits && shoot.wish.is_none());

            // So is Film it again, with the camera off.
            view.state.held = true;
            view.shoot.last_clip = Some("Home page".into());
            let shoot = view.state.filming.as_mut().expect("a shoot");
            (shoot.now, shoot.wish) = (
                kino_agent::shoot_screen::ShootNow::GettingReady,
                Some(ShootWish::Pause),
            );
            view.steer_shoot(kino_agent::shoot_screen::ShootButton::Again);
            let shoot = view.state.filming.as_ref().expect("a shoot");
            assert!(!view.state.held && shoot.wish.is_none());
            cx.notify();
        });
    }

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
