//! What the app shows of a shoot (shoot.rs), and what the person's buttons ask of it. A step
//! writes here what it does; the app reads a copy at any time and never waits for a step.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::AgentService;
use crate::shoot::{Clip, ClipState, Shoot, wrong};
use crate::types::AgentError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShootNow {
    /// The page is open and the camera is off.
    GettingReady,
    Filming,
    /// The page is in front, for the person alone.
    SigningIn,
}

/// What the person's button asked for and no step did yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShootWish {
    Pause,
    /// Film this clip again from its start.
    Again,
    Stop,
}

/// A button of the filming screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShootButton {
    Pause,
    GoOn,
    Again,
    Stop,
    /// Done, after signing in.
    SignedIn,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShootClip {
    pub name: String,
    /// The clip's media id and its seconds, once it is filmed.
    pub filmed: Option<(String, f64)>,
    /// The person wants it filmed again.
    pub again: bool,
}

/// The last shoot of a video, after it ended: its clips stay on the screen. Kept until the next
/// shoot begins.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShootEnd {
    pub project: String,
    /// The site or the app the clips were filmed on.
    pub place: String,
    /// The site or the app that was to come next and did not open.
    pub missed: Option<String>,
    pub size: (f64, f64),
    pub top: f64,
    pub clips: Vec<ShootClip>,
    /// The person pressed Stop filming.
    pub stopped: bool,
}

/// kino's pointer: on its way to `to` for `ms`, in points of the page.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShootHand {
    pub to: (f64, f64),
    pub ms: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShootScreen {
    pub project: String,
    /// What the clips are filmed on: `site:<origin>`, or `app:<bundle id>:<path>`. The page can be
    /// on another allowed site.
    pub place: String,
    /// The address the page is at, `app:<bundle id>` for a Mac app.
    pub url: String,
    /// The name of the Mac app that is filmed. `None` for a page.
    pub app: Option<String>,
    /// The width and height of the page or the app's window in points.
    pub size: (f64, f64),
    /// The height of the title bar in that window. The film leaves it out, and the look has it.
    pub top: f64,
    pub now: ShootNow,
    pub wish: Option<ShootWish>,
    /// The clip the camera films.
    pub clip: Option<String>,
    /// How many of the clip's actions are done, and how many there are.
    pub done: (usize, usize),
    /// How long the clip runs already, without its pauses.
    pub seconds: u64,
    /// The camera stands still: a pause began.
    pub held: bool,
    /// The pause outlasted the agent's step, so no step waits for Go on.
    pub nobody_waits: bool,
    pub clips: Vec<ShootClip>,
    /// "Clicking “Export”". The page can have written the name in it.
    pub doing: String,
    pub hand: ShootHand,
    /// The thing the pointer goes to: x, y, width, height.
    pub aim: Option<[f64; 4]>,
    /// The page as the agent saw it last, and how often it looked: the file is written again.
    pub picture: PathBuf,
    pub looks: u32,
}

impl ShootScreen {
    /// Whether this address is on the site the clips are filmed on, so that they stay.
    pub fn films_at(&self, address: &str) -> bool {
        crate::shoot_place::site_key(address).is_some_and(|key| key == self.place)
    }
}

pub(crate) fn clips_shown(clips: &[Clip]) -> Vec<ShootClip> {
    let shown = |clip: &Clip| ShootClip {
        name: clip.name.clone(),
        filmed: match &clip.state {
            ClipState::Filmed { media_id, seconds } => Some((media_id.clone(), *seconds)),
            ClipState::Planned => None,
        },
        again: false,
    };
    clips.iter().map(shown).collect()
}

/// Which clips the person wants again stays known when the list is made anew.
pub(crate) fn keep_marks(before: &[ShootClip], clips: &mut [ShootClip]) {
    for clip in clips.iter_mut().filter(|clip| clip.filmed.is_some()) {
        clip.again |= (before.iter()).any(|known| known.again && known.name == clip.name);
    }
}

impl AgentService {
    /// The shoot that is open now, for the app.
    pub fn shoot_screen(&self) -> Option<ShootScreen> {
        let mut shown = self.shoots().screen.lock().expect("shoot screen");
        let screen = shown.as_mut()?;
        // A busy recorder says nothing, and the clock keeps what it showed.
        if screen.now == ShootNow::Filming
            && let Some(recording) = self.recorder().try_snapshot()
            && recording.active
        {
            screen.seconds = recording.elapsed_secs;
            screen.held = recording.paused;
        }
        Some(screen.clone())
    }

    /// What the person asked for on the screen before still counts on the new one.
    pub(crate) fn set_shoot_screen(&self, mut screen: Option<ShootScreen>) {
        {
            let mut shown = self.shoots().screen.lock().expect("shoot screen");
            if let (Some(before), Some(next)) = (shown.as_ref(), screen.as_mut()) {
                next.wish = before.wish;
                next.nobody_waits = before.nobody_waits;
                keep_marks(&before.clips, &mut next.clips);
            }
            *shown = screen;
        }
        self.emit_event(json!({ "type": "shoot" }));
    }

