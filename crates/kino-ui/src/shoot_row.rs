//! The row under the filmed page: whether the camera runs, which clip it is, what kino does, and
//! the buttons that steer it.

use gpui::{Div, FontWeight, Role, Stateful, div, prelude::*, px};
use kino_agent::shoot_screen::{ShootNow, ShootWish};

use crate::motion::{MotionSpec, SizeAxis, ease_size, presence_keep, text_swap, tween_on};
use crate::recorder_popover::format_clock;
use crate::shoot_buttons::{Press, Room, buttons};
use crate::stage::StageEventHandler;
use crate::stage_shoot::RECORDING;
use crate::state::{FilmMoment, FilmScene, still_to_film};
use crate::theme::{KinoTheme, hexa};
use crate::ui_rules::{ControlRole, claim_control};

pub const ROW_H: f32 = 38.0;

/// What the camera does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Camera {
    Recording,
    Pausing,
    Paused,
    Off,
}

impl Camera {
    fn words(self) -> &'static str {
        match self {
            Self::Recording => "Recording",
            Self::Pausing => "Pausing",
            Self::Paused => "Paused",
            Self::Off => "Not recording",
        }
    }
}

/// The row of one moment.
#[derive(Debug, PartialEq)]
struct Row {
    camera: Option<Camera>,
    seconds: Option<u64>,
    head: String,
    doing: String,
    /// The buttons that are there, and whether each can be pressed.
    presses: Vec<(Press, bool)>,
}

/// "Clip 3 of 4".
fn clip_words(scene: &FilmScene) -> Option<String> {
    let name = scene.screen.as_ref()?.clip.as_ref()?;
    let at = scene.clips.iter().position(|clip| clip.name == *name)?;
    Some(format!("Clip {} of {}", at + 1, scene.clips.len()))
}

fn clips(count: usize) -> String {
    format!("{count} {}", if count == 1 { "clip" } else { "clips" })
}

