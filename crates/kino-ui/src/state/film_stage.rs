//! Which moment of filming a page or an app the stage shows, and what the screen needs for it.

use kino_agent::shoot_screen::{ShootClip, ShootEnd, ShootNow, ShootScreen};
use serde::{Deserialize, Serialize};

use super::{AppState, StageMode};

/// The page of a shoot that is not open yet, in points.
const PLANNED_PAGE: (f64, f64) = (1280.0, 800.0);

/// What the agent wants to film: the facts of its question.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FilmAsk {
    /// The site or the app's name.
    pub place: String,
    /// The place that is open now and closes for this one.
    pub instead: Option<String>,
    pub clips: Vec<String>,
}

/// The person types another address.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AddressChange {
    pub typed: String,
    /// The camera ran, and stands still for this.
    pub paused: bool,
}

/// The person allowed a place, and its page is not open yet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FilmOpening {
    pub place: String,
    pub instead: Option<String>,
    pub clips: Vec<ShootClip>,
    /// The address of the shoot that was open then.
    pub old_url: Option<String>,
}

/// What the person does on the filming screen of the open video.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FilmDesk {
    pub opening: Option<FilmOpening>,
    pub change: Option<AddressChange>,
    /// The name of the filmed clip they look at.
    pub watched: Option<String>,
    /// The engine has not answered yet: another address, or the rest of the clips.
    pub sends: bool,
}

/// The last shoot, and whether its clips still have the stage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShootOver {
    pub end: ShootEnd,
    /// The revision of its video when it ended.
    pub rev: u64,
    pub left: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilmMoment {
    /// The agent asks to film.
    Asks,
    /// It asks for another place while a shoot is open.
    AsksOther,
    /// Allowed, and the page is not open yet.
    Opening,
    /// The page is open and the camera is off.
    Ready,
    Films,
    /// The person types another address.
    Changes,
    /// The person looks at a filmed clip.
    Watches,
    SignsIn,
    /// The shoot is over and clips are missing.
    SomeFilmed,
    AllFilmed,
}

impl FilmMoment {
    /// Whether the picture is a filmed clip, not the page.
    pub fn shows_clip(self) -> bool {
        matches!(self, Self::Watches | Self::SomeFilmed | Self::AllFilmed)
    }

    /// Whether a press on a filmed strip plays it.
    pub fn plays_clips(self) -> bool {
        matches!(self, Self::Ready | Self::Films) || self.shows_clip()
    }
}

/// Everything the filming screen shows.
#[derive(Clone, Debug, PartialEq)]
pub struct FilmScene {
    pub moment: FilmMoment,
    pub place: String,
    pub instead: Option<String>,
    /// The place that was to be filmed next and did not open.
    pub missed: Option<String>,
    /// The typed address is another page of the site that is filmed, so its clips stay.
    pub same_site: bool,
    pub size: (f64, f64),
    pub top: f64,
    pub clips: Vec<ShootClip>,
    /// The open shoot.
    pub screen: Option<ShootScreen>,
    pub watched: Option<String>,
    /// The panel asks the person something.
    pub asks: bool,
    /// The person holds the whole video, and the camera with it.
    pub held: bool,
    pub works: bool,
    /// There is a video to go back to.
    pub has_video: bool,
    pub sends: bool,
}

impl FilmScene {
    /// The filmed clip on the stage: its media id, and whether it plays.
    pub fn clip_on_stage(&self) -> Option<(&str, bool)> {
        let clip = match (&self.watched, self.moment) {
            (Some(name), _) => self.clips.iter().find(|clip| clip.name == *name),
            (None, FilmMoment::SomeFilmed) => self.clips.iter().rfind(|clip| clip.filmed.is_some()),
            (None, FilmMoment::AllFilmed) => self.clips.first(),
            _ => None,
        }?;
        let (id, _) = clip.filmed.as_ref()?;
        Some((id, self.watched.is_some()))
    }

    /// The page of the film: an app's title bar is not in it.
    pub fn page(&self) -> (f64, f64) {
        (self.size.0.max(1.0), (self.size.1 - self.top).max(1.0))
    }
}

/// What is filmed, as people say it: the app's name, or the site without `https://` and the page's
/// own path.
pub fn film_place(url: &str, app: Option<&str>) -> String {
    if let Some(name) = app {
        return name.to_string();
    }
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    rest[..end].trim_start_matches("www.").to_string()
}

/// The address as people type it.
pub fn plain_address(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.trim_end_matches('/')
}

