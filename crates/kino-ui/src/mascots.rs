//! The agents' mascots taking turns at the front, for Settings. They move like pixel art: a few
//! drawings, snapped in and held, 12 a second, whole cells only. Between two drawings nothing is
//! redrawn, and nothing at all while another app is in front or motion is reduced.
//!
//! `mascot_art` has the drawings. Everything here up to `Clock` is plain time to picture.

use std::f32::consts::TAU;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ElementId, Hsla, IntoElement, Pixels, RenderOnce, Rgba, Role, SharedString,
    Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};
use kino_agent::setup::SingleClient;

use crate::mascot_art::{Bit, Claude, Codex, Melt, Pose, Screen, Shape, Slate, Way, runs};
use crate::motion::{motion_reduced, wake_at};
use crate::reach::Reach;
use crate::theme::KinoTheme;

/// The characters, in the order they come to the front.
pub(crate) const CAST: [SingleClient; 3] =
    [SingleClient::Claude, SingleClient::Codex, SingleClient::Agy];

/// Drawings in a second.
const FPS: u64 = 12;
/// Drawings a character has at the front, and drawings the change of places takes.
const ACT: u64 = 42;
const GO: u64 = 10;

/// One moment of the show.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Moment {
    /// Who is at the front: 1.0 is the second of `CAST`, 1.5 is halfway to the third.
    place: f32,
    /// Which drawing of a change of places this is, from 1; 0 while they stand.
    go: u64,
    /// A change of places goes back through the cast instead of on.
    back: bool,
    /// Drawings since the start: what blinks are timed by.
    beat: u64,
    /// The turn and the drawing in it, when the front one has something to do.
    act: Option<(u64, u64)>,
}

/// How far a change of places is at drawing `go`.
fn along(go: u64) -> f32 {
    let u = go as f32 / (GO + 1) as f32;
    u * u * (3.0 - 2.0 * u)
}

impl Moment {
    /// All standing, `front` first, never blinking.
    fn still(front: usize) -> Self {
        Self {
            place: front as f32,
            go: 0,
            back: false,
            beat: 2,
            act: None,
        }
    }

    /// The tile's show at `beat`: an act, a change of places, the next one's act.
    fn turns(beat: u64) -> Self {
        let (turn, at) = (beat / (ACT + GO), beat % (ACT + GO));
        let go = (at + 1).saturating_sub(ACT);
        Self {
            place: (turn % 3) as f32 + along(go),
            go,
            back: false,
            beat,
            act: Some((turn, at)),
        }
    }
}

/// One character as it stands in one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Actor {
    who: usize,
    /// 0 at the back, 1 at the front.
    near: f32,
    /// -1 at the left, 1 at the right.
    side: f32,
    pose: Pose,
    /// Drawn mirrored.
    flip: bool,
}

/// The characters from the back to the front. A `locked` one stands still.
fn actors(moment: Moment, locked: [bool; 3]) -> [Actor; 3] {
    let mut all = [0, 1, 2].map(|who| {
        let angle = (who as f32 - moment.place) * TAU / 3.0;
        let at_front = angle.cos() > 0.0;
        // At the front they head left, at the back right; going back it is the other way round.
        let left = at_front != moment.back;
        let (pose, flip) = if locked[who] {
            (rest(who, false), false)
        } else if moment.go > 0 {
            walk(who, moment.go - 1, left)
        } else {
            let acting = moment
                .act
                .filter(|(turn, _)| turn % 3 == who as u64)
                .and_then(|(turn, at)| act(who, turn, at));
            let blink = (moment.beat + who as u64 * 19) % 47 < 2;
            (acting.unwrap_or_else(|| rest(who, blink)), false)
        };
        Actor {
            who,
            near: (((1.0 + angle.cos()) / 2.0 - 0.25) / 0.75).clamp(0.0, 1.0),
            side: (angle.sin() / (TAU / 3.0).sin()).clamp(-1.0, 1.0),
            pose,
            flip,
        }
    });
    all.sort_by(|a, b| a.near.total_cmp(&b.near));
    all
}

fn rest(who: usize, blink: bool) -> Pose {
    match (CAST[who], blink) {
        (SingleClient::Claude, false) => Pose::Claude(Claude::Stand, None),
        (SingleClient::Claude, true) => Pose::Claude(Claude::Shut, None),
        (SingleClient::Codex, false) => Pose::Codex(Codex::Stand, PROMPT, Way::Ahead),
        (SingleClient::Codex, true) => Pose::Codex(Codex::Stand, Screen::Shut, Way::Ahead),
        (SingleClient::Agy, false) => own(Melt::None, Bit::None),
        (SingleClient::Agy, true) => own(Melt::None, Bit::Blink),
    }
}

