//! What the buttons of the filming screen do. The words to the agent steer it: a shoot does not
//! wait for the end of its turn.

use std::time::{Duration, Instant};

use gpui::{Context, Task};
use kino_agent::AgentError;
use kino_agent::shoot_screen::{ShootButton, ShootNow, ShootScreen, ShootWish};

use super::{ChatSendIntent, KinoWorkspaceView};
use crate::input::ActiveTextField;
use crate::live_bridge::UiCommand;
use crate::motion::{now, since};
use crate::stage::FilmEvent;
use crate::state::{AddressChange, FilmMoment, film_place, plain_address};

/// How long the stage keeps an allowed place whose page does not open.
const OPENS_WITHIN: Duration = Duration::from_secs(60);
/// The agent rests this long between two turns at most.
const TURN_GAP: Duration = Duration::from_secs(3);
const LOOK_AGAIN: Duration = Duration::from_millis(500);
/// The buttons that steer come back under the pointer of a person who pressed twice.
const TWO_PRESSES: Duration = Duration::from_millis(500);
const GO_ON: &str = "Go on filming.";

impl KinoWorkspaceView {
    pub(super) fn handle_film_event(&mut self, event: FilmEvent, cx: &mut Context<Self>) {
        match event {
            FilmEvent::Steer(_)
                if self
                    .shoot
                    .left_clip
                    .is_some_and(|at| since(at) < TWO_PRESSES) => {}
            FilmEvent::Steer(button) => self.steer_shoot(button, cx),
            FilmEvent::Change => self.change_address(cx),
            FilmEvent::CancelChange => self.cancel_address(cx),
            FilmEvent::FilmThis => self.film_other_site(cx),
            FilmEvent::FocusAddress => self.focus_address(),
            FilmEvent::Watch(name) => {
                let watched = &mut self.state.film_desk.watched;
                let same = watched.as_ref() == Some(&name);
                *watched = (!same).then_some(name);
            }
            FilmEvent::WatchedAgain => {
                self.shoot.left_clip = Some(now());
                self.film_watched_again();
            }
            FilmEvent::BackToFilming => {
                self.shoot.left_clip = Some(now());
                self.state.film_desk.watched = None;
            }
            FilmEvent::FilmTheRest => self.film_the_rest(cx),
            FilmEvent::ShowSignIn => {
                if let Some(bridge) = &self.live_bridge {
                    bridge.show_sign_in();
                }
            }
            FilmEvent::BackToVideo => {
                if let Some(over) = &mut self.state.shoot_over {
                    over.left = true;
                }
            }
        }
    }

    /// Escape: closes the address field, or the filmed clip on the stage. False when neither is
    /// open.
    pub(super) fn leave_film_desk(&mut self, cx: &mut Context<Self>) -> bool {
        match self.state.film_moment() {
            Some(FilmMoment::Changes) => self.cancel_address(cx),
            Some(moment) if moment.shows_clip() && self.state.film_desk.watched.is_some() => {
                self.state.film_desk.watched = None;
            }
            _ => return false,
        }
        true
    }

    fn change_address(&mut self, cx: &mut Context<Self>) {
        let site = |s: &&ShootScreen| s.app.is_none() && s.now != ShootNow::SigningIn;
        let Some(screen) = self.state.filming.as_ref().filter(site) else {
            return;
        };
        // Between two clips the next one waits too.
        let runs = screen.wish.is_none() && !self.state.held;
        let typed = plain_address(&screen.url).to_string();
        self.state.film_desk.change = Some(AddressChange {
            typed: typed.clone(),
            paused: runs,
        });
        self.focus_address();
        crate::input::select_all(ActiveTextField::FilmAddress, &typed);
        if runs {
            self.steer_shoot(ShootButton::Pause, cx);
        }
    }

    fn focus_address(&mut self) {
        self.active_field = ActiveTextField::FilmAddress;
        crate::input::focus_changed(ActiveTextField::FilmAddress);
        self.pending_focus_window = true;
    }

    /// Something else took the stage, so the camera does not wait for the address anymore.
    pub(super) fn drop_address(&mut self) {
        if self.ends_own_pause() {
            self.press_camera(ShootButton::GoOn);
        }
    }

