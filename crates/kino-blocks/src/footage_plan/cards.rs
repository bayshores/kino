//! The deck's cards that compose {footage} builds as made graphics (`engine/footage/cards.js`):
//! where each one may go (the drop, a section cut, a face, the strongest shots), at most one per
//! `gap` seconds, and the ready ops for the ones left to build by hand.

use super::json::J;
use super::plan::Shot;
use super::{jmin, js_num, round, whole};

pub const CARD_GAP: f64 = 5.0;
/// `CARD_NAMES`: the made graphics compose {footage} takes in `cards`.
pub const CARD_NAMES: [&str; 16] = [
    "punch-in",
    "speed-lines",
    "impact-lines",
    "edge-lines",
    "overexpose",
    "smear",
    "shatter",
    "split-fields",
    "finish",
    "grain",
    "vignette",
    "backdrop-flash",
    "rim-light",
    "outline",
    "type-swap",
    "build-in",
];
const MOVING: [&str; 4] = ["zoom-through", "whip-pan", "mask-wipe", "push-transition"];
const CUT_OUT: &str = "a cut-out takes up to a minute to make, so compose leaves it to one call";

/// One place a card may go: a shot (by index), a time, and the shot before when it is the cut.
#[derive(Debug, Clone, Copy)]
struct Slot {
    shot: usize,
    at: f64,
    prev: Option<usize>,
}

