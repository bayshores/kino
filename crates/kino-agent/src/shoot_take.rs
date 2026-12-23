//! take {clip, actions}: one clip of a shoot (shoot.rs), filmed from a finished list of actions.
//! Everything that can go wrong before the first action is checked with the camera off.

use serde_json::{Value, json};

use crate::shoot::{Clip, ClipState, Shoot, find_clip, waits};
use crate::shoot_actions::{
    Action, Call, End, Page, Pause, Target, page_words, read_actions, rolls,
};
use crate::shoot_screen::{ShootNow, ShootWish, clips_shown};
use crate::types::{AgentError, ToolResponse};

/// A clip that runs longer ends by itself.
const MOST_SECONDS: u32 = 180;
/// Told when the person wanted a clip again and that did not work.
const FILMED_BEFORE: &str =
    "The person wanted this clip filmed again. Its first film is gone, but its actions were done.";

fn wrong(message: String) -> AgentError {
    AgentError::InvalidInput(message)
}

impl Shoot {
    pub(crate) async fn take(
        &mut self,
        call: &Call,
        options: &Value,
    ) -> Result<ToolResponse, AgentError> {
        let name = page_words(options["clip"].as_str().unwrap_or_default(), 80);
        if name.is_empty() {
            return Err(wrong(
                "take needs clip, the name of the clip to film.".into(),
            ));
        }
        let actions = read_actions(options, true)?;
        self.page.can(&actions)?;
        // The film starts on the page it is about, not on the way there.
        let gotos = actions
            .iter()
            .take_while(|a| matches!(a, Action::Goto { .. }))
            .count();
        let (before, filmed) = actions.split_at(gotos);
        if filmed.is_empty() {
            return Err(wrong("A take needs something to film after goto.".into()));
        }
        self.page.forget_yes(call, &actions).await?;
        // Filmed again, it begins on the page it began on.
        let start = [Action::Goto {
            to: self.page.url.clone(),
        }];
        let replay: Vec<Action> = start.iter().chain(before).cloned().collect();
        let (mut before, mut again) = (before, false);
        let (film, done, end) = loop {
            let noted = self.page.notes.len();
            let nothing = match self.film(call, &name, before, filmed).await {
                Ok(Ok((film, done, end))) => {
                    if !self.film_ends(call, end.as_ref()) {
                        break (film, done, end);
                    }
                    self.drop_film(call, &film).await;
                    if self.page.app.is_some() {
                        // An app stands where the first try left it, and has no address to go to.
                        let text = format!(
                            "The person wants \"{name}\" filmed again, so this film is gone. {} Then send this take again.",
                            self.page.afresh()
                        );
                        let data = json!({ "clip": name, "filmed": false });
                        return Ok(ToolResponse::ok(data, text));
                    }
                    self.page.notes.truncate(noted);
                    (before, again) = (&replay, true);
                    continue;
                }
                Ok(Err(end)) => not_filmed(&self.page, &name, end),
                Err(error) => Err(error),
            };
            return match nothing {
                nothing if !again => nothing,
                Ok(mut answer) => {
                    answer.text = format!("{FILMED_BEFORE} {}", answer.text);
                    Ok(answer)
                }
                Err(error) => Err(wrong(format!("{FILMED_BEFORE} {error}"))),
            };
        };
        let recorder = call.svc.recorder();
        let svc = &call.svc;
        // The part filmed until the person spoke is kept. Anything else that went wrong is not.
        let part = matches!(end, Some(End::Person(_) | End::FilmOver));
        let saved = match &end {
            Some(End::Person(Pause::Stop)) => None,
            None | Some(End::Person(_) | End::FilmOver) => {
                Some(recorder.end_film(svc, &film).await)
            }
            Some(End::Failed(_) | End::Asks(_) | End::Dropped) => None,
        };
        match &saved {
            Some(Ok(_)) => self.camera_off(call),
            _ => self.drop_film(call, &film).await,
        }
        let count = format!("{done} of {} actions", filmed.len());
        let ((mut data, told), end) = match (saved, end) {
            (Some(saved), end) => (saved?, end),
            (None, Some(End::Asks(mut answer))) => {
                answer.text = format!(
                    "The take stopped after {count}, and its clip is gone.\n{}",
                    answer.text
                );
                if waits(&answer) {
                    answer.text.push_str(&again_after_yes(&self.page));
                }
                return Ok(*answer);
            }
            (None, end) => {
                let why = match end {
                    Some(End::Failed(why)) => why,
                    Some(End::Person(pause)) => pause.why().into(),
                    _ => "the call was dropped".into(),
                };
                let at = filmed
                    .get(done)
                    .map(|a| format!(" at {a}"))
                    .unwrap_or_default();
                return Err(wrong(format!(
                    "The take stopped after {count}{at}: {why}. Its clip is gone, and everything stays as the actions left it. For the next take: {}",
                    self.page.afresh()
                )));
            }
        };

        // It can also end by itself after the last action, in the still moment at the end.
        let part = part || data["stopped"].as_str().is_some_and(|why| why != "agent");
        let media_id = data["mediaId"].as_str().unwrap_or_default().to_string();
        let seconds = data["seconds"].as_f64().unwrap_or_default();
        let clip = find_clip(&mut self.clips, &name);
        let mut text = if part {
            clip.older.push(media_id);
            let why = match end {
                Some(End::Person(pause)) => pause.why().to_string(),
                _ => why_over(&data),
            };
            format!(
                "The take stopped after {count}: {why}. This part was filmed, and wrap deletes it unless a video uses it."
            )
        } else {
            keep(clip, media_id, seconds)
        };
        data["clip"] = json!(name);
        data["complete"] = json!(!part);
        text = format!("{text}\n{told}");
        for note in self.page.notes.drain(..) {
            text.push_str(&format!("\n{note}"));
        }
        let clips = clips_shown(&self.clips);
        svc.show_shoot(|screen| screen.clips = clips);
        let planned = |clip: &&Clip| matches!(clip.state, ClipState::Planned);
        let left: Vec<&str> = (self.clips.iter().filter(planned))
            .map(|clip| clip.name.as_str())
            .collect();
        text.push_str(&match left.is_empty() {
            true => "\nAll clips are filmed: wrap when you have the takes you want.".to_string(),
            false => format!("\nStill to film: {}. Then wrap.", left.join("; ")),
        });
        Ok(ToolResponse::ok(data, text))
    }