    /// Closes the field. Gives whether the camera still stands still because of it.
    fn ends_own_pause(&mut self) -> bool {
        let paused = self.leave_address().is_some_and(|change| change.paused);
        let wish = self.state.filming.as_ref().and_then(|screen| screen.wish);
        paused && wish == Some(ShootWish::Pause)
    }

    /// The field is gone, and so is the keyboard's place in it.
    fn leave_address(&mut self) -> Option<AddressChange> {
        if self.active_field == ActiveTextField::FilmAddress {
            self.active_field = ActiveTextField::None;
            crate::input::focus_changed(ActiveTextField::None);
        }
        self.state.film_desk.sends = false;
        self.state.film_desk.change.take()
    }

    fn cancel_address(&mut self, cx: &mut Context<Self>) {
        if self.ends_own_pause() {
            self.steer_shoot(ShootButton::GoOn, cx);
        }
    }

    /// The typed address is the person's yes for it: no question comes after it.
    pub(super) fn film_other_site(&mut self, cx: &mut Context<Self>) {
        if self.state.film_moment() != Some(FilmMoment::Changes) {
            return;
        }
        let desk = &self.state.film_desk;
        let (Some(change), Some(screen)) = (&desk.change, &self.state.filming) else {
            return;
        };
        let typed = change.typed.trim().to_string();
        if typed.is_empty() || desk.sends {
            return;
        }
        if typed == plain_address(&screen.url) {
            return self.cancel_address(cx);
        }
        let project = self.state.project.id.clone();
        if self.engine_off() {
            return;
        }
        let Some(bridge) = &self.live_bridge else {
            return;
        };
        let asked = bridge.film_other_site(project.clone(), typed);
        self.state.film_desk.sends = true;
        cx.spawn(async move |weak, cx| {
            let answer = plain(asked.await);
            let _ = weak.update(cx, |view, cx| {
                if view.state.project.id == project {
                    view.other_site_allowed(answer);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn other_site_allowed(&mut self, answer: Result<String, String>) {
        let url = match answer {
            Ok(url) => url,
            Err(why) => {
                // The address stays in its field, to be put right.
                self.state.film_desk.sends = false;
                self.state.status_flash = Some(why);
                return;
            }
        };
        self.leave_address();
        let old = self.state.filming.as_ref();
        // Another page of the same site keeps the filmed clips.
        let left = old.filter(|screen| !screen.films_at(&url));
        let instead = left.map(|screen| film_place(&screen.url, None));
        let clips = old.map_or_else(Vec::new, |screen| screen.clips.clone());
        let waits = old.is_some_and(|screen| screen.wish == Some(ShootWish::Pause));
        self.state
            .opens_film(film_place(&url, None), instead, clips);
        let url = url.trim_end_matches('/');
        let words = format!("Film {url} instead. That address is allowed.");
        if waits {
            self.tell_agent_and_go_on(words);
        } else {
            self.tell_agent(words);
        }
    }

    fn film_the_rest(&mut self, cx: &mut Context<Self>) {
        if self.state.film_desk.sends || self.engine_off() {
            return;
        }
        let Some(bridge) = &self.live_bridge else {
            return;
        };
        let project = self.state.project.id.clone();
        let asked = bridge.film_the_rest(project.clone());
        self.state.film_desk.sends = true;
        cx.spawn(async move |weak, cx| {
            let answer = plain(asked.await);
            let _ = weak.update(cx, |view, cx| {
                if view.state.project.id == project {
                    view.rest_allowed(answer);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn rest_allowed(&mut self, answer: Result<Vec<String>, String>) {
        self.state.film_desk.sends = false;
        let names = match answer {
            Ok(names) => names,
            Err(why) => {
                self.state.status_flash = Some(why);
                return;
            }
        };
        let names = names.join("; ");
        let mut words = format!("Film the rest: {names}.");
        if let Some(scene) = self.state.film_scene() {
            let (place, instead) = match scene.missed {
                Some(missed) => (missed, Some(scene.place)),
                None => (scene.place, None),
            };
            if instead.is_some() {
                words = format!("Try {place} again. Film: {names}.");
            }
            self.state.opens_film(place, instead, scene.clips);
        }
        self.tell_agent(words);
    }

    /// The clip on the stage has to be filmed again. While the camera runs the engine keeps that
    /// for the agent, because a note would end the running take.
    fn film_watched_again(&mut self) {
        let Some(name) = self.state.film_desk.watched.take() else {
            return;
        };
        let Some(screen) = &self.state.filming else {
            return;
        };
        if screen.now == ShootNow::Filming {
            if let Some(bridge) = &self.live_bridge {
                bridge.film_clip_again(self.state.project.id.clone(), name);
            }
            return;
        }
        self.tell_agent_and_go_on(format!("Film the clip \u{201c}{name}\u{201d} again."));
        self.let_go_of_video();
    }

    /// Pause, Go on, Start clip over, Stop filming, or Done after signing in. The agent gets words
    /// too when no step of it waited.
    pub(super) fn steer_shoot(&mut self, button: ShootButton, cx: &mut Context<Self>) {
        let Some(waits) = self.press_camera(button) else {
            return;
        };
        if button == ShootButton::GoOn {
            self.let_go_of_video();
        }
        if waits {
            self.tell_agent(GO_ON.to_string());
        } else {
            self.wake_agent(button, cx);
        }
    }

    /// Tells the engine. Gives whether no step of the agent waited for the camera, or `None` when
    /// nothing is filmed.
    fn press_camera(&mut self, button: ShootButton) -> Option<bool> {
        let screen = self.state.filming.as_mut()?;
        // The engine says the same a moment later.
        screen.wish = match button {
            ShootButton::Pause => Some(ShootWish::Pause),
            ShootButton::Again => Some(ShootWish::Again),
            ShootButton::Stop => Some(ShootWish::Stop),
            ShootButton::GoOn | ShootButton::SignedIn => None,
        };
        let goes_on = button == ShootButton::GoOn;
        let waits = goes_on && std::mem::take(&mut screen.nobody_waits);
        if let Some(bridge) = &self.live_bridge {
            bridge.steer_shoot(self.state.project.id.clone(), button);
        }
        Some(waits)
    }

    /// The engine ends the pause once it has saved the words, and keeps it when it could not.
    fn tell_agent_and_go_on(&mut self, words: String) {
        if let Some(screen) = &mut self.state.filming {
            (screen.wish, screen.nobody_waits) = (None, false);
        }
        let note = super::Note {
            go_on: Some(Instant::now()),
            ..super::Note::new(words, None)
        };
        self.send_note(note, ChatSendIntent::Steer);
    }

    /// Go on and Done reach the step that waits for them. The agent's turn can be over by then:
    /// when nobody works, the agent gets words instead.
    fn wake_agent(&mut self, button: ShootButton, cx: &mut Context<Self>) {
        let words = match button {
            ShootButton::GoOn => GO_ON,
            ShootButton::SignedIn => "I am signed in. Go on filming.",
            ShootButton::Pause | ShootButton::Again | ShootButton::Stop => return,
        };
        let project = self.state.project.id.clone();
        self.shoot.wake = Some(cx.spawn(async move |weak, cx| {
            let looks = TURN_GAP.as_millis() / LOOK_AGAIN.as_millis();
            for left in (0..looks).rev() {
                cx.background_executor().timer(LOOK_AGAIN).await;
                let over = weak.update(cx, |view, cx| {
                    let state = &view.state;
                    let open = (state.filming.as_ref()).is_some_and(|s| s.wish.is_none());
                    let works = state.any_agent_working();
                    let over = works || !open || state.held || state.project.id != project;
                    if !over && left == 0 {
                        view.tell_agent(words.to_string());
                        cx.notify();
                    }
                    over
                });
                if over.unwrap_or(true) {
                    return;
                }
            }
        }));
    }

    /// The person held the whole video, and the camera with it.
    fn let_go_of_video(&mut self) {
        if std::mem::take(&mut self.state.held) {
            self.send_bridge_cmd(UiCommand::ToggleHold { held: false });
        }
    }

    fn tell_agent(&mut self, words: String) {
        self.send_note(super::Note::new(words, None), ChatSendIntent::Steer);
    }

    /// An allowed place leaves the stage when its page is open, when the agent stops working, or
    /// after a minute.
    pub(super) fn watch_opening(&self, cx: &mut Context<Self>) -> Task<()> {
        let began = now();
        let mut quiet = now();
        let mut worked = false;
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(LOOK_AGAIN).await;
                let done = weak.update(cx, |view, cx| {
                    if view.state.any_agent_working() {
                        (worked, quiet) = (true, now());
                    }
                    let rests = worked && since(quiet) > TURN_GAP;
                    let done = rests || since(began) > OPENS_WITHIN;
                    if done {
                        view.state.film_desk.opening = None;
                        cx.notify();
                    }
                    done
                });
                if done.unwrap_or(true) {
                    return;
                }
            }
        })
    }
}

/// The engine's answer, or why there is none, in words for the person.
fn plain<T>(answer: Result<Result<T, AgentError>, tokio::task::JoinError>) -> Result<T, String> {
    match answer {
        Ok(answer) => answer.map_err(|error| error.to_string()),
        Err(_) => Err("kino could not do that. Try again.".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, VisualTestContext, px, size};

    use super::*;
    use crate::shell::register_workspace_keybindings;
    use crate::shell::tests::TestEngine;
    use crate::theme::BundledFonts;

    fn open<'a>(
        name: &str,
        cx: &'a mut TestAppContext,
    ) -> (gpui::Entity<KinoWorkspaceView>, &'a mut VisualTestContext) {
        cx.update(register_workspace_keybindings);
        let mut state = crate::fixtures::fixture(name).expect("the fixture");
        state.settings.reduce_motion = true;
        let (view, cx) = cx.add_window_view(|_, cx| {
            KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
        });
        cx.simulate_resize(size(px(1280.0), px(800.0)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        (view, cx)
    }

    fn click(id: &'static str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let place = cx.debug_bounds(id).expect(id);
        cx.simulate_click(place.center(), Modifiers::none());
        cx.run_until_parked();
    }

    /// While kino films, its buttons steer the shoot and the video's own keys do nothing.
    #[gpui::test]
    fn pause_steers_the_shoot_and_space_leaves_the_video_alone(cx: &mut TestAppContext) {
        let (view, cx) = open("filming", cx);
        let wish = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            view.read_with(cx, |view, _| {
                let filming = view.state.filming.as_ref().expect("a shoot");
                (filming.wish, view.state.playing)
            })
        };
        cx.simulate_keystrokes("space");
        assert_eq!(wish(cx), (None, false));
        click("shoot-pause", cx);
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
            view.state.filming.as_mut().expect("a shoot").nobody_waits = true;
            view.steer_shoot(ShootButton::GoOn, cx);
            let shoot = view.state.filming.as_ref().expect("a shoot");
            assert!(!view.state.held && !shoot.nobody_waits && shoot.wish.is_none());
        });
    }

    /// Film it again goes on by itself when the camera is off, and leaves the clip on the stage.
    #[gpui::test]
    fn a_filmed_clip_plays_on_the_stage_until_escape(cx: &mut TestAppContext) {
        let (view, cx) = open("filming", cx);
        let moment =
            |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.state.film_moment());
        click("strip Home page", cx);
        assert_eq!(moment(cx), Some(FilmMoment::Watches));
        cx.simulate_keystrokes("escape");
        assert_eq!(moment(cx), Some(FilmMoment::Films));
        // Escape went to the clip, not to the agent.
        view.read_with(cx, |view, _| assert!(view.state.any_agent_working()));

        view.update(cx, |view, _| {
            view.state.held = true;
            let shoot = view.state.filming.as_mut().expect("a shoot");
            (shoot.now, shoot.wish) = (ShootNow::GettingReady, Some(ShootWish::Pause));
        });
        click("strip Home page", cx);
        click("shoot-again", cx);
        assert_eq!(moment(cx), Some(FilmMoment::Ready));
        view.read_with(cx, |view, _| {
            let shoot = view.state.filming.as_ref().expect("a shoot");
            assert!(!view.state.held && shoot.wish.is_none());
        });
    }

    /// While the person signs in Change would do nothing, so only the address stands there.
    #[gpui::test]
    fn change_is_a_button_only_when_it_works(cx: &mut TestAppContext) {
        for (name, shown) in [("filming", true), ("filming-sign-in", false)] {
            let (_, cx) = open(name, cx);
            assert_eq!(cx.debug_bounds("film-change").is_some(), shown, "{name}");
        }
    }

    /// Change holds the camera while the person types, and lets it go only when it held it.
    #[gpui::test]
    fn change_pauses_the_camera_and_cancel_goes_on(cx: &mut TestAppContext) {
        let (view, cx) = open("filming", cx);
        let now = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                let wish = view.state.filming.as_ref().and_then(|screen| screen.wish);
                (view.state.film_moment(), wish)
            })
        };
        let change = |cx: &mut VisualTestContext| {
            view.update(cx, |view, cx| {
                view.handle_film_event(FilmEvent::Change, cx);
            });
        };
        let pause = Some(ShootWish::Pause);
        change(cx);
        assert_eq!(now(cx), (Some(FilmMoment::Changes), pause));
        // All of it is selected: the first key replaces the old address.
        cx.simulate_keystrokes("a . d e v");
        view.read_with(cx, |view, _| {
            let change = view.state.film_desk.change.as_ref().expect("the field");
            assert_eq!(change.typed, "a.dev");
        });
        cx.simulate_keystrokes("escape");
        assert_eq!(now(cx), (Some(FilmMoment::Films), None));

        view.update(cx, |view, cx| {
            view.steer_shoot(ShootButton::Pause, cx);
        });
        change(cx);
        cx.simulate_keystrokes("escape");
        assert_eq!(now(cx), (Some(FilmMoment::Films), pause));
    }

    /// Words end a paused take. So they go before the camera goes on, or it films more of the old
    /// site, or of a clip the person wants again.
    #[gpui::test]
    fn the_agent_has_the_words_before_the_camera_goes_on(cx: &mut TestAppContext) {
        let (view, cx) = open("filming-other-site", cx);
        let (_engine, bridge, mut sent) = TestEngine::start("kino-shoot-words");
        let mut words_then_camera = move || {
            let first = sent.try_recv();
            while sent.try_recv().is_ok() {}
            match first {
                Ok(UiCommand::SteerChat { text, go_on, .. }) if go_on.is_some() => text,
                other => panic!("the words take the go-on with them: {other:?}"),
            }
        };
        view.update(cx, |view, _| {
            view.live_bridge = Some(bridge);
            view.other_site_allowed(Ok("https://staging.example.com/".into()));
        });
        assert_eq!(
            words_then_camera(),
            "Film https://staging.example.com instead. That address is allowed."
        );
        view.update(cx, |view, _| {
            view.state.film_desk = crate::state::FilmDesk {
                watched: Some("Home page".into()),
                ..Default::default()
            };
            view.state.held = true;
            view.state.filming.as_mut().expect("a shoot").now = ShootNow::GettingReady;
            view.film_watched_again();
            assert!(!view.state.held);
        });
        assert_eq!(
            words_then_camera(),
            "Film the clip \u{201c}Home page\u{201d} again."
        );
    }

    /// Allow and Deny on both questions: the engine gets the answer, and the stage keeps an allowed
    /// place until its page is open.
    #[gpui::test]
    fn an_answer_reaches_the_engine_and_the_stage(cx: &mut TestAppContext) {
        let (view, cx) = open("filming-asks", cx);
        let (_engine, bridge, mut sent) = TestEngine::start("kino-shoot-answer");
        view.update(cx, |view, _| {
            view.live_bridge = Some(bridge);
            let engine_says = [
                ("filming-asks", true, Some(FilmMoment::Opening)),
                ("filming-asks", false, None),
                ("filming-asks-other", true, Some(FilmMoment::Opening)),
                ("filming-asks-other", false, Some(FilmMoment::Ready)),
            ];
            for (name, yes, then) in engine_says {
                view.state = crate::fixtures::fixture(name).expect("the fixture");
                let asked = view.state.decision.as_ref().expect("a question");
                let asked = asked.target.clone();
                view.answer_open_decision(None, Some(yes), None, String::new());
                assert_eq!(view.state.film_moment(), then, "{name} {yes}");
                assert!(matches!(
                    sent.try_recv(),
                    Ok(UiCommand::AnswerDecision { target, approved, always: false, .. })
                        if target == asked && approved == Some(yes)
                ));
            }
        });
    }

    /// Film the rest: the engine gives the clips left, and the agent hears their names.
    #[gpui::test]
    fn film_the_rest_names_the_clips_left(cx: &mut TestAppContext) {
        let (view, cx) = open("filming-stopped", cx);
        let (_engine, bridge, mut sent) = TestEngine::start("kino-shoot-rest");
        view.update(cx, |view, _| {
            view.live_bridge = Some(bridge);
            view.rest_allowed(Err("All clips are filmed.".into()));
            assert_eq!(view.state.film_moment(), Some(FilmMoment::SomeFilmed));
            view.rest_allowed(Ok(vec!["Prices".into(), "Sign up".into()]));
            assert_eq!(view.state.film_moment(), Some(FilmMoment::Opening));
        });
        assert!(matches!(
            sent.try_recv(),
            Ok(UiCommand::SteerChat { text, .. }) if text == "Film the rest: Prices; Sign up."
        ));
        // The other address did not open: the agent tries that one, not the old one.
        view.update(cx, |view, _| {
            view.state.film_desk.opening = None;
            let over = view.state.shoot_over.as_mut().expect("the last shoot");
            over.end.missed = Some("staging.example.com".into());
            view.rest_allowed(Ok(vec!["Prices".into()]));
        });
        assert!(matches!(
            sent.try_recv(),
            Ok(UiCommand::SteerChat { text, .. })
                if text == "Try staging.example.com again. Film: Prices."
        ));
    }

    /// Done and Cancel answer the agent's step. When its turn is over by then, it gets words.
    #[gpui::test]
    fn a_button_reaches_an_agent_whose_turn_is_over(cx: &mut TestAppContext) {
        let (_engine, bridge, mut sent) = TestEngine::start("kino-shoot-done");
        let mut press = |fixture: &str, events: &[FilmEvent], works: bool| {
            let (view, cx) = open(fixture, cx);
            view.update(cx, |view, cx| {
                view.live_bridge = Some(bridge.clone());
                view.state.voice.working = works;
                view.state.crew.clear();
                for event in events {
                    view.handle_film_event(event.clone(), cx);
                }
            });
            for _ in 0..10 {
                cx.executor().advance_clock(LOOK_AGAIN);
                cx.run_until_parked();
            }
            std::iter::from_fn(|| sent.try_recv().ok()).collect::<Vec<_>>()
        };
        let done = [FilmEvent::Steer(ShootButton::SignedIn)];
        assert!(press("filming-sign-in", &done, true).is_empty());
        assert!(matches!(
            &press("filming-sign-in", &done, false)[..],
            [UiCommand::SteerChat { text, .. }] if text == "I am signed in. Go on filming."
        ));
        let cancel = [FilmEvent::Change, FilmEvent::CancelChange];
        assert!(matches!(
            &press("filming", &cancel, false)[..],
            [UiCommand::SteerChat { text, .. }] if text == GO_ON
        ));
    }

    /// No button reaches into the chat and no strip under the window's edge, however small it is.
    #[gpui::test]
    fn the_row_fits_beside_the_chat_in_every_window(cx: &mut TestAppContext) {
        let (view, cx) = open("filming", cx);
        for (w, h) in [
            (640.0, 520.0),
            (719.0, 560.0),
            (720.0, 560.0),
            (760.0, 600.0),
            (860.0, 600.0),
        ] {
            cx.simulate_resize(size(px(w), px(h)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let row = cx.debug_bounds("shoot-row").expect("the row");
            let mut left = row.left();
            for id in ["shoot-camera", "shoot-pause", "shoot-over", "shoot-stop"] {
                let place = cx.debug_bounds(id).expect(id);
                assert!(place.left() >= left, "{id} at {w}: {place:?} in {row:?}");
                assert!(
                    place.right() <= row.right() + px(0.5),
                    "{id} at {w}: {place:?} in {row:?}"
                );
                left = place.right();
            }
            let strip = cx.debug_bounds("strip Download button").expect("a strip");
            assert!(strip.top() >= row.bottom(), "{w}: {strip:?}");
            assert!(strip.size.height >= px(44.0), "{w}: {strip:?}");
            assert!(strip.bottom() <= px(h), "{w}: {strip:?}");
        }
        view.update(cx, |view, cx| view.handle_film_event(FilmEvent::Change, cx));
        for w in [720.0, 860.0] {
            cx.simulate_resize(size(px(w), px(600.0)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let row = cx.debug_bounds("shoot-row").expect("the row");
            let field = cx.debug_bounds("film-address-field").expect("the field");
            assert!(field.size.width >= px(276.0), "{w}: {field:?}");
            assert!(field.right() <= row.right() + px(0.5), "{w}: {field:?}");
        }
    }

    /// The same button comes back under the pointer: the second press of a double-click stops
    /// nothing.
    #[gpui::test]
    fn a_double_click_on_back_to_filming_does_not_stop_the_shoot(cx: &mut TestAppContext) {
        let clock = crate::motion::hold_clock();
        let (view, cx) = open("filming-watch", cx);
        let wish = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                let shoot = view.state.filming.as_ref().expect("a shoot");
                (view.state.film_moment(), shoot.wish)
            })
        };
        let place = cx.debug_bounds("shoot-to-filming").expect("the button");
        for _ in 0..2 {
            cx.simulate_click(place.center(), Modifiers::none());
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        assert_eq!(wish(cx), (Some(FilmMoment::Films), None));
        clock.advance(TWO_PRESSES);
        cx.simulate_click(place.center(), Modifiers::none());
        assert_eq!(wish(cx).1, Some(ShootWish::Stop));
    }

    /// Between two clips Change holds the next one. A question that takes the stage closes the
    /// field and lets the camera go.
    #[gpui::test]
    fn change_holds_the_next_clip_until_something_else_has_the_stage(cx: &mut TestAppContext) {
        let (view, cx) = open("filming-ready", cx);
        let asked = crate::fixtures::fixture("filming-asks-other").expect("the fixture");
        view.update(cx, |view, cx| {
            view.handle_film_event(FilmEvent::Change, cx);
            let wish = view.state.filming.as_ref().and_then(|screen| screen.wish);
            assert_eq!(wish, Some(ShootWish::Pause));
            assert_eq!(view.active_field, ActiveTextField::FilmAddress);
            view.state.decision = asked.decision.clone();
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.state.film_moment(), Some(FilmMoment::AsksOther));
            assert_eq!(view.state.film_desk.change, None);
            assert_eq!(view.active_field, ActiveTextField::None);
            let wish = view.state.filming.as_ref().and_then(|screen| screen.wish);
            assert_eq!(wish, None);
        });
    }

    /// H holds and lets go again when the clips of a shoot that is over have the stage.
    #[gpui::test]
    fn h_lets_go_when_no_shoot_is_open(cx: &mut TestAppContext) {
        let (view, cx) = open("filming-stopped", cx);
        for held in [true, false] {
            cx.simulate_keystrokes("h");
            view.read_with(cx, |view, _| assert_eq!(view.state.held, held));
        }
    }

    /// The clip a person looked at belongs to the shoot it was filmed in.
    #[gpui::test]
    fn another_shoot_opens_on_its_page_not_on_a_clip(cx: &mut TestAppContext) {
        let (view, cx) = open("filming-watch", cx);
        view.update(cx, |view, cx| {
            let shoot = view.state.filming.as_mut().expect("a shoot");
            shoot.place = "site:https://staging.example.com".into();
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.state.film_desk.watched, None);
            assert_eq!(view.state.film_moment(), Some(FilmMoment::Films));
        });
    }

    /// The engine's yes to another address: the stage shows it, the agent hears it, and the pause
    /// ends. A refusal leaves the address in its field.
    #[gpui::test]
    fn another_address_takes_the_stage_once_the_engine_allows_it(cx: &mut TestAppContext) {
        let (view, cx) = open("filming-other-site", cx);
        view.update(cx, |view, _| {
            view.other_site_allowed(Err("kino cannot film itself.".into()));
            assert_eq!(view.state.film_moment(), Some(FilmMoment::Changes));
            view.other_site_allowed(Ok("https://learnatgodspeed.com/".into()));
            let scene = view.state.film_scene().expect("a moment");
            assert_eq!(scene.moment, FilmMoment::Opening);
            assert_eq!(scene.place, "learnatgodspeed.com");
            assert_eq!(scene.instead.as_deref(), Some("localhost:4321"));
            let wish = view.state.filming.as_ref().and_then(|screen| screen.wish);
            assert_eq!(wish, None);

            // Another page of the same site leaves nothing behind.
            view.state = crate::fixtures::fixture("filming-other-site").expect("the fixture");
            view.other_site_allowed(Ok("http://localhost:4321/pricing".into()));
            let scene = view.state.film_scene().expect("a moment");
            assert_eq!(
                (scene.place.as_str(), scene.instead),
                ("localhost:4321", None)
            );
            assert!(scene.clips.iter().any(|clip| clip.filmed.is_some()));
        });
    }
}