/// Drawing `step` of a walk, and whether it is mirrored.
fn walk(who: usize, step: u64, left: bool) -> (Pose, bool) {
    let foot = (step / 2 % 4) as usize;
    match CAST[who] {
        SingleClient::Claude => {
            let body = [Claude::StepA, Claude::Turn, Claude::StepB, Claude::Turn][foot];
            (Pose::Claude(body, None), left)
        }
        SingleClient::Codex => {
            let body = [Codex::StepA, Codex::Stand, Codex::StepB, Codex::Stand][foot];
            let way = if left { Way::Left } else { Way::Right };
            (Pose::Codex(body, PROMPT, way), false)
        }
        SingleClient::Agy => {
            let melt = if step % 4 < 2 { Melt::Sag } else { Melt::None };
            let lean = if left { Bit::LeanRight } else { Bit::LeanLeft };
            (own(melt, lean), false)
        }
    }
}

const PROMPT: Screen = Screen::Prompt { cursor: true };

const fn own(melt: Melt, bit: Bit) -> Pose {
    Pose::Agy(Shape::Own, melt, bit)
}

/// Claude holds up a film slate and snaps it. Each drawing with how long it is held.
const SLATE_ACT: [(Pose, u64); 11] = [
    (Pose::Claude(Claude::Stand, None), 7),
    (Pose::Claude(Claude::Shut, None), 2),
    (Pose::Claude(Claude::Stand, None), 4),
    (Pose::Claude(Claude::Crouch, None), 2),
    (Pose::Claude(Claude::Turn, Some(Slate::Open)), 7),
    (Pose::Claude(Claude::Duck, Some(Slate::Open)), 2),
    (Pose::Claude(Claude::Raise, Some(Slate::Open)), 5),
    (Pose::Claude(Claude::RaiseLow, Some(Slate::Shut)), 2),
    (Pose::Claude(Claude::Raise, Some(Slate::Shut)), 7),
    (Pose::Claude(Claude::Crouch, None), 2),
    (Pose::Claude(Claude::Stand, None), 2),
];

/// Codex types, waves, and shows a play mark.
const WAVE_ACT: [(Pose, u64); 11] = {
    const fn pose(body: Codex, screen: Screen) -> Pose {
        Pose::Codex(body, screen, Way::Ahead)
    }
    [
        (pose(Codex::Stand, PROMPT), 4),
        (pose(Codex::Stand, Screen::Prompt { cursor: false }), 4),
        (pose(Codex::Stand, PROMPT), 3),
        (pose(Codex::Crouch, Screen::Shut), 2),
        (pose(Codex::WaveIn, Screen::Happy), 4),
        (pose(Codex::WaveOut, Screen::Happy), 4),
        (pose(Codex::WaveIn, Screen::Happy), 4),
        (pose(Codex::WaveOut, Screen::Happy), 4),
        (pose(Codex::Crouch, Screen::Shut), 2),
        (pose(Codex::Stand, Screen::Play), 9),
        (pose(Codex::Stand, PROMPT), 2),
    ]
};

/// The shapeshifter sinks into a puddle, stands up as `friend`, and sinks back.
const fn copy_act(friend: Shape) -> [(Pose, u64); 19] {
    use Bit::{Blink, Low, None as Plain, Tall};
    use Melt::{None as Up, Puddle, Sag, Slump};
    [
        (own(Up, Plain), 7),
        (own(Up, Blink), 2),
        (own(Up, Plain), 3),
        (own(Sag, Plain), 2),
        (own(Slump, Plain), 1),
        (own(Puddle, Plain), 3),
        (Pose::Agy(friend, Slump, Plain), 1),
        (Pose::Agy(friend, Up, Tall), 2),
        (Pose::Agy(friend, Up, Low), 2),
        (Pose::Agy(friend, Up, Plain), 5),
        (Pose::Agy(friend, Up, Blink), 2),
        (Pose::Agy(friend, Up, Plain), 4),
        (Pose::Agy(friend, Sag, Plain), 1),
        (Pose::Agy(friend, Slump, Plain), 1),
        (own(Puddle, Plain), 2),
        (own(Slump, Plain), 1),
        (own(Up, Tall), 1),
        (own(Up, Low), 1),
        (own(Up, Plain), 1),
    ]
}

const AS_CODEX: [(Pose, u64); 19] = copy_act(Shape::Codex);
const AS_CLAUDE: [(Pose, u64); 19] = copy_act(Shape::Claude);