    /// Films the actions once. The inner error is what kept the camera off.
    async fn film(
        &mut self,
        call: &Call,
        name: &str,
        before: &[Action],
        filmed: &[Action],
    ) -> Result<Result<Played, End>, AgentError> {
        let ready = tokio::select! {
            ready = prepare(&mut self.page, call, before, filmed) => ready,
            _ = call.dropped.cancelled() => Err(End::Dropped),
        };
        if let Err(end) = ready {
            return Ok(Err(end));
        }
        let (svc, window) = (&call.svc, (self.page.window, self.page.top));
        let film = (svc.recorder())
            .film_window(svc, window, name, &call.project, MOST_SECONDS)
            .await?;
        *svc.shoots().filming.lock().expect("filming") = Some(film.clone());
        svc.show_shoot(|screen| {
            screen.now = ShootNow::Filming;
            screen.clip = Some(name.into());
            screen.done = (0, filmed.len());
            (screen.seconds, screen.held) = (0, false);
            // What it did last was still with the camera off.
            screen.doing.clear();
            screen.aim = None;
        });
        let (done, end) = tokio::select! {
            played = roll(&mut self.page, call, filmed, &film, self.hold) => played,
            _ = call.dropped.cancelled() => (0, Some(End::Dropped)),
        };
        Ok(Ok((film, done, end)))
    }

    /// The camera filmed its last action. True when the person wants the clip filmed again; from
    /// here on it is too late to ask for that.
    fn film_ends(&self, call: &Call, end: Option<&End>) -> bool {
        let mut again = matches!(end, Some(End::Person(Pause::Again)));
        let whole = matches!(end, None | Some(End::FilmOver));
        call.svc.show_shoot(|screen| {
            again |= whole && screen.wish == Some(ShootWish::Again);
            if !again {
                screen.now = ShootNow::GettingReady;
                screen.doing = "Saving the clip".into();
                screen.aim = None;
            }
        });
        again
    }

    fn camera_off(&self, call: &Call) {
        *call.svc.shoots().filming.lock().expect("filming") = None;
        call.svc.show_shoot(|screen| {
            screen.now = ShootNow::GettingReady;
            screen.clip = None;
            screen.aim = None;
            if screen.wish == Some(ShootWish::Again) {
                screen.wish = None;
            }
        });
    }

