//! What the app shows of a shoot (shoot.rs), and what the person's buttons ask of it. A step
//! writes here what it does; the app reads a copy at any time and never waits for a step.

use std::path::PathBuf;
use std::sync::Arc;

use kino_platform::browser::BrowserHelper;
use kino_store::FILM_SITE;
use serde_json::json;

use crate::AgentService;
use crate::shoot::{Clip, ClipState, Shoot, wrong};
use crate::types::AgentError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShootNow {
    /// The page is open and the camera is off.
    GettingReady,
    Filming,
    /// The page is in front, for the person alone.
    SigningIn,
}

/// What the person's button asked for and no step did yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

#[derive(Clone, Debug, PartialEq)]
pub struct ShootClip {
    pub name: String,
    /// The clip's file and length, once it is filmed.
    pub filmed: Option<(String, f64)>,
}

/// kino's pointer: on its way to `to` for `ms`, in points of the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShootHand {
    pub to: (f64, f64),
    pub ms: f64,
}

#[derive(Clone)]
pub struct ShootScreen {
    pub project: String,
    /// The address the page is at.
    pub url: String,
    /// The page's width and height in points.
    pub size: (f64, f64),
    pub now: ShootNow,
    pub wish: Option<ShootWish>,
    /// The clip the camera films.
    pub clip: Option<String>,
    pub clips: Vec<ShootClip>,
    /// "Clicking “Export”". The page can have written the name in it.
    pub doing: String,
    pub hand: ShootHand,
    /// The thing the pointer goes to: x, y, width, height.
    pub aim: Option<[f64; 4]>,
    /// The page as the agent saw it last, and how often it looked: the file is written again.
    pub picture: PathBuf,
    pub looks: u32,
    pub(crate) browser: Arc<BrowserHelper>,
}

pub(crate) fn clips_shown(clips: &[Clip]) -> Vec<ShootClip> {
    let shown = |clip: &Clip| ShootClip {
        name: clip.name.clone(),
        filmed: match &clip.state {
            ClipState::Filmed { media_id, seconds } => Some((media_id.clone(), *seconds)),
            ClipState::Planned => None,
        },
    };
    clips.iter().map(shown).collect()
}

impl AgentService {
    /// The shoot that is open now, for the app.
    pub fn shoot_screen(&self) -> Option<ShootScreen> {
        self.shoots().screen.lock().expect("shoot screen").clone()
    }

    pub(crate) fn set_shoot_screen(&self, screen: Option<ShootScreen>) {
        *self.shoots().screen.lock().expect("shoot screen") = screen;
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

    pub(crate) fn shoot_wish(&self) -> Option<ShootWish> {
        let screen = self.shoots().screen.lock().expect("shoot screen");
        screen.as_ref().and_then(|screen| screen.wish)
    }

    /// The person pressed a button of the filming screen. Pause, Again and Stop count from the
    /// next action on.
    pub async fn steer_shoot(&self, button: ShootButton) -> Result<(), AgentError> {
        let screen = (self.shoot_screen()).ok_or_else(|| wrong("Nothing is being filmed."))?;
        let wish = match button {
            ShootButton::Pause => Some(ShootWish::Pause),
            ShootButton::GoOn => None,
            ShootButton::Again if screen.now != ShootNow::Filming => {
                return Err(wrong("No clip is being filmed now."));
            }
            ShootButton::Again => Some(ShootWish::Again),
            ShootButton::Stop => Some(ShootWish::Stop),
            ShootButton::SignedIn => {
                let back = screen.browser.sign_in(false).await;
                back.map_err(|error| wrong(error.to_string()))?;
                self.show_shoot(|screen| screen.now = ShootNow::GettingReady);
                return Ok(());
            }
        };
        self.show_shoot(|screen| {
            // A stop stays a stop.
            if screen.wish != Some(ShootWish::Stop) {
                screen.wish = wish;
            }
        });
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
    /// The person pressed Stop filming: the shoot ends, and the next one asks again.
    pub(crate) async fn stopped_by_person(self, svc: &AgentService) -> crate::types::ToolResponse {
        for origin in &self.origins {
            let site = format!("site:{origin}");
            let known = svc.dashboard_state();
            if let Err(error) = known.spend_yes(&self.project, FILM_SITE, &site).await {
                eprintln!("kino: the yes to film {origin} was not taken back: {error}");
            }
        }
        let mut answer = self.wrap(svc).await;
        answer.text = format!(
            "The person stopped filming. Ask them what they want before you film again. {}",
            answer.text
        );
        answer
    }
}
