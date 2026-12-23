//! kino films the person's site for an ad: every moment of the filming screen.

use kino_agent::shoot_screen::{ShootClip, ShootEnd, ShootHand, ShootNow, ShootScreen, ShootWish};

use super::*;
use crate::state::{AddressChange, FilmAsk, ShootOver};

/// Where the pointer is on its way from, in points of the page.
pub const POINTER_FROM: (f64, f64) = (958.0, 508.0);

/// The four clips; the first `done` of them are filmed.
fn clips(done: usize) -> Vec<ShootClip> {
    let all = [
        ("Home page", 6.2),
        ("Down to the questions", 5.8),
        ("Open an answer", 8.0),
        ("Download button", 6.0),
    ];
    let clip = |(at, (name, secs)): (usize, (&str, f64))| ShootClip {
        name: name.into(),
        filmed: (at < done).then(|| (format!("clip-{name}"), secs)),
        again: false,
    };
    all.into_iter().enumerate().map(clip).collect()
}

/// The video has a name and no shot yet.
fn ad(person: &str, agent: &str) -> AppState {
    let mut s = godspeed();
    s.project.title = "godspeed ad".into();
    s.layers.clear();
    s.lanes = Default::default();
    say(&mut s, true, person);
    say(&mut s, false, agent);
    s
}

fn shoot(now: ShootNow, done: usize, agent: &str) -> AppState {
    let mut s = ad("make an ad for my study app", agent);
    s.voice.working = true;
    let runs = now == ShootNow::Filming;
    s.filming = Some(ShootScreen {
        project: s.project.id.clone(),
        place: "site:http://localhost:4321".into(),
        url: "http://localhost:4321/".into(),
        app: None,
        size: (1280.0, 800.0),
        top: 0.0,
        now,
        wish: None,
        clip: runs.then(|| "Open an answer".into()),
        done: if runs { (2, 3) } else { (0, 0) },
        seconds: 4,
        held: false,
        nobody_waits: false,
        clips: clips(done),
        doing: if runs {
            "Clicking \u{201c}what can i study with it?\u{201d}".into()
        } else {
            "Opening localhost:4321".into()
        },
        hand: ShootHand {
            to: (720.0, 281.0),
            ms: f64::MAX,
        },
        aim: runs.then_some([592.0, 260.0, 484.0, 46.0]),
        picture: PathBuf::new(),
        looks: 1,
    });
    s
}

fn ends(done: usize, stopped: bool, agent: &str) -> AppState {
    let mut s = shoot(ShootNow::GettingReady, done, agent);
    let screen = s.filming.take().expect("the shoot");
    s.voice.working = !stopped;
    s.shoot_over = Some(ShootOver {
        end: ShootEnd {
            project: screen.project,
            place: "localhost:4321".into(),
            missed: None,
            size: screen.size,
            top: screen.top,
            clips: screen.clips,
            stopped,
        },
        rev: s.project.rev,
        left: false,
    });
    s
}

fn asks(s: &mut AppState, place: &str, instead: Option<&str>) {
    let question = format!("Film {place} for this video?");
    ask(s, DecisionKind::Approval, &question, &[]);
    let names = clips(0).into_iter().map(|clip| clip.name).collect();
    if let Some(ask) = &mut s.decision {
        ask.primary_label = "Allow".into();
        ask.secondary_label = Some("Always allow".into());
        ask.reject_label = Some("Deny".into());
        ask.film = Some(FilmAsk {
            place: place.into(),
            instead: instead.map(Into::into),
            clips: names,
        });
    }
}

/// `name` without its "filming".
pub(super) fn moment(name: &str) -> Option<AppState> {
    let four = "I'm filming four clips of your site.";
    Some(match name {
        "-asks" => {
            let words = "I need four clips of your site.";
            let mut s = ad("make an ad for my study app", words);
            asks(&mut s, "localhost:4321", None);
            s
        }
        "" => shoot(ShootNow::Filming, 2, four),
        "-ready" => shoot(ShootNow::GettingReady, 2, four),
        "-other-site" => {
            let mut s = shoot(ShootNow::Filming, 2, four);
            s.film_desk.change = Some(AddressChange {
                typed: "learnatgodspeed.com".into(),
                paused: true,
            });
            let screen = s.filming.as_mut().expect("the shoot");
            (screen.wish, screen.held) = (Some(ShootWish::Pause), true);
            s
        }
        "-asks-other" => {
            let mut s = shoot(ShootNow::GettingReady, 2, "");
            s.chat_messages.clear();
            say(&mut s, true, "wrong version, use the live site");
            let words = "I'll film all four clips again from the live site.";
            say(&mut s, false, words);
            asks(&mut s, "learnatgodspeed.com", Some("localhost:4321"));
            s
        }
        "-watch" => {
            let mut s = shoot(ShootNow::Filming, 2, four);
            s.film_desk.watched = Some("Down to the questions".into());
            s
        }
        "-sign-in" => {
            let words = "Your site wants a sign-in. A demo account is best.";
            shoot(ShootNow::SigningIn, 0, words)
        }
        "-stopped" => ends(2, true, "I stopped. Two clips are done."),
        "-done" => {
            let words = "I filmed all four clips. Now I'm cutting them together.";
            ends(4, false, words)
        }
        _ => return None,
    })
}
