//! The skeleton of `pose`: where every pin is at a second, and the short list of keys the program
//! plays. Places are in heights of the layer's box, angles in radians, clockwise on the screen.

use std::f64::consts::{PI, TAU};

use kino_anim::easing_at;
use kino_schema::EasingSpec;

pub type P = [f64; 2];

fn add(a: P, b: P) -> P {
    [a[0] + b[0], a[1] + b[1]]
}
pub fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}
fn times(a: P, k: f64) -> P {
    [a[0] * k, a[1] * k]
}
pub fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}
pub fn length(a: P) -> f64 {
    a[0].hypot(a[1])
}
fn turned(v: P, angle: f64) -> P {
    let (s, c) = angle.sin_cos();
    [c * v[0] - s * v[1], s * v[0] + c * v[1]]
}
fn angle_of(v: P) -> f64 {
    v[1].atan2(v[0])
}
/// `angle` with whole turns taken off or added until it is nearest to `near`.
fn close_to(angle: f64, near: f64) -> f64 {
    angle - ((angle - near) / TAU).round() * TAU
}
fn smooth(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Where a pin is told to be.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Spot {
    /// Wherever its bone takes it; a pin without a bone stays.
    Rest,
    At(P),
}

/// A pin's own turn: `share` of the turn of its bone, plus `by`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Turn {
    pub share: f64,
    pub by: f64,
}

const NO_TURN: Turn = Turn {
    share: 1.0,
    by: 0.0,
};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Goal {
    pub spot: Option<Spot>,
    pub turn: Option<Turn>,
}

/// One pose the figure goes to, or a ring of poses it goes round.
#[derive(Debug, Clone)]
pub struct Step {
    pub start: f64,
    /// Seconds to the pose, or once round.
    pub duration: f64,
    pub easing: EasingSpec,
    pub round: bool,
    /// When a ring stops; it holds the pose it has there.
    pub until: Option<f64>,
    /// One goal a pin for each pose.
    pub poses: Vec<Vec<Goal>>,
}

/// How much of its first round a ring takes to come in.
const COMES_IN: f64 = 0.25;

impl Step {
    fn moves(&self, pin: usize, turn: bool) -> bool {
        self.poses
            .iter()
            .any(|p| p[pin].turn.is_some() && turn || p[pin].spot.is_some() && !turn)
    }

    /// How far in it is at `t`: 0 before it, 1 once it is all there.
    fn share(&self, t: f64) -> f64 {
        if self.round {
            return smooth((t - self.start) / (self.duration * COMES_IN));
        }
        if self.duration <= 0.0 || t >= self.start + self.duration {
            return 1.0;
        }
        easing_at(&self.easing, (t - self.start) / self.duration, 50).unwrap_or(1.0)
    }

    /// What a ring says at `t`: a closed smooth curve through the poses that say something.
    fn ring<const N: usize>(
        &self,
        t: f64,
        value: impl Fn(&[Goal]) -> Option<[f64; N]>,
    ) -> [f64; N] {
        let said: Vec<(f64, [f64; N])> = self
            .poses
            .iter()
            .enumerate()
            .filter_map(|(i, pose)| Some((i as f64 / self.poses.len() as f64, value(pose)?)))
            .collect();
        let many = said.len() as isize;
        let t = t.min(self.until.unwrap_or(f64::INFINITY));
        let at = ((t - self.start) / self.duration).rem_euclid(1.0);
        let key = |i: isize| {
            let (time, value) = said[i.rem_euclid(many) as usize];
            (time + i.div_euclid(many) as f64, value)
        };
        let next = said.iter().position(|(time, _)| *time > at);
        let next = next.map_or(many, |i| i as isize);
        let [a, b, c, d] = [next - 2, next - 1, next, next + 1].map(key);
        let long = c.0 - b.0;
        let u = (at - b.0) / long;
        std::array::from_fn(|n| {
            let before = (c.1[n] - a.1[n]) / (c.0 - a.0) * long;
            let after = (d.1[n] - b.1[n]) / (d.0 - b.0) * long;
            let go = c.1[n] - b.1[n];
            b.1[n]
                + u * (before
                    + u * ((3.0 * go - 2.0 * before - after) + u * (before + after - 2.0 * go)))
        })
    }
}