/// "all four clips".
fn every_clip(count: usize) -> String {
    const WORDS: [&str; 8] = [
        "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ];
    match count {
        0 | 1 => "the clip".into(),
        2 => "both clips".into(),
        _ => match WORDS.get(count - 3) {
            Some(word) => format!("all {word} clips"),
            None => format!("all {count} clips"),
        },
    }
}

/// What the camera does while a page is open.
pub fn camera(scene: &FilmScene) -> Option<Camera> {
    let screen = scene.screen.as_ref()?;
    if matches!(scene.moment, FilmMoment::AsksOther | FilmMoment::Opening) {
        return None;
    }
    let pauses = screen.wish == Some(ShootWish::Pause) || scene.held;
    Some(match screen.now {
        ShootNow::Filming if !pauses => Camera::Recording,
        ShootNow::Filming if screen.held => Camera::Paused,
        ShootNow::Filming => Camera::Pausing,
        _ => Camera::Off,
    })
}

fn row_of(scene: &FilmScene) -> Row {
    let camera = camera(scene);
    let screen = scene.screen.as_ref();
    let wish = screen.and_then(|screen| screen.wish);
    let stops = wish == Some(ShootWish::Stop);
    let paused = wish == Some(ShootWish::Pause) || scene.held;
    let filming = screen.filter(|screen| screen.now == ShootNow::Filming);
    let clip = clip_words(scene).unwrap_or_else(|| "Getting ready".into());
    let doing = screen.map_or(String::new(), |screen| screen.doing.clone());
    let stop = (Press::Stop, !stops);
    let mut row = Row {
        camera,
        seconds: filming.map(|screen| screen.seconds),
        head: String::new(),
        doing: String::new(),
        presses: Vec::new(),
    };
    let filmed = || {
        let done = scene.clips.iter().filter(|clip| !still_to_film(clip));
        (done.count(), scene.clips.len())
    };
    match scene.moment {
        FilmMoment::Asks => {
            // All of them again, when none is missing.
            let (done, all) = filmed();
            let left = if done < all { all - done } else { all };
            row.head = format!("{} to film", clips(left));
        }
        FilmMoment::AsksOther => row.head = "Waiting for you".into(),
        FilmMoment::Opening => row.head = "Getting ready".into(),
        FilmMoment::SignsIn => {
            row.head = "Waiting for you".into();
            row.presses = vec![stop];
        }
        FilmMoment::Changes => {
            let all = every_clip(scene.clips.len());
            row.doing = if scene.same_site {
                "Another page of this site keeps the filmed clips".into()
            } else {
                format!("A new site means filming {all} again")
            };
            row.presses = vec![stop];
        }
        FilmMoment::Ready | FilmMoment::Films if stops => {
            row.head = "Stopping".into();
            row.presses = vec![stop];
        }
        FilmMoment::Ready | FilmMoment::Films if scene.asks => {
            row.head = "Waiting for you".into();
            row.presses = vec![stop];
        }
        FilmMoment::Ready | FilmMoment::Films => {
            row.head = match (filming, paused) {
                (Some(_), _) => clip,
                (None, true) => "Paused".into(),
                (None, false) => "Getting ready".into(),
            };
            row.doing = doing;
            let pause = if paused { Press::GoOn } else { Press::Pause };
            let over = filming.is_some() && wish != Some(ShootWish::Again);
            row.presses = vec![(pause, true), (Press::Over, over), stop];
        }
        FilmMoment::Watches => {
            let name = scene.watched.as_deref().unwrap_or_default();
            row.doing = format!("{clip}, while you watch \u{201c}{name}\u{201d}");
            let marked = (scene.clips.iter()).any(|clip| clip.name == name && clip.again);
            row.presses = vec![(Press::Again, !marked), (Press::ToFilming, true)];
        }
        FilmMoment::SomeFilmed => {
            let (done, all) = filmed();
            let done = if done < all {
                format!("{done} of {} filmed", clips(all))
            } else {
                format!("{} filmed", clips(all))
            };
            let press = match &scene.missed {
                Some(missed) => {
                    row.head = format!("{missed} did not open");
                    row.doing = done;
                    Press::Retry
                }
                None => {
                    row.head = done;
                    Press::Rest
                }
            };
            row.presses = vec![(press, !scene.sends)];
        }
        FilmMoment::AllFilmed => {
            row.head = format!("{} filmed", clips(filmed().1));
            if scene.works {
                row.doing = "Making the video".into();
            }
        }
    }
    let over = matches!(scene.moment, FilmMoment::SomeFilmed | FilmMoment::AllFilmed);
    if over && scene.has_video {
        row.presses.insert(0, (Press::ToVideo, true));
    }
    row
}

/// The big words. In a small row the running strip tells which clip it is, and the panel what kino
/// waits for.
fn head_in(scene: &FilmScene, row: &Row, room: Room) -> String {
    let steered = matches!(scene.moment, FilmMoment::Ready | FilmMoment::Films);
    if (steered && room <= Room::Little) || (row.camera.is_some() && room == Room::Least) {
        return String::new();
    }
    if scene.missed.is_some() && room < Room::Tight {
        return "Did not open".into();
    }
    row.head.clone()
}

/// What kino does, in the words there is room for. The ring on a strip tells which clip is
/// watched, and the running strip which one is filmed.
fn doing_in(scene: &FilmScene, row: &Row, room: Room) -> String {
    match scene.moment {
        FilmMoment::Watches if room <= Room::Least => String::new(),
        FilmMoment::Watches if room < Room::Full => clip_words(scene).unwrap_or_default(),
        FilmMoment::Ready | FilmMoment::Films if room < Room::Full => String::new(),
        FilmMoment::SomeFilmed if room < Room::Tight => String::new(),
        FilmMoment::Changes if room < Room::Tight && scene.same_site => "Clips stay".into(),
        FilmMoment::Changes if room < Room::Tight => {
            let all = every_clip(scene.clips.len());
            format!("{}{} again", all[..1].to_uppercase(), &all[1..])
        }
        _ => row.doing.clone(),
    }
}

/// What a screen reader says when the filming goes on to something else.
pub fn spoken(scene: &FilmScene) -> String {
    let row = row_of(scene);
    let clip = clip_words(scene).map(|clip| clip.replacen('C', "c", 1));
    match (scene.moment, row.camera, clip) {
        (FilmMoment::SignsIn, ..) => {
            "Sign in in kino's browser window, then press Done. Nothing is filmed.".into()
        }
        (FilmMoment::Watches, Some(camera), _) => format!("{}. {}.", camera.words(), row.doing),
        (FilmMoment::Changes, ..) => format!("Type another address. {}.", row.doing),
        (FilmMoment::SomeFilmed, ..) if !row.doing.is_empty() => {
            format!("{}. {}.", row.head, row.doing)
        }
        (_, Some(camera), Some(clip)) if camera != Camera::Off => {
            format!("{}, {clip}.", camera.words())
        }
        (FilmMoment::Ready | FilmMoment::Opening, ..) => {
            format!("Getting ready to film {}.", scene.place)
        }
        _ => format!("{}.", row.head),
    }
}

pub fn row(scene: &FilmScene, theme: &KinoTheme, w: f32, on_event: &StageEventHandler) -> Div {
    claim_control(ControlRole::SteerFilming, "shoot_row");
    let room = Room::of(w);
    let row = row_of(scene);
    let label = row.camera.map(|camera| (camera, row.seconds));
    let (head, doing) = (head_in(scene, &row, room), doing_in(scene, &row, room));
    let clip = clip_words(scene).filter(|_| row.seconds.is_some());
    let apart = !head.is_empty() && !doing.is_empty();
    let after_label = if room == Room::Least { 6.0 } else { 16.0 };
    let words = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .flex()
        .items_center()
        .child(presence_keep(
            "shoot-label",
            label,
            move |(camera, seconds), t| {
                let seconds = seconds.filter(|_| room > Room::Least);
                let label = camera_label(camera, seconds, clip).opacity(t);
                let label = div().pr(px(after_label)).child(label);
                ease_size("shoot-label-room", SizeAxis::Width, t, label)
            },
        ))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(21.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text_swap("shoot-head", head).spoken()),
        )
        .child(
            // As slow as the words beside it change.
            tween_on("shoot-words-apart", apart, |t| {
                div().flex_shrink_0().w(px(20.0 * t))
            })
            .duration(MotionSpec::TEXT_SWAP),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(15.0))
                .font_weight(FontWeight::MEDIUM)
                .child(text_swap("shoot-doing", doing).spoken()),
        );
    div()
        .debug_selector(|| "shoot-row".into())
        .h(px(ROW_H))
        .flex()
        .items_center()
        .child(words)
        .child(buttons(&row.presses, theme, room, on_event))
}