/// What the front one does at drawing `at` of its turn.
fn act(who: usize, turn: u64, at: u64) -> Option<Pose> {
    let held: &[(Pose, u64)] = match CAST[who] {
        SingleClient::Claude => &SLATE_ACT,
        SingleClient::Codex => &WAVE_ACT,
        SingleClient::Agy if (turn / 3).is_multiple_of(2) => &AS_CODEX,
        SingleClient::Agy => &AS_CLAUDE,
    };
    let mut left = at;
    held.iter().find_map(|(pose, long)| {
        let now = left < *long;
        left = left.saturating_sub(*long);
        now.then_some(*pose)
    })
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

/// The colors around the characters.
#[derive(Clone, Copy)]
struct Paint {
    /// What they stand on: the ones at the back fade toward it.
    ground: Rgba,
    /// A character whose agent is not connected.
    locked: Rgba,
}

impl Paint {
    fn on(ground: Hsla, theme: &KinoTheme) -> Self {
        let locked = if theme.mode.is_dark() {
            0x343e4a
        } else {
            0xb0bbc6
        };
        Self {
            ground: Rgba::from(ground),
            locked: rgb(locked),
        }
    }

    fn shade(&self, color: Rgba, light: f32) -> Hsla {
        let part = |on: f32, under: f32| on * light + under * (1.0 - light);
        Hsla::from(Rgba {
            r: part(color.r, self.ground.r),
            g: part(color.g, self.ground.g),
            b: part(color.b, self.ground.b),
            a: 1.0,
        })
    }
}

/// How big a character is against the front one.
fn scale_of(near: f32) -> f32 {
    0.64 + 0.36 * near
}

/// Where a character stands in a `w` by `h` stage: its middle and its ground.
fn stands_at(actor: &Actor, w: f32, h: f32) -> (f32, f32) {
    (
        w / 2.0 + actor.side * (w * 0.285).min(h * 0.80),
        h * (0.84 + 0.12 * actor.near),
    )
}

/// Draws the characters on whole pixels of the display. `lit` is the one under the pointer.
fn paint(
    bounds: Bounds<Pixels>,
    cast: &[Actor; 3],
    locked: [bool; 3],
    lit: Option<usize>,
    colors: Paint,
    window: &mut Window,
) {
    let dots = window.scale_factor();
    let on_dots = |v: Pixels| f32::from(v) * dots;
    let (w, h) = (on_dots(bounds.size.width), on_dots(bounds.size.height));
    for actor in cast {
        let points = match CAST[actor.who] {
            SingleClient::Claude => 5.0,
            SingleClient::Codex | SingleClient::Agy => 3.0,
        };
        let cell = (points * h / 112.0 * scale_of(actor.near)).round().max(1.0);
        let (middle, ground) = stands_at(actor, w, h);
        let middle = (on_dots(bounds.origin.x) + middle).round();
        let ground = (on_dots(bounds.origin.y) + ground).round();
        let off = locked[actor.who];
        let light = match (off, lit == Some(actor.who)) {
            (true, false) => 0.62 + 0.38 * actor.near,
            (false, false) => 0.5 + 0.5 * actor.near,
            (_, true) => 0.85 + 0.15 * actor.near,
        };
        for run in runs(actor.pose).iter() {
            let x = if actor.flip { -(run.x + run.w) } else { run.x };
            let color = if off { colors.locked } else { rgb(run.rgb) };
            let corner = point(
                px((middle + x as f32 * cell) / dots),
                px((ground - (run.up + 1) as f32 * cell) / dots),
            );
            let area = size(px(run.w as f32 * cell / dots), px(cell / dots));
            window.paint_quad(fill(Bounds::new(corner, area), colors.shade(color, light)));
        }
    }
}

// ---------------------------------------------------------------------------
// The clock
// ---------------------------------------------------------------------------

/// Counts drawings, and stands still while nobody can see them.
#[derive(Default)]
struct Clock {
    /// Drawings shown before `since`.
    before: u64,
    since: Option<Instant>,
    /// The one timer that is waiting.
    timer: Option<Instant>,
}

/// Drawings that fit in `time`.
fn beats(time: Duration) -> u64 {
    (time.as_nanos() * u128::from(FPS) / 1_000_000_000) as u64
}

impl Clock {
    fn beat(&mut self, runs: bool, now: Instant) -> u64 {
        let beat = self.before
            + self
                .since
                .map_or(0, |since| beats(now.saturating_duration_since(since)));
        if !runs {
            (self.before, self.since) = (beat, None);
        } else if self.since.is_none() {
            self.since = Some(now);
        }
        beat
    }

    /// The time for a new timer that ends when `beat` begins; `None` when one waits already.
    fn wait_for(&mut self, beat: u64) -> Option<Instant> {
        let ahead = beat.saturating_sub(self.before);
        let due = self.since? + Duration::from_nanos((ahead * 1_000_000_000).div_ceil(FPS));
        (self.timer.replace(due) != Some(due)).then_some(due)
    }
}

/// The next drawing after `beat` that looks different.
fn next_change(beat: u64, look: impl Fn(u64) -> [Actor; 3]) -> u64 {
    let now = look(beat);
    (beat + 1..beat + 48)
        .find(|later| look(*later) != now)
        .unwrap_or(beat + 48)
}

// ---------------------------------------------------------------------------
// The tile
// ---------------------------------------------------------------------------

/// The show on the Agents tile.
#[derive(IntoElement)]
pub(crate) struct Roster {
    /// Whose agent is not connected, in the order of `CAST`.
    pub locked: [bool; 3],
    /// Nothing covers the tile.
    pub in_view: bool,
    pub theme: KinoTheme,
}

impl RenderOnce for Roster {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let clock = window.use_keyed_state("mascots", cx, |_, _| Clock::default());
        let still = motion_reduced(cx);
        let runs = self.in_view && !still && window.is_window_active();
        let now = crate::motion::now();
        let locked = self.locked;
        let look = move |beat| actors(Moment::turns(beat), locked);
        let (beat, due) = clock.update(cx, |clock, _| {
            let beat = clock.beat(runs, now);
            let due = runs.then(|| clock.wait_for(next_change(beat, look)));
            (beat, due.flatten())
        });
        if let Some(due) = due {
            wake_at(due, window, cx);
        }
        let cast = if still {
            actors(Moment::still(0), locked)
        } else {
            look(beat)
        };
        let ground = if self.theme.mode.is_dark() {
            0x0c1117
        } else {
            0xf4f7fa
        };
        let colors = Paint::on(rgb(ground).into(), &self.theme);
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| paint(bounds, &cast, locked, None, colors, window),
        )
        .size_full()
    }
}