/// A part of the sheet that moves as one piece.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Handle {
    /// The bone that ends in this pin.
    Bone(usize),
    /// A pin alone; `turns` when it has a turn of its own to pass on.
    Pin { pin: usize, turns: bool },
}

#[derive(Debug, Clone)]
pub struct Rig {
    pub names: Vec<String>,
    pub rest: Vec<P>,
    pub parent: Vec<Option<usize>>,
    /// The bones as they were given: a later one lies in front.
    pub bones: Vec<(usize, usize)>,
    /// Pins so that a bone's start comes before its end.
    order: Vec<usize>,
    /// Which way the bone before each pin's own bends to reach it: 1 or -1, and how far (radians)
    /// it was drawn bent the other way.
    side: Vec<(f64, f64)>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone)]
pub struct Stance {
    pub at: Vec<P>,
    /// The turn of the bone that ends in each pin, and the turn a pin hands on.
    bone: Vec<f64>,
    turn: Vec<f64>,
}

impl Rig {
    pub fn new(
        names: Vec<String>,
        rest: Vec<P>,
        bones: Vec<(usize, usize)>,
        leans: &[(usize, P)],
    ) -> Result<Self, String> {
        let many = names.len();
        let mut parent = vec![None; many];
        for &(a, b) in &bones {
            if length(sub(rest[a], rest[b])) < 1e-4 {
                return Err(format!(
                    "The bone from {} to {} has no length.",
                    names[a], names[b]
                ));
            }
            if let Some(had) = parent[b].replace(a) {
                return Err(format!(
                    "Two bones end in {}: from {} and from {}. A bone goes from the pin nearer the body to the one farther out, and each pin has one such bone.",
                    names[b], names[had], names[a]
                ));
            }
        }
        let mut order: Vec<usize> = (0..many).filter(|i| parent[*i].is_none()).collect();
        let mut next = 0;
        while next < order.len() {
            let from = order[next];
            order.extend(bones.iter().filter(|b| b.0 == from).map(|b| b.1));
            next += 1;
        }
        if order.len() < many {
            let lost = (0..many).find(|i| !order.contains(i)).unwrap_or(0);
            return Err(format!(
                "The bones go round in a circle at {}. Start them at one pin of the body.",
                names[lost]
            ));
        }
        let mut side = vec![(1.0, 0.0); many];
        for &(middle, end) in &bones {
            if let Some(top) = parent[middle] {
                let along = sub(rest[end], rest[top]);
                let out = sub(rest[middle], rest[top]);
                let lean = leans.iter().find(|(pin, _)| *pin == middle);
                let way = lean.map_or(out, |(_, way)| *way);
                let to = |out: P| {
                    let cross = along[0] * out[1] - along[1] * out[0];
                    if cross < 0.0 { -1.0 } else { 1.0 }
                };
                let drawn = close_to(angle_of(out) - angle_of(along), 0.0).abs();
                let other = if to(way) == to(out) { 0.0 } else { drawn };
                side[end] = (to(way), other);
            }
        }
        Ok(Self {
            names,
            rest,
            parent,
            bones,
            order,
            side,
            steps: Vec::new(),
        })
    }

    /// Which pins have to bend for a move, though their two bones are nearly in line: which way is
    /// a guess.
    pub fn straight(&self) -> Vec<usize> {
        let mut out: Vec<usize> = Vec::new();
        for &(middle, end) in &self.bones {
            let Some(top) = self.parent[middle] else {
                continue;
            };
            let [a, b] = [
                sub(self.rest[middle], self.rest[top]),
                sub(self.rest[end], self.rest[middle]),
            ];
            let placed = |s: &Step| {
                s.poses
                    .iter()
                    .any(|p| matches!(p[end].spot, Some(Spot::At(_))))
            };
            if !self.steps.iter().any(placed) {
                continue;
            }
            let off = (a[0] * b[1] - a[1] * b[0]).abs() / (length(a) * length(b));
            if off < 0.1 && !out.contains(&middle) {
                out.push(middle);
            }
        }
        out
    }