/// White words on red while the camera runs, else on gray. A screen reader gets one phrase without
/// the seconds, so it is not told every second.
fn camera_label(camera: Camera, seconds: Option<u64>, clip: Option<String>) -> Stateful<Div> {
    let spoken = match clip {
        Some(clip) => format!("{}, {}", camera.words(), clip.replacen('C', "c", 1)),
        None => camera.words().to_string(),
    };
    let red = tween_on("shoot-label-red", camera == Camera::Recording, |t| {
        div()
            .absolute()
            .inset_0()
            .rounded(px(8.0))
            .bg(hexa(RECORDING))
            .opacity(t)
    });
    div()
        .id("shoot-camera")
        .debug_selector(|| "shoot-camera".into())
        .role(Role::Label)
        .aria_label(spoken)
        .relative()
        .h(px(ROW_H))
        .px(px(12.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .rounded(px(8.0))
        .bg(hexa(0x1c2630ff))
        .text_color(gpui::white())
        .text_size(px(20.0))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .child(red)
        .child(text_swap("shoot-camera-words", camera.words()))
        .child(
            // The clock comes and goes with the words beside it.
            presence_keep("shoot-clock", seconds, |secs, t| {
                let clock = div().pl(px(4.0)).opacity(t).child(format_clock(secs));
                ease_size("shoot-clock-room", SizeAxis::Width, t, clock)
            })
            .durations(MotionSpec::TEXT_SWAP, MotionSpec::TEXT_SWAP),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::fixture;
    use crate::state::AppState;

    fn state(name: &str) -> AppState {
        fixture(name).expect(name)
    }

    /// The label, the words and the buttons of the row, on one line.
    fn told(state: &AppState) -> String {
        let row = row_of(&state.film_scene().expect("a moment of filming"));
        let label = row.camera.map(Camera::words).unwrap_or("-");
        let clock = row.seconds.map(format_clock).unwrap_or_default();
        let ready = row.presses.iter().filter(|(_, ready)| *ready);
        let presses: Vec<_> = ready.map(|(press, _)| format!("{press:?}")).collect();
        let presses = presses.join(" ");
        format!("{label} {clock}|{}|{}|{presses}", row.head, row.doing)
    }

    #[test]
    fn every_moment_says_its_own_words_and_has_its_own_buttons() {
        let doing = "Clicking \u{201c}what can i study with it?\u{201d}";
        for (name, words) in [
            ("-asks", "- |4 clips to film||".to_string()),
            (
                "",
                format!("Recording 0:04|Clip 3 of 4|{doing}|Pause Over Stop"),
            ),
            (
                "-ready",
                "Not recording |Getting ready|Opening localhost:4321|Pause Stop".into(),
            ),
            (
                "-other-site",
                "Paused 0:04||A new site means filming all four clips again|Stop".into(),
            ),
            ("-asks-other", "- |Waiting for you||".into()),
            (
                "-watch",
                "Recording 0:04||Clip 3 of 4, while you watch \u{201c}Down to the \
                 questions\u{201d}|Again ToFilming"
                    .into(),
            ),
            ("-sign-in", "Not recording |Waiting for you||Stop".into()),
            ("-stopped", "- |2 of 4 clips filmed||Rest".into()),
            ("-done", "- |4 clips filmed|Making the video|".into()),
        ] {
            assert_eq!(told(&state(&format!("filming{name}"))), words, "{name}");
        }
    }

    #[test]
    fn the_label_never_says_recording_while_the_camera_waits() {
        let mut state = state("filming");
        let screen = state.filming.as_mut().expect("a shoot");
        screen.wish = Some(ShootWish::Pause);
        assert!(told(&state).starts_with("Pausing 0:04"));
        state.filming.as_mut().expect("a shoot").held = true;
        let paused = told(&state);
        assert!(paused.starts_with("Paused 0:04"), "{paused}");
        assert!(paused.ends_with("GoOn Over Stop"), "{paused}");
    }

    #[test]
    fn a_video_can_be_gone_back_to_and_a_marked_clip_is_not_marked_twice() {
        let mut done = state("filming-done");
        done.layers = state("cutting").layers.clone();
        assert!(told(&done).ends_with("ToVideo"));
        let mut watch = state("filming-watch");
        watch.filming.as_mut().expect("a shoot").clips[1].again = true;
        assert!(told(&watch).ends_with("|ToFilming"));
    }

    #[test]
    fn a_screen_reader_gets_one_phrase_without_the_seconds() {
        let says = |name| spoken(&state(name).film_scene().expect("a moment"));
        assert_eq!(says("filming"), "Recording, clip 3 of 4.");
        assert_eq!(
            says("filming-other-site"),
            "Type another address. A new site means filming all four clips again."
        );
        assert_eq!(
            says("filming-ready"),
            "Getting ready to film localhost:4321."
        );
        assert_eq!(says("filming-stopped"), "2 of 4 clips filmed.");
    }

    #[test]
    fn another_page_of_the_site_and_a_place_that_did_not_open_say_so() {
        let mut scene = state("filming-other-site").film_scene().expect("a moment");
        scene.same_site = true;
        let words = "Another page of this site keeps the filmed clips";
        assert_eq!(row_of(&scene).doing, words);
        let mut scene = state("filming-stopped").film_scene().expect("a moment");
        scene.missed = Some("staging.example.com".into());
        let row = row_of(&scene);
        assert_eq!(row.head, "staging.example.com did not open");
        assert_eq!(row.doing, "2 of 4 clips filmed");
        assert_eq!(row.presses, [(Press::Retry, true)]);
        assert_eq!(
            spoken(&scene),
            "staging.example.com did not open. 2 of 4 clips filmed."
        );
    }

    #[test]
    fn few_clips_and_many_are_counted_in_plain_words() {
        assert_eq!(every_clip(1), "the clip");
        assert_eq!(every_clip(2), "both clips");
        assert_eq!(every_clip(10), "all ten clips");
        assert_eq!(every_clip(11), "all 11 clips");
    }
}