pub fn still_to_film(clip: &ShootClip) -> bool {
    clip.filmed.is_none() || clip.again
}

/// Clips nobody filmed yet.
pub fn planned(names: &[String]) -> Vec<ShootClip> {
    let clip = |name: &String| ShootClip {
        name: name.clone(),
        filmed: None,
        again: false,
    };
    names.iter().map(clip).collect()
}

impl AppState {
    /// The clips of the shoot that is over, while they have the stage.
    pub fn film_end(&self) -> Option<&ShootEnd> {
        let over = (self.shoot_over.as_ref()).filter(|over| !over.left)?;
        (over.end.project == self.project.id).then_some(&over.end)
    }

    /// The clip the person looks at. It has to be filmed.
    fn film_watched(&self, clips: &[ShootClip]) -> Option<&String> {
        let name = self.film_desk.watched.as_ref()?;
        let filmed = |clip: &ShootClip| clip.name == *name && clip.filmed.is_some();
        clips.iter().any(filmed).then_some(name)
    }

    /// The question to film a page or an app. An agent that asks has no camera running.
    fn film_ask(&self) -> Option<&FilmAsk> {
        let shoot = self.filming.as_ref();
        let off = shoot.is_none_or(|screen| screen.now == ShootNow::GettingReady);
        (self.decision.as_ref().filter(|_| off)?).film.as_ref()
    }

    /// The clips of a question. The next shoot keeps what the last one filmed at the same place.
    fn asked_clips(&self, ask: &FilmAsk) -> Vec<ShootClip> {
        let over = self.shoot_over.as_ref().map(|over| &over.end);
        let place = film_place(&ask.place, None);
        let same = over
            .filter(|end| end.project == self.project.id && film_place(&end.place, None) == place);
        let mut clips = planned(&ask.clips);
        for clip in &mut clips {
            let before = same.and_then(|end| end.clips.iter().find(|old| old.name == clip.name));
            if let Some(before) = before {
                clip.clone_from(before);
            }
        }
        clips
    }

    /// The allowed place, until its page is open.
    pub fn film_opening(&self) -> Option<&FilmOpening> {
        let opening = self.film_desk.opening.as_ref()?;
        let shoot = self.filming.as_ref();
        let old = shoot.is_none_or(|screen| Some(&screen.url) == opening.old_url.as_ref());
        old.then_some(opening)
    }

    /// Which moment of filming has the stage. `None` while it shows something else.
    pub fn film_moment(&self) -> Option<FilmMoment> {
        if !self.video_on_screen() || self.picks_on_film() {
            return None;
        }
        let shoot = self.filming.as_ref();
        if let Some(ask) = self.film_ask() {
            let other = ask.instead.is_some() && shoot.is_some();
            return Some(if other {
                FilmMoment::AsksOther
            } else {
                FilmMoment::Asks
            });
        }
        if self.film_opening().is_some() {
            return Some(FilmMoment::Opening);
        }
        if let Some(screen) = shoot {
            return Some(match screen.now {
                ShootNow::SigningIn => FilmMoment::SignsIn,
                _ if self.film_desk.change.is_some() => FilmMoment::Changes,
                _ if self.film_watched(&screen.clips).is_some() => FilmMoment::Watches,
                ShootNow::Filming => FilmMoment::Films,
                ShootNow::GettingReady => FilmMoment::Ready,
            });
        }
        // A video that is saved, or was just saved, has the stage.
        let saves = (self.voice.active_render.as_ref()).is_some_and(|render| render.takes_stage);
        let looks_elsewhere = self.stage_mode == StageMode::Storyboard;
        if saves || self.render_done.is_some() || looks_elsewhere {
            return None;
        }
        let end = self.film_end()?;
        let missing = self.film_missed().is_some() || end.clips.iter().any(still_to_film);
        Some(if missing {
            FilmMoment::SomeFilmed
        } else {
            FilmMoment::AllFilmed
        })
    }

    /// The other place that did not open after the shoot that is over.
    fn film_missed(&self) -> Option<&String> {
        let end = self.film_end()?;
        end.missed.as_ref().filter(|missed| **missed != end.place)
    }

    /// Whether the typed address is another page of the site that is filmed, with clips to keep.
    fn types_same_site(&self) -> bool {
        let (Some(change), Some(screen)) = (&self.film_desk.change, &self.filming) else {
            return false;
        };
        let typed = change.typed.trim();
        typed != plain_address(&screen.url)
            && screen.films_at(typed)
            && screen.clips.iter().any(|clip| clip.filmed.is_some())
    }