    /// The steps that say something about a pin, first to last, and when the next one takes over.
    fn told(&self, pin: usize, turn: bool, t: f64) -> impl Iterator<Item = (&Step, f64)> {
        let steps: Vec<&Step> = (self.steps.iter())
            .filter(|s| s.moves(pin, turn) && s.start <= t)
            .collect();
        let ends: Vec<f64> = (steps.iter().skip(1)).map(|s| s.start).chain([t]).collect();
        steps.into_iter().zip(ends)
    }

    /// Where a pin is told to be at `t`. `own` is where its bone takes it, `about` the pin that
    /// a far move swings around.
    fn spot(&self, pin: usize, t: f64, own: P, about: Option<P>) -> Spot {
        let real = |spot: Spot| match spot {
            Spot::Rest => own,
            Spot::At(p) => p,
        };
        let mut now = Spot::Rest;
        for (step, t) in self.told(pin, false, t) {
            let goal = if step.round {
                let told = |pose: &[Goal]| pose[pin].spot.map(real);
                Spot::At(step.ring(t, told))
            } else {
                step.poses[0][pin].spot.unwrap_or(Spot::Rest)
            };
            let share = step.share(t);
            now = if share == 1.0 || goal == now {
                goal
            } else {
                Spot::At(between(real(now), real(goal), share, about))
            };
        }
        now
    }

    fn own_turn(&self, pin: usize, t: f64) -> Turn {
        let mut now = NO_TURN;
        for (step, t) in self.told(pin, true, t) {
            let goal = if step.round {
                let told = |pose: &[Goal]| pose[pin].turn.map(|t| [t.share, t.by]);
                let [share, by] = step.ring(t, told);
                Turn { share, by }
            } else {
                step.poses[0][pin].turn.unwrap_or(NO_TURN)
            };
            let share = step.share(t);
            now = Turn {
                share: now.share + (goal.share - now.share) * share,
                by: now.by + (goal.by - now.by) * share,
            };
        }
        now
    }

    /// The figure at `t`. `before` is how it stood a moment ago, so turns go on past half a circle.
    pub fn stance(&self, t: f64, before: Option<&Stance>) -> Stance {
        let many = self.rest.len();
        let mut now = Stance {
            at: self.rest.clone(),
            bone: vec![0.0; many],
            turn: vec![0.0; many],
        };
        for &pin in &self.order {
            let Some(top) = self.parent[pin] else {
                if let Spot::At(p) = self.spot(pin, t, self.rest[pin], None) {
                    now.at[pin] = p;
                }
                let own = self.own_turn(pin, t);
                now.turn[pin] = own.by;
                continue;
            };
            let bone = sub(self.rest[pin], self.rest[top]);
            let own = add(now.at[top], turned(bone, now.turn[top]));
            let about = self.parent[top].map(|p| now.at[p]);
            let long = length(bone);
            let mut place = own;
            if let Spot::At(p) = self.spot(pin, t, own, about) {
                let way = sub(p, now.at[top]);
                if length(way) > 1e-6 {
                    place = add(now.at[top], times(way, long / length(way)));
                }
            } else if let Some(to) = self.reach(pin, t, own, now.at[top], now.turn[top]) {
                place = to;
            }
            now.at[pin] = place;
            let angle = angle_of(sub(place, now.at[top])) - angle_of(bone);
            let near = before.map_or(now.turn[top], |b| b.bone[pin]);
            now.bone[pin] = close_to(angle, near);
            let own = self.own_turn(pin, t);
            now.turn[pin] = own.share * now.bone[pin] + own.by;
        }
        now
    }

