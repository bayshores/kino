//! take {clip, actions}: one clip of a shoot (shoot.rs), filmed from a finished list of actions.
//! Everything that can go wrong before the first action is checked with the camera off.

use serde_json::{Value, json};

use crate::shoot::{Clip, ClipState, Shoot, find_clip, waits};
use crate::shoot_actions::{Action, Call, End, Page, Target, page_words, read_actions, rolls};
use crate::types::{AgentError, ToolResponse};

/// A clip that runs longer ends by itself.
const MOST_SECONDS: u32 = 180;
const AGAIN: &str = " When they allow it, send this take again. Begin it with goto, so that it starts on a fresh page.";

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
            ready = prepare(&mut self.page, call, before, filmed) => ready,
            _ = call.dropped.cancelled() => Err(End::Dropped),
        };
        if let Err(end) = ready {
            let why = match end {
                End::Asks(mut answer) => {
                    if waits(&answer) {
                        answer.text.push_str(AGAIN);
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
            return Err(wrong(format!("Nothing was filmed: {why}.")));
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
        let part = matches!(end, Some(End::Person(_) | End::FilmOver));
        let saved = match &end {
            None | Some(End::Person(_) | End::FilmOver) => {
                Some(recorder.end_film(svc, &film).await)
            }
            Some(End::Failed(_) | End::Asks(_) | End::Dropped) => None,
        };
        if !matches!(saved, Some(Ok(_))) {
            recorder.throw_away(svc, &film).await;
        }
        *svc.shoots().filming.lock().expect("filming") = None;
        let count = format!("{done} of {} actions", filmed.len());
        let ((mut data, told), end) = match (saved, end) {
            (Some(saved), end) => (saved?, end),
            (None, Some(End::Asks(mut answer))) => {
                answer.text = format!(
                    "The take stopped after {count}, and its clip is gone.\n{}",
                    answer.text
                );
                if waits(&answer) {
                    answer.text.push_str(AGAIN);
                }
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
        Some("windowClosed") => "the page's window closed".into(),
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
    let played = page.play(call, actions, Some(film)).await;
    if played.1.is_none() {
        tokio::time::sleep(hold).await;
    }
    played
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
