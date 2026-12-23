//! The clips of a shoot (shoot.rs) that the person wants again, and what stays of it when it ends:
//! its clips are on the screen until the next shoot, which goes on with them at the same place.

use serde_json::json;

use crate::AgentService;
use crate::shoot::{Clip, ClipState, Shoot, tell_agent, wrong};
use crate::shoot_place::{Place, for_person};
use crate::shoot_screen::{ShootClip, ShootEnd, ShootWish, clips_shown, keep_marks};
use crate::types::AgentError;

/// The last shoot, once it is over.
pub(crate) struct Ended {
    shown: ShootEnd,
    /// What the clips were filmed on.
    place: Place,
    /// What the next shoot films: a place that did not open is tried again.
    next: Place,
}

impl Ended {
    /// The clips the next shoot has to film. At another place these are all of them.
    fn left(&self) -> Vec<String> {
        if self.next.key == self.place.key {
            return left(&self.shown.clips);
        }
        let clips = self.shown.clips.iter();
        clips.map(|clip| clip.name.clone()).collect()
    }
}

fn wanted_again(names: &[String]) -> String {
    let said = |name: &String| format!("The person wants “{name}” filmed again.");
    names.iter().map(said).collect::<Vec<_>>().join(" ")
}

impl AgentService {
    /// The last shoot, once it is over.
    pub fn shoot_end(&self) -> Option<ShootEnd> {
        let screen = self.shoots().screen.lock().expect("shoot screen");
        // Still kept while the next shoot opens, in case that one does not.
        if screen.is_some() {
            return None;
        }
        let ended = self.shoots().ended.lock().expect("ended shoot");
        ended.as_ref().map(|ended| ended.shown.clone())
    }

    /// The person wants one filmed clip again, while the shoot goes on. A take that runs goes on.
    pub async fn film_clip_again(&self, project: &str, clip: &str) -> Result<(), AgentError> {
        let mut marked = Err("Nothing is being filmed now.");
        self.show_shoot(|screen| {
            if screen.project != project {
                return;
            }
            let found = screen.clips.iter_mut().find(|known| known.name == clip);
            marked = match found {
                Some(found) if found.filmed.is_some() => {
                    Ok(!std::mem::replace(&mut found.again, true))
                }
                Some(_) => Err("That clip is not filmed yet."),
                None => Err("That clip is not part of this shoot."),
            };
        });
        let new = marked.map_err(|why| AgentError::Internal(why.into()))?;
        self.shoots().used_now();
        if new {
            self.emit_event(json!({ "type": "shoot" }));
            tell_agent(self, project, wanted_again(&[clip.to_string()])).await;
        }
        Ok(())
    }

    /// Film the rest: the person's yes for the same place, which Stop had used up. Gives the names
    /// of the clips left. Only the app's window calls this, never a tool.
    pub async fn film_the_rest(&self, project: &str) -> Result<Vec<String>, AgentError> {
        let no = |why: &str| AgentError::Internal(why.into());
        if self.shoot_screen().is_some() {
            return Err(no("Something is being filmed already."));
        }
        let (mut film, left) = {
            let ended = self.shoots().ended.lock().expect("ended shoot");
            let ended = (ended.as_ref())
                .filter(|ended| ended.shown.project == project)
                .ok_or_else(|| no("kino no longer knows these clips. Ask your agent to film."))?;
            (ended.next.question.clone(), ended.left())
        };
        if left.is_empty() {
            return Err(no("All clips are filmed."));
        }
        if let Some(facts) = &mut film.spec {
            facts["clips"] = json!(left);
        }
        self.person_films(project, film).await?;
        Ok(left)
    }

    /// Brings the sign-in window to the front again.
    pub async fn show_sign_in(&self) -> Result<(), AgentError> {
        let over = || AgentError::Internal("Nobody is signing in now.".into());
        if !self.person_signs_in() {
            return Err(over());
        }
        let browser = self.shoots().browser.lock().expect("shoot browser").clone();
        let shown = browser.ok_or_else(over)?.show_sign_in().await;
        match shown.map_err(|error| for_person(wrong(error.to_string())))? {
            true => Ok(()),
            false => Err(over()),
        }
    }

    /// The names of the clips of the open shoot that still have to be filmed, and of those the
    /// ones the person wants again.
    pub(crate) fn clips_left(&self) -> (Vec<String>, Vec<String>) {
        let screen = self.shoots().screen.lock().expect("shoot screen");
        let clips = screen.as_ref().map_or(&[][..], |screen| &screen.clips);
        let again = clips.iter().filter(|clip| clip.again);
        (left(clips), again.map(|clip| clip.name.clone()).collect())
    }

    /// What the last shoot of this video filmed at this place. Every film still exists.
    pub(crate) fn clips_from_before(&self, project: &str, place: &Place) -> Vec<Clip> {
        let ended = self.shoots().ended.lock().expect("ended shoot");
        let same = (ended.as_ref())
            .filter(|ended| ended.shown.project == project && ended.place.key == place.key);
        let clip = |shown: &ShootClip| Clip {
            name: shown.name.clone(),
            state: match &shown.filmed {
                Some((media_id, seconds)) if self.has_film(media_id) => ClipState::Filmed {
                    media_id: media_id.clone(),
                    seconds: *seconds,
                },
                _ => ClipState::Planned,
            },
            older: Vec::new(),
        };
        same.map_or_else(Vec::new, |ended| {
            ended.shown.clips.iter().map(clip).collect()
        })
    }