    /// Where the middle of two bones goes when the far end is told where to be.
    fn reach(&self, middle: usize, t: f64, own: P, top: P, turn: f64) -> Option<P> {
        let ends = self.bones.iter().filter(|b| b.0 == middle).map(|b| b.1);
        let first = length(sub(self.rest[middle], self.rest[self.parent[middle]?]));
        for end in ends {
            let bone = sub(self.rest[end], self.rest[middle]);
            let there = add(own, turned(bone, turn + self.own_turn(middle, t).by));
            let Spot::At(to) = self.spot(end, t, there, Some(top)) else {
                continue;
            };
            let second = length(bone);
            let way = sub(to, top);
            let most = first + second;
            // Straight legs come in softly: a knee that locks from one frame to the next pops.
            let at_rest = length(sub(self.rest[end], self.rest[self.parent[middle]?]));
            let give = (most - at_rest).min(0.04 * most).max(1e-5);
            let mut far = length(way).max((first - second).abs() + 1e-5).max(1e-6);
            if far > most - give {
                far = most - give * (-(far - (most - give)) / give).exp();
            }
            let cos = ((first * first + far * far - second * second) / (2.0 * first * far))
                .clamp(-1.0, 1.0);
            let (side, other) = self.side[end];
            let mut open = cos.acos();
            if other > 0.0 {
                // It was drawn bent a little the other way: it goes over as the leg shortens.
                open -= 2.0 * other * (1.0 - (open - other) / (3.0 * other)).clamp(0.0, 1.0);
            }
            let angle = angle_of(way) + side * open;
            return Some(add(top, turned([first, 0.0], angle)));
        }
        None
    }

    /// The pieces of the sheet, the ones that lie in front last.
    pub fn handles(&self) -> Vec<Handle> {
        let named = |pin: usize, turn: bool| self.steps.iter().any(|s| s.moves(pin, turn));
        let begins = |pin: usize| self.bones.iter().any(|b| b.0 == pin);
        let mut out: Vec<Handle> = (0..self.rest.len())
            .filter(|pin| self.parent[*pin].is_none() && !begins(*pin))
            .map(|pin| Handle::Pin {
                pin,
                // A pin no move names holds its place and its turn.
                turns: named(pin, true) || !named(pin, false),
            })
            .collect();
        for &(_, end) in &self.bones {
            out.push(Handle::Bone(end));
            if !begins(end) && named(end, true) {
                out.push(Handle::Pin {
                    pin: end,
                    turns: true,
                });
            }
        }
        out
    }

    /// The line a handle takes on the figure at rest.
    pub fn line(&self, handle: Handle) -> [P; 2] {
        match handle {
            Handle::Bone(end) => [self.rest[self.parent[end].unwrap_or(end)], self.rest[end]],
            Handle::Pin { pin, .. } => [self.rest[pin]; 2],
        }
    }

    fn of(&self, handle: Handle, now: &Stance) -> [f64; 3] {
        let (angle, at) = match handle {
            Handle::Bone(end) => (now.bone[end], now.at[self.parent[end].unwrap_or(end)]),
            Handle::Pin { pin, .. } => (now.turn[pin], now.at[pin]),
        };
        [angle, at[0], at[1]]
    }

    /// When the figure starts to repeat, and how long one round is: from there one ring is all
    /// that goes on. `None`: it stands still from its last step, or rings of two lengths run on.
    fn repeats(&self) -> Result<Option<(f64, f64)>, ()> {
        let mut going: Vec<&Step> = Vec::new();
        for pin in 0..self.rest.len() {
            for turn in [false, true] {
                let last = self.steps.iter().rfind(|s| s.moves(pin, turn));
                going.extend(last.filter(|s| s.round && s.until.is_none()));
            }
        }
        let Some(first) = going.first() else {
            return Ok(None);
        };
        if going
            .iter()
            .any(|s| (s.duration - first.duration).abs() > 1e-9)
        {
            return Err(());
        }
        Ok(Some((self.settled(), first.duration)))
    }