// ---------------------------------------------------------------------------
// The panel
// ---------------------------------------------------------------------------

/// Which character stands at the front of the panel, and the change of places on the way to it.
pub(crate) struct Front {
    from: f32,
    to: f32,
    since: Option<Instant>,
    lit: Option<usize>,
    clock: Clock,
}

impl Front {
    pub(crate) fn new(who: usize) -> Self {
        Self {
            from: who as f32,
            to: who as f32,
            since: None,
            lit: None,
            clock: Clock::default(),
        }
    }

    pub(crate) fn who(&self) -> usize {
        self.to.rem_euclid(3.0) as usize
    }

    /// Brings `who` to the front, the short way round.
    fn pick(&mut self, who: usize, now: Instant) {
        let step = match (who + 3 - self.who()) % 3 {
            0 => return,
            1 => 1.0,
            _ => -1.0,
        };
        self.from = self.moment(now, 0).place;
        self.to += step;
        self.since = Some(now);
    }

    fn moment(&self, now: Instant, beat: u64) -> Moment {
        let go = self
            .since
            .map(|since| beats(now.saturating_duration_since(since)) + 1)
            .filter(|go| *go <= GO)
            .unwrap_or(0);
        let place = if go > 0 {
            self.from + (self.to - self.from) * along(go)
        } else {
            self.to
        };
        Moment {
            place,
            go,
            back: self.to < self.from,
            beat,
            act: None,
        }
    }
}

/// The characters of the Agents panel. A click brings one to the front.
#[derive(IntoElement)]
pub(crate) struct Lineup {
    pub front: gpui::Entity<Front>,
    pub locked: [bool; 3],
    /// What a screen reader says for each, such as "Codex, connected".
    pub spoken: [SharedString; 3],
    pub w: f32,
    pub h: f32,
    pub ground: Hsla,
    pub theme: KinoTheme,
}