    /// The filming screen as it is now.
    pub fn film_scene(&self) -> Option<FilmScene> {
        let moment = self.film_moment()?;
        let shoot = self.filming.as_ref();
        let (place, instead, clips) = if let Some(ask) = self.film_ask() {
            let old = shoot.filter(|_| moment == FilmMoment::AsksOther);
            let clips = old.map_or_else(|| self.asked_clips(ask), |screen| screen.clips.clone());
            (ask.place.clone(), ask.instead.clone(), clips)
        } else if let Some(opening) = self.film_opening() {
            let clips = opening.clips.clone();
            (opening.place.clone(), opening.instead.clone(), clips)
        } else if let Some(screen) = shoot {
            let place = film_place(&screen.url, screen.app.as_deref());
            (place, None, screen.clips.clone())
        } else {
            let end = self.film_end()?;
            (film_place(&end.place, None), None, end.clips.clone())
        };
        let end = self.film_end();
        let (size, top) = shoot
            .map(|screen| (screen.size, screen.top))
            .or(end.map(|end| (end.size, end.top)))
            .unwrap_or((PLANNED_PAGE, 0.0));
        let watched = self.film_watched(&clips).cloned();
        Some(FilmScene {
            moment,
            place,
            instead,
            missed: (moment == FilmMoment::SomeFilmed)
                .then(|| self.film_missed().map(|place| film_place(place, None)))
                .flatten(),
            same_site: moment == FilmMoment::Changes && self.types_same_site(),
            size,
            top,
            watched: watched.filter(|_| moment.shows_clip()),
            clips,
            screen: shoot.cloned(),
            asks: self.asks_in_panel(),
            held: self.held,
            works: self.any_agent_working(),
            has_video: !self.layers.is_empty(),
            sends: self.film_desk.sends,
        })
    }

    /// Takes over what the engine says of the last shoot. Its clips leave the stage for good once
    /// the video changes.
    pub fn follow_shoot_end(&mut self, end: Option<ShootEnd>) {
        self.shoot_over = end.map(|end| {
            let known = self.shoot_over.take().filter(|over| over.end == end);
            let rev = if self.project.id == end.project {
                self.project.rev
            } else {
                let card = self.projects.iter().find(|card| card.id == end.project);
                card.map_or(0, |card| card.rev)
            };
            match known {
                Some(over) => ShootOver {
                    left: over.left || over.rev != rev,
                    ..over
                },
                None => ShootOver {
                    end,
                    rev,
                    left: false,
                },
            }
        });
    }

    /// The person allowed this place: the stage keeps it until its page is open.
    pub fn opens_film(&mut self, place: String, instead: Option<String>, clips: Vec<ShootClip>) {
        self.film_desk = FilmDesk {
            opening: Some(FilmOpening {
                place,
                instead,
                clips,
                old_url: self.filming.as_ref().map(|screen| screen.url.clone()),
            }),
            ..FilmDesk::default()
        };
    }

