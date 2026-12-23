//! take {clip, actions}: one clip of a shoot (shoot.rs), filmed from a finished list of actions.
//! Everything that can go wrong before the first action is checked with the camera off.

use serde_json::{Value, json};

use crate::shoot::{Clip, ClipState, Shoot, find_clip};
use crate::shoot_actions::{Action, Call, End, Page, Target, page_words, read_actions};
use crate::types::{AgentError, ToolResponse};

/// A clip that runs longer ends by itself.
const MOST_SECONDS: u32 = 180;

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
        if let Some(answer) = self.page.may_press(call, &actions).await? {
            return Ok(answer);
        }
        // The film starts on the page it is about, not on the way there.
        let gotos = actions
            .iter()
            .take_while(|a| matches!(a, Action::Goto { .. }))
            .count();
        let (before, filmed) = actions.split_at(gotos);
        if filmed.is_empty() {
            return Err(wrong("A take needs something to film after goto.".into()));
        }
        let ready = tokio::select! {
            ready = prepare(&mut self.page, call, before, &filmed[0]) => ready,
            _ = call.dropped.cancelled() => Err(End::Dropped),
        };
        if let Err(end) = ready {
            let why = why_not(end)?;
            return match why {
                Early::Person => Ok(ToolResponse::ok(
                    json!({ "clip": name, "filmed": false }),
                    "The person said something, so the take did not start. Read their words first.",
                )),
                Early::Asks(answer) => Ok(answer),
            };
        }

        let recorder = call.svc.recorder();
        let (svc, window) = (&call.svc, self.page.window);
        let film = recorder
            .film_window(svc, window, &name, &call.project, MOST_SECONDS)
            .await?;
        *svc.shoots().filming.lock().expect("filming") = Some(film.clone());
        let (done, end) = tokio::select! {
            played = roll(&mut self.page, call, filmed, &film, self.hold) => played,
            _ = call.dropped.cancelled() => (0, Some(End::Dropped)),
        };
        // The part filmed until the person spoke is kept. Anything else that went wrong is not.
        let part = matches!(end, Some(End::Person | End::FilmOver));
        let saved = match &end {
            None | Some(End::Person | End::FilmOver) => Some(recorder.end_film(svc, &film).await),
            Some(End::Failed(_) | End::Asks(_) | End::Dropped) => None,
        };
        if !matches!(saved, Some(Ok(_))) {
            recorder.throw_away(svc, &film).await;
        }
        *svc.shoots().filming.lock().expect("filming") = None;
        let count = format!("{done} of {} actions", filmed.len());
        let (mut data, told) = match (saved, end) {
            (Some(saved), _) => saved?,
            (None, Some(End::Asks(mut answer))) => {
                answer.text = format!(
                    "The take stopped after {count}, and its clip is gone.\n{}",
                    answer.text
                );
                return Ok(*answer);
            }
            (None, end) => {
                let why = match end {
                    Some(End::Failed(why)) => why,
                    _ => "the call was dropped".into(),
                };
                let at = filmed
                    .get(done)
                    .map(|a| format!(" at {a}"))
                    .unwrap_or_default();
                return Err(wrong(format!(
                    "The take stopped after {count}{at}: {why}. Its clip is gone. The page stays as the actions left it: start the next take with goto for a fresh one."
                )));
            }
        };

        let media_id = data["mediaId"].as_str().unwrap_or_default().to_string();
        let seconds = data["seconds"].as_f64().unwrap_or_default();
        let clip = find_clip(&mut self.clips, &name);
        let mut text = if part {
            clip.older.push(media_id);
            format!(
                "The take stopped after {count}: the person said something or stopped the recording. Read their words first. This part was filmed, and wrap deletes it unless a video uses it."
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
        Ok(ToolResponse::ok(data, text))
    }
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

enum Early {
    Person,
    Asks(ToolResponse),
}

fn why_not(end: End) -> Result<Early, AgentError> {
    match end {
        End::Person | End::FilmOver => Ok(Early::Person),
        End::Asks(answer) => Ok(Early::Asks(*answer)),
        End::Failed(why) => Err(wrong(format!("Nothing was filmed: {why}."))),
        End::Dropped => Err(wrong("Nothing was filmed: the call was dropped.".into())),
    }
}

/// With the camera off: goes to the page, checks the first thing is there and brings it in view.
async fn prepare(
    page: &mut Page,
    call: &Call,
    before: &[Action],
    first: &Action,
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
    } = first
    {
        page.find(name).await?;
    }
    Ok(())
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
    let recorder = call.svc.recorder();
    match recorder.tell_pointer(&call.svc, film, &[]).await {
        Ok(true) => {}
        Ok(false) => return (0, Some(End::FilmOver)),
        Err(error) => return (0, Some(error.into())),
    }
    let status = json!({ "step": "status" });
    match recorder.step(&call.svc, &status, None, false).await {
        Ok((status, _)) if status["seconds"].as_f64() == Some(0.0) => {
            let why = "no picture comes from the window. The Mac may be asleep or locked";
            return (0, Some(End::Failed(why.into())));
        }
        Ok(_) => {}
        Err(error) => return (0, Some(error.into())),
    }
    let played = page.play(call, actions, Some(film)).await;
    if played.1.is_none() {
        tokio::time::sleep(hold).await;
    }
    played
}