impl RenderOnce for Lineup {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let still = motion_reduced(cx);
        let now = crate::motion::now();
        let runs = !still && window.is_window_active();
        let locked = self.locked;
        let (cast, lit, due) = self.front.update(cx, |front, _| {
            if still {
                return (actors(Moment::still(front.who()), locked), front.lit, None);
            }
            let beat = front.clock.beat(runs, now);
            let moment = front.moment(now, beat);
            let next = if moment.go > 0 {
                beat + 1
            } else {
                next_change(beat, |beat| actors(Moment { beat, ..moment }, locked))
            };
            let due = runs.then(|| front.clock.wait_for(next)).flatten();
            (actors(moment, locked), front.lit, due)
        });
        if let Some(due) = due {
            wake_at(due, window, cx);
        }
        let (w, h) = (self.w, self.h);
        let theme = self.theme;
        let colors = Paint::on(self.ground, &theme);
        let front = Rc::new(self.front);
        let buttons = cast.map(|actor| {
            let who = actor.who;
            let scale = scale_of(actor.near);
            let (middle, ground) = stands_at(&actor, w, h);
            let (wide, tall) = (h * 0.78 * scale, h * 0.88 * scale);
            let selector = format!("mascot-{}", CAST[who].program());
            let (on_pick, on_point) = (front.clone(), front.clone());
            div()
                .id(ElementId::Name(selector.clone().into()))
                .debug_selector(move || selector)
                .control(Role::Button, self.spoken[who].clone(), &theme)
                .absolute()
                .left(px(middle - wide / 2.0))
                .top(px(ground - tall))
                .w(px(wide))
                .h(px(tall))
                .rounded(px(16.0))
                .cursor_pointer()
                .on_hover(move |over, _, cx| {
                    let over = *over;
                    on_point.update(cx, |front, cx| {
                        if over {
                            front.lit = Some(who);
                        } else if front.lit == Some(who) {
                            front.lit = None;
                        }
                        cx.notify();
                    });
                })
                .on_click(move |_, _, cx| {
                    on_pick.update(cx, |front, cx| {
                        front.pick(who, crate::motion::now());
                        cx.notify();
                    });
                })
        });
        div()
            .relative()
            .w(px(w))
            .h(px(h))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| paint(bounds, &cast, locked, lit, colors, window),
                )
                .size_full(),
            )
            .children(buttons)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_ON: [bool; 3] = [false; 3];

    #[test]
    fn each_mascot_is_at_the_front_once_in_a_round_and_every_act_fills_its_turn() {
        for turn in 0..6 {
            for at in 0..ACT {
                let cast = actors(Moment::turns(turn * (ACT + GO) + at), ALL_ON);
                assert_eq!(cast[2].who as u64, turn % 3);
                assert_eq!(cast[2].near, 1.0);
                assert!(act(cast[2].who, turn, at).is_some());
            }
            assert_eq!(act((turn % 3) as usize, turn, ACT), None);
        }
        // Halfway through a change nobody is all the way at the front.
        let between = actors(Moment::turns(ACT + GO / 2), ALL_ON);
        assert!(between.iter().all(|actor| actor.near < 1.0));
    }

    #[test]
    fn a_locked_mascot_only_stands_and_a_still_one_never_blinks() {
        for beat in 0..3 * (ACT + GO) {
            for actor in actors(Moment::turns(beat), [true; 3]) {
                assert_eq!(actor.pose, rest(actor.who, false));
            }
        }
        for actor in actors(Moment::still(1), ALL_ON) {
            assert_eq!(actor.pose, rest(actor.who, false));
        }
    }

    #[test]
    fn a_pick_walks_the_short_way_and_ends_with_that_mascot_at_the_front() {
        let start = Instant::now();
        let mut front = Front::new(0);
        front.pick(2, start);
        assert!(front.moment(start, 0).back);
        assert_eq!(front.who(), 2);
        // Another pick on the way starts from where they are.
        let midway = start + Duration::from_millis(400);
        let place = front.moment(midway, 0).place;
        assert!(place < 0.0 && place > -1.0);
        front.pick(1, midway);
        let done = front.moment(midway + Duration::from_secs(2), 0);
        assert_eq!((done.go, front.who()), (0, 1));
        assert_eq!(actors(done, ALL_ON)[2].who, 1);
    }

    #[test]
    fn the_clock_wakes_only_for_a_new_drawing_and_stops_when_nobody_looks() {
        let start = Instant::now();
        let mut clock = Clock::default();
        assert_eq!(clock.beat(true, start), 0);
        let due = clock.wait_for(7).expect("a timer");
        assert_eq!(clock.wait_for(7), None);
        assert_eq!(clock.beat(true, due), 7);
        assert_eq!(clock.beat(false, due), 7);
        assert_eq!(clock.beat(true, due + Duration::from_secs(60)), 7);
        // Claude stands for its first seven drawings; only a blink may come between.
        let next = next_change(10, |beat| actors(Moment::turns(beat), ALL_ON));
        assert!(next > 10);
    }
}