    async fn drop_film(&self, call: &Call, film: &str) {
        call.svc.recorder().throw_away(&call.svc, film).await;
        self.camera_off(call);
    }
}

/// The recording, how many actions were done and why they ended early.
type Played = (String, usize, Option<End>);

fn again_after_yes(page: &Page) -> String {
    format!(
        " When they allow it, send this take again. {}",
        page.afresh()
    )
}

/// The answer of a take whose camera never started.
fn not_filmed(page: &Page, name: &str, end: End) -> Result<ToolResponse, AgentError> {
    let why = match end {
        End::Asks(mut answer) => {
            if waits(&answer) {
                answer.text.push_str(&again_after_yes(page));
            }
            return Ok(*answer);
        }
        End::Person(pause) => {
            let text = format!("The take did not start: {}.", pause.why());
            let data = json!({ "clip": name, "filmed": false });
            return Ok(ToolResponse::ok(data, text));
        }
        End::Failed(why) => why,
        End::FilmOver | End::Dropped => "the call was dropped".into(),
    };
    Err(wrong(format!("Nothing was filmed: {why}.")))
}

/// Makes this the clip's film. The one before waits for wrap.
fn keep(clip: &mut Clip, media_id: String, seconds: f64) -> String {
    let film = ClipState::Filmed { media_id, seconds };
    match std::mem::replace(&mut clip.state, film) {
        ClipState::Filmed {
            media_id: before, ..
        } => {
            clip.older.push(before);
            format!(
                "\"{}\" is filmed again. Wrap deletes the older take unless a video uses it.",
                clip.name
            )
        }
        ClipState::Planned => format!("\"{}\" is filmed.", clip.name),
    }
}

/// Why a recording ended before its actions, from what it saved.
fn why_over(data: &Value) -> String {
    match data["stopped"].as_str() {
        Some("person") => "the person stopped the recording. Ask them before you film again".into(),
        Some("maxSeconds") => {
            format!("one clip is at most {MOST_SECONDS} seconds. Film less in it")
        }
        Some("windowClosed") => "its window closed".into(),
        Some("locked") => {
            "the Mac was locked, and a locked Mac gives no picture. Ask the person to unlock it, then film again".into()
        }
        _ => "the recording ended".into(),
    }
}

/// With the camera off: goes to the page, checks the first thing is there and brings it in view,
/// and asks about the risky presses kino can tell.
async fn prepare(
    page: &mut Page,
    call: &Call,
    before: &[Action],
    filmed: &[Action],
) -> Result<(), End> {
    // This wait changes nothing. It is the check for the person's words when there is no goto.
    let still = [Action::WaitMs(0.0)];
    let before = if before.is_empty() {
        &still[..]
    } else {
        before
    };
    if let (_, Some(end)) = page.play(call, before, None).await {
        return Err(end);
    }
    if let Action::Click {
        on: Target::Name(name),
        ..
    } = &filmed[0]
    {
        page.find(name).await?;
    }
    page.may_press(call, filmed).await
}

/// Plays the actions with the camera on, with a still moment at both ends.
async fn roll(
    page: &mut Page,
    call: &Call,
    actions: &[Action],
    film: &str,
    hold: std::time::Duration,
) -> (usize, Option<End>) {
    tokio::time::sleep(hold).await;
    if let Err(end) = starts(call, film).await {
        return (0, Some(end));
    }
    let (done, end) = page.play(call, actions, Some(film)).await;
    if end.is_some() {
        return (done, end);
    }
    tokio::time::sleep(hold).await;
    // A button pressed since the last action began.
    let end = match call.svc.shoot_wish() {
        Some(ShootWish::Stop) => Some(End::Person(Pause::Stop)),
        _ => None,
    };
    (done, end)
}

/// Whether the recording rolls and gets pictures.
async fn starts(call: &Call, film: &str) -> Result<(), End> {
    let recorder = call.svc.recorder();
    rolls(recorder.tell_pointer(&call.svc, film, &[]).await?)?;
    match recorder.film_seconds(&call.svc, film).await? {
        Some(0.0) => Err(End::Failed(
            "no picture comes from the window. The Mac may be asleep or locked".into(),
        )),
        Some(_) => Ok(()),
        None => Err(End::FilmOver),
    }
}