    /// The person answered the question to film `ask`.
    pub fn answered_film(&mut self, ask: FilmAsk, allowed: bool) {
        if !allowed {
            self.film_desk.opening = None;
            return;
        }
        let old = self.filming.as_ref().filter(|_| ask.instead.is_some());
        let clips = old.map_or_else(|| self.asked_clips(&ask), |screen| screen.clips.clone());
        self.opens_film(ask.place, ask.instead, clips);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::fixture;

    fn moment(state: &AppState) -> Option<FilmMoment> {
        state.film_scene().map(|scene| scene.moment)
    }

    #[test]
    fn every_fixture_is_its_own_moment() {
        for (name, is) in [
            ("filming-asks", FilmMoment::Asks),
            ("filming", FilmMoment::Films),
            ("filming-ready", FilmMoment::Ready),
            ("filming-other-site", FilmMoment::Changes),
            ("filming-asks-other", FilmMoment::AsksOther),
            ("filming-watch", FilmMoment::Watches),
            ("filming-sign-in", FilmMoment::SignsIn),
            ("filming-stopped", FilmMoment::SomeFilmed),
            ("filming-done", FilmMoment::AllFilmed),
        ] {
            let state = fixture(name).expect(name);
            assert_eq!(moment(&state), Some(is), "{name}");
        }
        assert_eq!(moment(&fixture("cutting").expect("a video")), None);
    }

    #[test]
    fn an_allowed_place_stays_until_its_page_is_open_and_a_denied_one_goes() {
        let mut state = fixture("filming-asks-other").expect("the fixture");
        let ask = |state: &mut AppState| {
            let ask = state.decision.take().and_then(|ask| ask.film);
            ask.expect("a film question")
        };
        let asked = ask(&mut state);
        let mut denied = state.clone();
        denied.answered_film(asked.clone(), false);
        assert_eq!(moment(&denied), Some(FilmMoment::Ready));

        state.answered_film(asked, true);
        // The page before it is still open, and then none is.
        for shoot in [state.filming.clone(), None] {
            state.filming = shoot;
            let scene = state.film_scene().expect("a scene");
            assert_eq!(scene.moment, FilmMoment::Opening);
            assert_eq!(scene.place, "learnatgodspeed.com");
            assert!(scene.clips[0].filmed.is_some());
        }
        state.filming = fixture("filming-ready")
            .expect("the fixture")
            .filming
            .take();
        state.filming.as_mut().expect("a shoot").url = "https://learnatgodspeed.com/".into();
        assert_eq!(moment(&state), Some(FilmMoment::Ready));
    }

    /// The next shoot at the same place keeps what is filmed, so its question shows it.
    #[test]
    fn a_question_after_a_stop_shows_the_clips_that_stay() {
        let mut state = fixture("filming-asks").expect("the fixture");
        let mut stopped = fixture("filming-stopped").expect("the fixture");
        let asks = |state: &AppState| {
            let scene = state.film_scene().expect("a scene");
            let left = scene.clips.iter().filter(|clip| still_to_film(clip));
            (scene.moment, scene.clips.len(), left.count())
        };
        let all = state.film_scene().expect("a scene").clips.len();
        assert_eq!(asks(&state), (FilmMoment::Asks, all, all));
        let over = stopped.shoot_over.as_mut().expect("a shoot that is over");
        let left = over.end.clips.iter().filter(|clip| still_to_film(clip));
        let left = left.count();
        over.end.project.clone_from(&state.project.id);
        state.shoot_over = stopped.shoot_over.take();
        assert!(left < all);
        assert_eq!(asks(&state), (FilmMoment::Asks, all, left));

        let ask = state.decision.take().and_then(|ask| ask.film);
        state.answered_film(ask.expect("a film question"), true);
        assert_eq!(asks(&state), (FilmMoment::Opening, all, left));
        state.film_desk.opening = None;
        let over = state.shoot_over.as_mut().expect("a shoot that is over");
        over.end.place = "elsewhere.dev".into();
        state.decision = fixture("filming-asks")
            .expect("the fixture")
            .decision
            .take();
        assert_eq!(asks(&state), (FilmMoment::Asks, all, all));
    }

    #[test]
    fn the_filmed_clips_leave_once_the_video_changes() {
        let mut state = fixture("filming-done").expect("the fixture");
        let end = state.shoot_over.take().map(|over| over.end);
        state.follow_shoot_end(end.clone());
        state.follow_shoot_end(end.clone());
        assert_eq!(moment(&state), Some(FilmMoment::AllFilmed));
        state.project.rev += 1;
        state.follow_shoot_end(end.clone());
        assert_eq!(moment(&state), None);
        state.project.rev -= 1;
        state.follow_shoot_end(end);
        assert_eq!(moment(&state), None);
    }

    #[test]
    fn the_storyboard_takes_the_stage_from_the_filmed_clips() {
        let mut state = fixture("filming-stopped").expect("the fixture");
        state.stage_mode = StageMode::Storyboard;
        assert_eq!(moment(&state), None);
        state.stage_mode = StageMode::Live;
        assert_eq!(moment(&state), Some(FilmMoment::SomeFilmed));
    }

    /// All clips are there, and the place the person typed after them is not.
    #[test]
    fn a_place_that_did_not_open_is_named() {
        let mut state = fixture("filming-done").expect("the fixture");
        let over = state.shoot_over.as_mut().expect("a shoot that is over");
        over.end.missed = Some("localhost:3001".into());
        let scene = state.film_scene().expect("a scene");
        assert_eq!(scene.moment, FilmMoment::SomeFilmed);
        assert_eq!(scene.missed.as_deref(), Some("localhost:3001"));
        assert_eq!(scene.place, "localhost:4321");
    }

    #[test]
    fn a_site_goes_by_its_host_and_an_app_by_its_name() {
        assert_eq!(film_place("https://www.a.com:81/b?c", None), "a.com:81");
        assert_eq!(film_place("app:test.harbor", Some("Harbor")), "Harbor");
    }
}