    /// The last second at which a step begins, ends or is all in.
    fn settled(&self) -> f64 {
        self.breaks().into_iter().fold(0.0, f64::max)
    }

    fn breaks(&self) -> Vec<f64> {
        let mut out = vec![0.0];
        for step in &self.steps {
            let long = if step.round { COMES_IN } else { 1.0 };
            out.extend([step.start, step.start + step.duration * long]);
            out.extend(step.until);
        }
        out.retain(|t| *t >= 0.0);
        out.sort_by(f64::total_cmp);
        out.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        out
    }

    /// Every handle's keys over the figure's time, at most about `rows` rows, two a key.
    pub fn bake(&self, end: f64, rows: usize) -> Baked {
        let repeats = self.repeats();
        let end = match repeats {
            Ok(None) => self.settled(),
            Ok(Some((from, long))) => (from + long).max(0.01),
            Err(()) => end.max(self.settled()),
        };
        let handles = self.handles();
        let mut breaks: Vec<f64> = self.breaks();
        breaks.retain(|t| *t < end - 1e-6);
        breaks.push(end);
        // Every part between two breaks is one smooth stretch, looked at 120 times a second.
        let mut parts = Vec::new();
        let mut before: Option<Stance> = None;
        for pair in breaks.windows(2) {
            let steps = ((pair[1] - pair[0]) * 120.0).ceil().clamp(4.0, 20_000.0) as usize;
            let mut seen = vec![Vec::with_capacity(steps + 1); handles.len()];
            let mut times = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let t = pair[0] + (pair[1] - pair[0]) * i as f64 / steps as f64;
                // Just inside, so the step that begins or ends here counts on its own side only.
                let inside = t.clamp(pair[0] + 1e-7, pair[1] - 1e-7);
                let now = self.stance(inside, before.as_ref());
                for (list, handle) in seen.iter_mut().zip(&handles) {
                    list.push(self.of(*handle, &now));
                }
                before = Some(now);
                times.push(t);
            }
            parts.push((times, seen));
        }
        let mut slack = 1.0;
        let keys = loop {
            let keys: Vec<Vec<Key>> = (0..handles.len())
                .map(|h| {
                    let mut keys = Vec::new();
                    for (times, seen) in &parts {
                        fit(times, &seen[h], slack, &mut keys);
                    }
                    if parts.is_empty() {
                        let now = self.stance(0.0, None);
                        keys.push((0.0, self.of(handles[h], &now), [0.0; 3]));
                    }
                    tidy(keys, slack)
                })
                .collect();
            if keys.iter().map(Vec::len).sum::<usize>() * 2 <= rows || slack > 1e4 {
                break keys;
            }
            slack *= 1.6;
        };
        Baked {
            keys,
            repeats: repeats.unwrap_or(None),
            slack,
        }
    }
}

/// A time, the turn and the place then, and how fast they change.
pub type Key = (f64, [f64; 3], [f64; 3]);

pub struct Baked {
    pub keys: Vec<Vec<Key>>,
    pub repeats: Option<(f64, f64)>,
    /// How much looser than wanted the keys had to be to fit.
    pub slack: f64,
}

/// A place between two; one that swings far around `about` goes in an arc, as limbs do.
fn between(a: P, b: P, share: f64, about: Option<P>) -> P {
    let line = add(a, times(sub(b, a), share));
    let Some(about) = about else {
        return line;
    };
    let (from, to) = (sub(a, about), sub(b, about));
    let (near, far) = (length(from), length(to));
    if near < 1e-6 || far < 1e-6 {
        return line;
    }
    let swing = close_to(angle_of(to) - angle_of(from), 0.0);
    let arc = smooth((swing.abs() - PI / 7.0) / (PI / 6.0));
    let angle = angle_of(from) + swing * share;
    let curved = add(about, turned([near + (far - near) * share, 0.0], angle));
    add(times(line, 1.0 - arc), times(curved, arc))
}