    fn has_film(&self, media_id: &str) -> bool {
        matches!(self.media().read_record(media_id), Ok(Some(_)))
    }

    /// The clips the app shows while `shoot` opens its page.
    pub(crate) fn clips_going_to(&self, shoot: &Shoot) -> Vec<ShootClip> {
        let mut clips = clips_shown(&shoot.clips);
        if (shoot.opens.as_ref()).is_some_and(|place| place.key != shoot.place.key) {
            for clip in &mut clips {
                clip.filmed = None;
            }
        }
        let ended = self.shoots().ended.lock().expect("ended shoot");
        if let Some(ended) = &*ended {
            keep_marks(&ended.shown.clips, &mut clips);
        }
        clips
    }
}

fn left(clips: &[ShootClip]) -> Vec<String> {
    let left = |clip: &&ShootClip| clip.filmed.is_none() || clip.again;
    let left = clips.iter().filter(left);
    left.map(|clip| clip.name.clone()).collect()
}

impl Shoot {
    /// Its page is open now. The clips of another place are planned again, and wrap deletes their
    /// films when nothing uses them.
    pub(crate) fn is_open(&mut self, svc: &AgentService) {
        let Some(place) = self.opens.take() else {
            return;
        };
        *svc.shoots().ended.lock().expect("ended shoot") = None;
        if self.place.key != place.key {
            self.told_again.clear();
            for clip in &mut self.clips {
                let state = std::mem::replace(&mut clip.state, ClipState::Planned);
                if let ClipState::Filmed { media_id, .. } = state {
                    clip.older.push(media_id);
                }
            }
        }
        self.place = place;
    }

    /// Nothing of the page is there, so nothing stays open for it.
    pub(crate) async fn did_not_open(self, svc: &AgentService, why: String) -> AgentError {
        let ended = self.wrap(svc).await.text;
        wrong(format!(
            "{why}. The shoot ended with it: start again with step shoot. {ended}"
        ))
    }

    /// What the clips are, for the answer that opened the page.
    pub(crate) fn clips_told(&self, svc: &AgentService) -> String {
        let names: Vec<&str> = self.clips.iter().map(|clip| clip.name.as_str()).collect();
        let (left, again) = svc.clips_left();
        let mut text = format!("Clips: {}.", names.join("; "));
        if left.len() < names.len() {
            text.push_str(&format!(
                " Filmed already, and kept: {}.",
                names
                    .into_iter()
                    .filter(|name| !left.iter().any(|left| left == name))
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }
        if !again.is_empty() {
            text.push_str(&format!(" {}", wanted_again(&again)));
        }
        text
    }

    /// What is still to film, for the answer of a take.
    pub(crate) fn left_told(&self, svc: &AgentService) -> String {
        let (left, again) = svc.clips_left();
        if left.is_empty() {
            return "All clips are filmed: wrap when you have the takes you want.".into();
        }
        let still = format!("Still to film: {}. Then wrap.", left.join("; "));
        match again.is_empty() {
            true => still,
            false => format!("{} {still}", wanted_again(&again)),
        }
    }

    /// Refuses the first wrap that leaves out a clip the person wants again.
    pub(crate) fn may_wrap(&mut self, svc: &AgentService) -> Result<(), AgentError> {
        let (_, again) = svc.clips_left();
        if again.iter().all(|name| self.told_again.contains(name)) {
            return Ok(());
        }
        let said = wanted_again(&again);
        self.told_again = again;
        Err(wrong(format!(
            "{said} Film it with step take, or send wrap again to end without it."
        )))
    }

    /// Keeps the clips for the app and for the next shoot, when there are any. When the page did not
    /// open, the ones of the shoot before stay as they are, and the app says what did not open.
    pub(crate) fn keeps_its_clips(&self, svc: &AgentService) {
        let screen = svc.shoots().screen.lock().expect("shoot screen");
        let stopped = (screen.as_ref()).is_some_and(|screen| screen.wish == Some(ShootWish::Stop));
        let mut ended = svc.shoots().ended.lock().expect("ended shoot");
        if let Some(place) = &self.opens {
            if let Some(before) = (ended.as_mut()).filter(|end| end.shown.project == self.project) {
                before.shown.stopped |= stopped;
                before.shown.missed = (!stopped).then(|| place.name.clone());
                before.next = if stopped { &before.place } else { place }.clone();
            }
            return;
        }
        let mut clips = clips_shown(&self.clips);
        if clips.iter().all(|clip| clip.filmed.is_none()) {
            return;
        }
        if let Some(screen) = &*screen {
            keep_marks(&screen.clips, &mut clips);
        }
        let shown = ShootEnd {
            project: self.project.clone(),
            place: self.place.name.clone(),
            missed: None,
            size: self.page.size,
            top: self.page.top,
            clips,
            stopped,
        };
        *ended = Some(Ended {
            shown,
            place: self.place.clone(),
            next: self.place.clone(),
        });
    }
}

#[cfg(all(test, unix))]
#[path = "shoot_end_tests.rs"]
mod tests;