    /// Changes what the app shows of the open shoot.
    pub(crate) fn show_shoot(&self, change: impl FnOnce(&mut ShootScreen)) {
        let changed = {
            let mut screen = self.shoots().screen.lock().expect("shoot screen");
            let Some(screen) = screen.as_mut() else {
                return;
            };
            let before = screen.now;
            change(screen);
            screen.now != before
        };
        if changed {
            self.emit_event(json!({ "type": "shoot" }));
        }
    }

    /// Whether kino's browser is in front of the person now, to sign in.
    pub(crate) fn person_signs_in(&self) -> bool {
        (self.shoot_screen()).is_some_and(|screen| screen.now == ShootNow::SigningIn)
    }

    /// Refuses an agent's recording while the person signs in.
    pub(crate) fn may_record(&self) -> Result<(), AgentError> {
        if self.person_signs_in() {
            return Err(AgentError::Locked(
                "The person is signing in, in kino's browser, and a recording could film what they type. Wait until they are done, then send this again.".into(),
            ));
        }
        Ok(())
    }

    /// The person wrote to the agents of this video. A step that films it ends for that.
    pub fn person_spoke(&self, project: &str) {
        let shoots = self.shoots();
        let films = (self.shoot_screen()).is_some_and(|screen| screen.project == project);
        // With no step at work the next one finds the words in the inbox, if they are still new.
        if films && shoots.open.try_lock().is_err() {
            shoots.spoke.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn shoot_wish(&self) -> Option<ShootWish> {
        let screen = self.shoots().screen.lock().expect("shoot screen");
        screen.as_ref().and_then(|screen| screen.wish)
    }

    /// The person's words of `sent` reached the agent, and the pause they were written in ends.
    /// One that began after them goes on, and so does the pause of another video.
    pub async fn go_on_after(&self, project: &str, sent: Instant) -> Result<(), AgentError> {
        let since = *self.shoots().paused.lock().expect("shoot pause");
        let films = (self.shoot_screen()).is_some_and(|screen| screen.project == project);
        if !films || since.is_some_and(|since| since > sent) {
            return Ok(());
        }
        self.steer_shoot(project, ShootButton::GoOn).await
    }

    /// The person pressed a button of the filming screen. Pause, Again and Stop count from the
    /// next action on.
    pub async fn steer_shoot(&self, project: &str, button: ShootButton) -> Result<(), AgentError> {
        let screen = (self
            .shoot_screen()
            .filter(|screen| screen.project == project))
        .ok_or_else(|| wrong("Nothing is being filmed."))?;
        self.shoots().used_now();
        if button == ShootButton::Pause {
            *self.shoots().paused.lock().expect("shoot pause") = Some(Instant::now());
        }
        let wish = match button {
            ShootButton::Pause => Some(ShootWish::Pause),
            ShootButton::GoOn => None,
            ShootButton::Again => Some(ShootWish::Again),
            ShootButton::Stop => Some(ShootWish::Stop),
            ShootButton::SignedIn => {
                let browser = self.shoots().browser.lock().expect("shoot browser").clone();
                if let Some(browser) = browser {
                    let back = browser.sign_in(false).await;
                    back.map_err(|error| wrong(error.to_string()))?;
                }
                self.show_shoot(|screen| screen.now = ShootNow::GettingReady);
                return Ok(());
            }
        };
        if button == ShootButton::Stop {
            // Also when the shoot ends by something else before a step sees the wish.
            let known = self.dashboard_state();
            if let Err(error) = known.stop_filming(&screen.project).await {
                eprintln!("kino: the yes to film was not taken back: {error}");
            }
        }
        let mut too_late = false;
        self.show_shoot(|screen| {
            too_late = wish == Some(ShootWish::Again) && screen.now != ShootNow::Filming;
            // A stop stays a stop.
            if !too_late && screen.wish != Some(ShootWish::Stop) {
                screen.wish = wish;
                screen.nobody_waits &= wish.is_some();
            }
        });
        if too_late {
            return Err(wrong("No clip is being filmed now."));
        }
        if button == ShootButton::Stop {
            // A step that runs ends the shoot itself, and its answer says so. This waits for it.
            let mut open = self.shoots().open.clone().lock_owned().await;
            if self.shoot_wish() == Some(ShootWish::Stop)
                && let Some(shoot) = open.take()
            {
                let project = shoot.project.clone();
                let told = shoot.stopped_by_person(self).await;
                let line = crate::notes::inbox_entry("stop", told.text);
                let state = self.agent_state();
                state
                    .update(&project, |state| state.inbox.push(line))
                    .await?;
            }
        }
        Ok(())
    }
}

impl Shoot {
    /// The person pressed Stop filming: the shoot ends.
    pub(crate) async fn stopped_by_person(self, svc: &AgentService) -> crate::types::ToolResponse {
        let mut answer = self.wrap(svc).await;
        answer.text = format!(
            "The person stopped filming. Ask them what they want before you film again. {}",
            answer.text
        );
        answer
    }
}