fn curve(a: &Key, b: &Key, t: f64) -> [f64; 3] {
    let long = b.0 - a.0;
    let u = (t - a.0) / long;
    std::array::from_fn(|n| {
        let (va, vb, go) = (a.2[n] * long, b.2[n] * long, b.1[n] - a.1[n]);
        a.1[n] + u * (va + u * ((3.0 * go - 2.0 * va - vb) + u * (va + vb - 2.0 * go)))
    })
}

/// The fewest keys whose smooth curve stays on what was seen: a fifth of a pixel on a figure 700
/// tall, times `slack`.
fn fit(times: &[f64], seen: &[[f64; 3]], slack: f64, out: &mut Vec<Key>) {
    let last = times.len() - 1;
    let speed = |i: usize| -> [f64; 3] {
        let step = times[1] - times[0];
        std::array::from_fn(|n| {
            let s = |i: usize| seen[i][n];
            if i == 0 {
                (4.0 * s(1) - s(2) - 3.0 * s(0)) / (2.0 * step)
            } else if i == last {
                (3.0 * s(last) - 4.0 * s(last - 1) + s(last - 2)) / (2.0 * step)
            } else {
                (s(i + 1) - s(i - 1)) / (2.0 * step)
            }
        })
    };
    let key = |i: usize| (times[i], seen[i], speed(i));
    out.push(key(0));
    let mut open = vec![(0, last)];
    while let Some((a, b)) = open.pop() {
        let (from, to) = (key(a), key(b));
        let fits = (a + 1..b).all(|i| {
            let at = curve(&from, &to, times[i]);
            let off = |n: usize| (at[n] - seen[i][n]).abs();
            off(0) <= 6e-4 * slack && off(1).max(off(2)) <= 3e-4 * slack
        });
        if fits {
            out.push(to);
        } else {
            let middle = (a + b) / 2;
            open.push((middle, b));
            open.push((a, middle));
        }
    }
}