enum Build {
    PunchIn,
    Overlay(&'static str, f64),
    Transition(&'static str),
    SplitFields,
    Scene,
    Subject(&'static str),
    TypeSwap,
    PieceIn,
}

struct Card {
    wants: &'static [&'static str],
    hand: Option<&'static str>,
    build: Build,
}

fn card(name: &str) -> Option<Card> {
    let make = |wants, hand, build| Some(Card { wants, hand, build });
    match name {
        "punch-in" => make(&["drop", "face", "strongest"], None, Build::PunchIn),
        "speed-lines" => make(
            &["drop", "section", "strongest"],
            None,
            Build::Overlay("speed-lines", 1.0),
        ),
        "impact-lines" => make(
            &["drop", "section", "strongest"],
            None,
            Build::Overlay("impact-lines", 1.0),
        ),
        "edge-lines" => make(
            &["drop", "section", "strongest"],
            None,
            Build::Overlay("edge-lines", 2.0),
        ),
        "overexpose" => make(&["drop", "section"], None, Build::Transition("overexpose")),
        "smear" => make(&["drop", "section"], None, Build::Transition("smear")),
        "shatter" => make(&["drop", "section"], None, Build::Transition("shatter")),
        "split-fields" => make(&["drop", "strongest"], None, Build::SplitFields),
        "finish" | "grain" | "vignette" => make(&[], None, Build::Scene),
        "backdrop-flash" => make(&["face"], Some(CUT_OUT), Build::Subject("backdrop-flash")),
        "rim-light" => make(&["face"], Some(CUT_OUT), Build::Subject("rim-light")),
        "outline" => make(&["face"], Some(CUT_OUT), Build::Subject("outline")),
        "type-swap" => make(
            &["strongest"],
            Some("compose sets no text that turns into other words"),
            Build::TypeSwap,
        ),
        "build-in" => make(
            &["strongest"],
            Some("it builds split_image pieces, which compose does not cut"),
            Build::PieceIn,
        ),
        _ => None,
    }
}

fn name(shots: &[Shot], index: Option<usize>) -> String {
    index.map_or("shot-undefined".into(), |i| format!("shot-{}", shots[i].n))
}

fn room(shots: &[Shot], slot: &Slot) -> f64 {
    shots[slot.shot].end - slot.at
}

fn fill(shot: Option<&Shot>) -> bool {
    shot.is_some_and(|s| s.layout_kind() == "fill")
}

fn steady(shots: &[Shot], slot: &Slot) -> bool {
    let shot = &shots[slot.shot];
    let next = shots.get(shot.n).and_then(|s| s.transition_kind());
    ![shot.transition_kind(), next]
        .iter()
        .any(|kind| kind.is_some_and(|k| MOVING.contains(&k)))
}

fn plain_cut(shots: &[Shot], slot: &Slot) -> bool {
    let Some(prev) = slot.prev.map(|i| &shots[i]) else {
        return false;
    };
    let shot = &shots[slot.shot];
    shot.transition_kind() == Some("cut")
        && fill(Some(shot))
        && fill(Some(prev))
        && prev.end - prev.start >= 0.6
        && shot.end - shot.start >= 1.0
}

fn fits(card: &Card, shots: &[Shot], slot: &Slot) -> bool {
    let shot = &shots[slot.shot];
    match card.build {
        Build::PunchIn => {
            !shot.loose()
                && shot.accents.as_ref().is_none_or(Vec::is_empty)
                && room(shots, slot) >= 0.9
                && steady(shots, slot)
        }
        Build::Overlay(..) => room(shots, slot) >= 0.4,
        Build::Transition(_) => plain_cut(shots, slot) && slot.at == shot.start,
        Build::SplitFields => fill(Some(shot)) && room(shots, slot) >= 0.6,
        Build::Scene => true,
        Build::Subject(_) => shot.focus.is_some(),
        Build::TypeSwap | Build::PieceIn => true,
    }
}

fn ops(card: &Card, shots: &[Shot], slot: &Slot) -> Vec<J> {
    let layer = name(shots, Some(slot.shot));
    let at = J::Num(round(slot.at));
    match card.build {
        Build::PunchIn => {
            let mut op = J::obj([
                ("op", J::from("move")),
                ("name", J::from("punch-in")),
                ("id", J::from("card-punch-in")),
                ("layer", J::from(layer)),
                ("at", at),
            ]);
            if let Some([x, y]) = shots[slot.shot].focus {
                op.set(
                    "point",
                    J::Arr(vec![J::Num(whole(x * 100.0)), J::Num(whole(y * 100.0))]),
                );
            }
            vec![op]
        }
        Build::Overlay(effect, longest) => vec![J::obj([
            ("op", J::from("add_animation")),
            ("layer", J::from(layer)),
            ("effect", J::from(effect)),
            ("start", at),
            ("duration", J::Num(round(jmin(longest, room(shots, slot))))),
        ])],
        Build::Transition(mv) => {
            let id = format!("card-{mv}");
            let prev = name(shots, slot.prev);
            if mv == "overexpose" {
                vec![J::obj([
                    ("op", J::from("move")),
                    ("name", J::from(mv)),
                    ("id", J::from(id)),
                    ("at", J::Num(round(slot.at - 0.2))),
                    ("layer", J::from(prev)),
                    ("into", J::from(layer)),
                    ("dur", J::Num(0.4)),
                ])]
            } else {
                vec![J::obj([
                    ("op", J::from("move")),
                    ("name", J::from(mv)),
                    ("id", J::from(id)),
                    ("at", J::Num(round(slot.at))),
                    ("from", J::from(prev)),
                    ("to", J::from(layer)),
                ])]
            }
        }
        Build::SplitFields => vec![J::obj([
            ("op", J::from("move")),
            ("name", J::from("split-fields")),
            ("id", J::from("card-split-fields")),
            ("layer", J::from(layer)),
            ("at", at),
        ])],
        Build::Scene => vec![J::obj([
            ("op", J::from("update_scene")),
            ("properties", J::obj([("finish", J::Bool(true))])),
        ])],
        Build::Subject("backdrop-flash") => vec![J::obj([
            ("op", J::from("move")),
            ("name", J::from("backdrop-flash")),
            ("layer", J::from(layer)),
            ("at", at),
        ])],
        Build::Subject("rim-light") => vec![
            J::obj([
                ("op", J::from("cut_out")),
                ("layer", J::from(layer.as_str())),
                ("name", J::from(format!("{layer}-cut"))),
            ]),
            J::obj([
                ("op", J::from("add_animation")),
                ("layer", J::from(format!("{layer}-cut"))),
                ("effect", J::from("rim-light")),
            ]),
        ],
        Build::Subject(_) => vec![J::obj([
            ("op", J::from("cut_out")),
            ("layer", J::from(layer)),
            ("output", J::from("outline")),
        ])],
        Build::TypeSwap => vec![J::obj([
            ("op", J::from("move")),
            ("name", J::from("rewrite")),
            ("layer", J::from("<a text layer>")),
            ("new", J::from("<the words it turns into>")),
            ("at", at),
        ])],
        Build::PieceIn => vec![
            J::obj([
                ("op", J::from("split_image")),
                ("layer", J::from(layer.as_str())),
                (
                    "boxes",
                    J::Arr(vec![J::obj([
                        ("name", J::from("<part>")),
                        ("rect", J::from(vec!["<x>", "<y>", "<w>", "<h>"])),
                    ])]),
                ),
            ]),
            J::obj([
                ("op", J::from("move")),
                ("name", J::from("build-in")),
                ("layers", J::Arr(vec![J::from(format!("{layer}-<part>"))])),
                ("at", at),
            ]),
        ],
    }
}

/// What placeCards answers: the ops, the cards placed, and the ones missed with their ready ops.
pub struct Cards {
    pub ops: Vec<J>,
    pub placed: Vec<(String, f64, String)>,
    pub missed: Vec<(String, String, Option<Vec<J>>)>,
}

impl Cards {
    pub fn to_json(&self) -> J {
        J::obj([
            ("ops", J::Arr(self.ops.clone())),
            (
                "placed",
                J::Arr(
                    self.placed
                        .iter()
                        .map(|(card, at, layer)| {
                            J::obj([
                                ("card", J::from(card.as_str())),
                                ("at", J::Num(*at)),
                                ("layer", J::from(layer.as_str())),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "missed",
                J::Arr(
                    self.missed
                        .iter()
                        .map(|(card, why, ops)| {
                            J::obj([
                                ("card", J::from(card.as_str())),
                                ("why", J::from(why.as_str())),
                                (
                                    "ops",
                                    ops.as_ref().map_or(J::Null, |list| J::Arr(list.clone())),
                                ),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    }
}

/// `slotsOf(plan, drop)`: [drop, section, face, strongest].
fn slots_of(
    shots: &[Shot],
    title: Option<(f64, f64)>,
    end_at: f64,
    sections: Option<&[f64]>,
    drop: Option<f64>,
) -> [Vec<Slot>; 4] {
    let quiet = |at: f64| {
        title.is_some_and(|(t_at, dur)| at >= t_at - 0.05 && at < t_at + dur) || at >= end_at - 0.3
    };
    let slot = |index: usize, at: f64| Slot {
        shot: index,
        at: round(at),
        prev: if (at - shots[index].start).abs() < 1e-3 {
            shots[index].n.checked_sub(2).filter(|i| *i < shots.len())
        } else {
            None
        },
    };
    let keep = |list: Vec<Option<Slot>>| {
        list.into_iter()
            .flatten()
            .filter(|s| !quiet(s.at))
            .collect::<Vec<_>>()
    };
    let under = |at: f64| {
        shots
            .iter()
            .position(|s| at >= s.start - 1e-3 && at < s.end - 0.3)
    };
    let section_shots: Vec<usize> = sections
        .unwrap_or(&[])
        .iter()
        .filter_map(|from| {
            shots
                .iter()
                .position(|s| s.n > 1 && (s.start - from).abs() <= 0.05)
        })
        .collect();
    let cuts: Vec<usize> = if section_shots.is_empty() {
        (0..shots.len())
            .filter(|&i| shots[i].n > 1 && shots[i].transition_kind() == Some("cut"))
            .collect()
    } else {
        section_shots
    };
    let inside = |i: usize| shots[i].start + jmin(0.5, (shots[i].end - shots[i].start) * 0.25);
    let mut body: Vec<usize> = (0..shots.len())
        .filter(|&i| shots[i].role == "body" || shots[i].role == "end")
        .collect();
    body.sort_by(|a, b| super::order(shots[*b].moment.score - shots[*a].moment.score));
    [
        keep(vec![drop.and_then(|d| under(d).map(|i| slot(i, d)))]),
        keep(
            cuts.iter()
                .map(|&i| Some(slot(i, shots[i].start)))
                .collect(),
        ),
        keep(
            (0..shots.len())
                .filter(|&i| shots[i].focus.is_some() && shots[i].end - shots[i].start >= 1.0)
                .map(|i| Some(slot(i, inside(i))))
                .collect(),
        ),
        keep(body.iter().map(|&i| Some(slot(i, inside(i)))).collect()),
    ]
}

fn kind_index(kind: &str) -> usize {
    match kind {
        "drop" => 0,
        "section" => 1,
        "face" => 2,
        _ => 3,
    }
}

/// `placeCards(plan, names, {drop, gap})`; a punch-in's claim turns its fill shot's camera to a hold.
pub fn place_cards(
    shots: &mut [Shot],
    title: Option<(f64, f64)>,
    end_at: f64,
    sections: Option<&[f64]>,
    names: &[String],
    drop: Option<f64>,
    gap: f64,
) -> Cards {
    let slots = slots_of(shots, title, end_at, sections, drop);
    let mut cards = Cards {
        ops: Vec::new(),
        placed: Vec::new(),
        missed: Vec::new(),
    };
    let mut taken: Vec<f64> = Vec::new();
    let open = shots
        .iter()
        .enumerate()
        .filter_map(|(index, shot)| {
            let (mut from, mut to) = (shot.start, jmin(shot.end, end_at - 0.3));
            if let Some((t_at, dur)) = title {
                let title_end = t_at + dur;
                if t_at <= from + 0.05 && title_end > from {
                    from = title_end;
                } else if t_at > from && t_at < to {
                    to = t_at;
                }
            }
            (to > from).then_some((index, from, to))
        })
        .fold(None, |best: Option<(usize, f64, f64)>, span| match best {
            Some(b) if (span.2 - span.1) <= (b.2 - b.1) => Some(b),
            _ => Some(span),
        });
    let first_slot = slots.iter().flatten().next().copied().or_else(|| {
        open.map(|(index, from, to)| Slot {
            shot: index,
            at: round(from + jmin(0.5, (to - from) * 0.25)),
            prev: None,
        })
    });
    let mut seen: Vec<&String> = Vec::new();
    for name_text in names {
        if seen.contains(&name_text) {
            continue;
        }
        seen.push(name_text);
        let Some(entry) = card(name_text) else {
            cards.missed.push((
                name_text.clone(),
                "compose has no builder for it".into(),
                None,
            ));
            continue;
        };
        if matches!(entry.build, Build::Scene) {
            cards.ops.extend(ops(
                &entry,
                shots,
                &Slot {
                    shot: 0,
                    at: 0.0,
                    prev: None,
                },
            ));
            cards
                .placed
                .push((name_text.clone(), 0.0, "the scene".into()));
            continue;
        }
        let fitting: Vec<Slot> = entry
            .wants
            .iter()
            .flat_map(|kind| slots[kind_index(kind)].iter().copied())
            .filter(|slot| fits(&entry, shots, slot))
            .collect();
        if let Some(hand) = entry.hand {
            let at = fitting.first().copied();
            let face = entry.wants.contains(&"face");
            if at.is_some() || !face {
                let target = at.or(first_slot).unwrap_or(Slot {
                    shot: 0,
                    at: 0.0,
                    prev: None,
                });
                cards.missed.push((
                    name_text.clone(),
                    hand.into(),
                    Some(ops(&entry, shots, &target)),
                ));
            } else {
                cards.missed.push((
                    name_text.clone(),
                    format!(
                        "{hand}, and no shot shows a face or a marked subject (mark_subject first)"
                    ),
                    None,
                ));
            }
            continue;
        }
        let spaced = |at: f64| taken.iter().all(|time| (time - at).abs() >= gap - 1e-6);
        let Some(slot) = fitting.iter().copied().find(|s| spaced(s.at)) else {
            let near = fitting.first().copied().or(first_slot);
            let why = if fitting.is_empty() {
                "no moment in the plan fits it".to_string()
            } else {
                format!(
                    "another made graphic is within {} s of each fitting moment (cardGap sets the spacing)",
                    js_num(gap)
                )
            };
            let ready = near
                .filter(|n| fits(&entry, shots, n))
                .map(|n| ops(&entry, shots, &n));
            cards.missed.push((name_text.clone(), why, ready));
            continue;
        };
        if matches!(entry.build, Build::PunchIn)
            && fill(Some(&shots[slot.shot]))
            && let Some(camera) = shots[slot.shot].camera.as_mut()
        {
            camera.kind = "hold".into();
        }
        cards.ops.extend(ops(&entry, shots, &slot));
        taken.push(slot.at);
        cards
            .placed
            .push((name_text.clone(), slot.at, name(shots, Some(slot.shot))));
    }
    cards
}

/// `cardLines(cards)`.
pub fn card_lines(cards: Option<&Cards>) -> Vec<String> {
    let Some(cards) = cards else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    if !cards.placed.is_empty() {
        let listed: Vec<String> = cards
            .placed
            .iter()
            .map(|(card, at, layer)| format!("{card} at {} s on {layer}", js_num(*at)))
            .collect();
        lines.push(format!("from your deck: {}", listed.join(", ")));
    }
    for (card, why, ops) in &cards.missed {
        let tail = match ops {
            Some(list) => format!(
                "edit {}",
                J::obj([("ops", J::Arr(list.clone()))]).stringify()
            ),
            None => format!("library {{topic:\"search\", search:\"{card}\"}}"),
        };
        lines.push(format!("not placed: {card} ({why}): {tail}"));
    }
    lines
}