/// Without the keys in the middle of a rest, and with one key where two parts meet at one speed.
fn tidy(keys: Vec<Key>, slack: f64) -> Vec<Key> {
    let runs_on = |a: &Key, b: &Key| {
        let off = |n: usize| (a.2[n] - b.2[n]).abs();
        (a.0 - b.0).abs() < 1e-9
            && (0..3).all(|n| (a.1[n] - b.1[n]).abs() < 1e-5)
            && off(0) < 0.02 * slack
            && off(1).max(off(2)) < 0.01 * slack
    };
    let same = |a: &Key, b: &Key| {
        let near = |x: &[f64; 3], y: &[f64; 3]| x.iter().zip(y).all(|(x, y)| (x - y).abs() < 1e-6);
        near(&a.1, &b.1) && near(&a.2, &[0.0; 3]) && near(&b.2, &[0.0; 3])
    };
    let mut out: Vec<Key> = Vec::new();
    for key in keys {
        if out.last().is_some_and(|b| runs_on(b, &key)) {
            continue;
        }
        if let [.., a, b] = &out[..]
            && same(a, b)
            && same(b, &key)
        {
            out.pop();
        }
        out.push(key);
    }
    if out.len() == 2 && same(&out[0], &out[1]) {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leg() -> Rig {
        let names = ["hip", "knee", "foot"].map(String::from).to_vec();
        let rest = vec![[0.5, 0.4], [0.52, 0.6], [0.5, 0.8]];
        Rig::new(names, rest, vec![(0, 1), (1, 2)], &[]).expect("a leg")
    }

    fn to(start: f64, duration: f64, goals: Vec<Goal>) -> Step {
        Step {
            start,
            duration,
            easing: EasingSpec::Named("ease-in-out".into()),
            round: false,
            until: None,
            poses: vec![goals],
        }
    }

    fn at(p: P) -> Goal {
        Goal {
            spot: Some(Spot::At(p)),
            turn: None,
        }
    }

    #[test]
    fn a_foot_that_moves_bends_the_knee_and_the_bones_keep_their_length() {
        let mut rig = leg();
        let none = Goal::default();
        rig.steps = vec![to(1.0, 1.0, vec![none, none, at([0.55, 0.7])])];
        let before = rig.stance(1.0, None);
        for (now, rest) in before.at.iter().zip(&rig.rest) {
            assert!(length(sub(*now, *rest)) < 1e-6, "{before:?}");
        }
        let after = rig.stance(3.0, None);
        assert!(length(sub(after.at[2], [0.55, 0.7])) < 1e-6, "{after:?}");
        assert!(after.at[1][0] > 0.56, "the knee goes to its own side");
        for (a, b) in [(0, 1), (1, 2)] {
            let long = |at: &[P]| length(sub(at[a], at[b]));
            assert!((long(&after.at) - long(&rig.rest)).abs() < 1e-6);
        }
        // Too far away: the leg goes straight at it and no farther.
        rig.steps = vec![to(0.0, 1.0, vec![none, none, at([0.5, 1.4])])];
        let far = rig.stance(2.0, None).at[2];
        assert!((far[0] - 0.5).abs() < 1e-6 && far[1] < 0.803, "{far:?}");
    }

    #[test]
    fn a_ring_repeats_and_its_keys_say_where_every_piece_is() {
        let mut rig = leg();
        let none = Goal::default();
        let foot = |x: f64, y: f64| vec![none, none, at([x, y])];
        rig.steps = vec![Step {
            round: true,
            poses: vec![
                foot(0.56, 0.78),
                foot(0.5, 0.79),
                foot(0.44, 0.78),
                foot(0.5, 0.7),
            ],
            ..to(0.5, 0.8, Vec::new())
        }];
        let [one, two] = [2.0, 2.8].map(|t| rig.stance(t, None).at[2]);
        assert!(length(sub(one, two)) < 1e-9);
        let baked = rig.bake(60.0, 1_000);
        let (from, long) = baked.repeats.expect("it repeats");
        assert!((from - 0.7).abs() < 1e-9 && long == 0.8, "{from} {long}");
        // A minute of walking is one round of keys, and poses it runs through take one key each.
        let count = baked.keys.iter().map(Vec::len).sum::<usize>();
        assert!(count < 48, "{count}");
        for i in 0..150 {
            let t = f64::from(i) * 0.01;
            let now = rig.stance(t, None);
            for (keys, handle) in baked.keys.iter().zip(rig.handles()) {
                let next = keys.iter().position(|k| k.0 > t).unwrap_or(keys.len() - 1);
                let got = curve(&keys[next - 1], &keys[next], t);
                let want = rig.of(handle, &now);
                assert!(
                    (0..3).all(|n| (got[n] - want[n]).abs() < 2e-3),
                    "{t}: {got:?} {want:?}"
                );
            }
        }
    }

    #[test]
    fn a_turned_joint_takes_what_hangs_on_it_along_and_past_half_a_circle() {
        let mut rig = leg();
        let none = Goal::default();
        let turn = Goal {
            spot: None,
            turn: Some(Turn {
                share: 1.0,
                by: 200f64.to_radians(),
            }),
        };
        rig.steps = vec![to(0.0, 1.0, vec![turn, none, none])];
        let baked = rig.bake(2.0, 1_000);
        let last = baked.keys[1].last().expect("keys");
        assert!((last.1[0] - 200f64.to_radians()).abs() < 1e-6, "{last:?}");
        // A pin that goes back to rest hangs on its bone again.
        rig.steps = vec![
            to(0.0, 0.5, vec![none, none, at([0.6, 0.6])]),
            to(
                1.0,
                0.5,
                vec![
                    none,
                    none,
                    Goal {
                        spot: Some(Spot::Rest),
                        turn: None,
                    },
                ],
            ),
        ];
        assert!(length(sub(rig.stance(2.0, None).at[2], rig.rest[2])) < 1e-9);
    }
}
