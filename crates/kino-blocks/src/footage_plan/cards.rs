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
const MOVING: [&str; 5] = [
    "zoom-through",
    "whip-pan",
    "mask-wipe",
    "mask-through-shape",
    "push-transition",
];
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
    let incoming = shot.transition_kind();
    let outgoing = shots.get(shot.n).and_then(|s| s.transition_kind());
    // push-through-type (`title`) animates the incoming `next` shot only, while glitch-hit
    // animates the outgoing `from` shot only; MOVING transitions move both sides of the cut.
    let incoming_moves = incoming.is_some_and(|k| MOVING.contains(&k) || k == "title");
    let outgoing_moves = outgoing.is_some_and(|k| MOVING.contains(&k) || k == "glitch-hit");
    !incoming_moves && !outgoing_moves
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

fn fits(card: &Card, shots: &[Shot], slot: &Slot, rgb_split_hits: &[(usize, f64, f64)]) -> bool {
    let shot = &shots[slot.shot];
    match card.build {
        Build::PunchIn => {
            let hit_overlap = rgb_split_hits.iter().any(|&(shot_n, from, to)| {
                shot_n == shot.n && from < slot.at + 0.85 - 1e-6 && to > slot.at + 1e-6
            });
            !shot.loose()
                && shot.accents.as_ref().is_none_or(Vec::is_empty)
                && !hit_overlap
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
    place_cards_with_hits(shots, title, end_at, sections, names, drop, gap, &[])
}

/// Same as [`place_cards`], while also skipping `punch-in` slots that overlap any
/// `rgb-split-hit` scale kick window `(shot_n, from, to)` on the target shot.
#[allow(clippy::too_many_arguments)]
pub(crate) fn place_cards_with_hits(
    shots: &mut [Shot],
    title: Option<(f64, f64)>,
    end_at: f64,
    sections: Option<&[f64]>,
    names: &[String],
    drop: Option<f64>,
    gap: f64,
    rgb_split_hits: &[(usize, f64, f64)],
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
            .filter(|slot| fits(&entry, shots, slot, rgb_split_hits))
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
                .filter(|n| fits(&entry, shots, n, rgb_split_hits))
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

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::footage_plan::{footage_ops, plan_edit};

    fn anim_moves_place_or_size(anim: &Value) -> bool {
        const KEYS: &[&str] = &["x", "y", "width", "height", "scaleX", "scaleY", "rotation"];
        ["from", "to"].iter().any(|end| {
            anim.get(*end)
                .and_then(Value::as_object)
                .is_some_and(|pose| pose.keys().any(|k| KEYS.contains(&k.as_str())))
        })
    }

    fn check_punch_in_overlaps(plan: &Value, ops: &[Value]) -> Vec<String> {
        let mut issues = Vec::new();
        let mut anims_by_layer: std::collections::BTreeMap<String, Vec<(String, f64, f64)>> =
            std::collections::BTreeMap::new();
        for op in ops {
            match op["op"].as_str().unwrap_or("") {
                "add_layer" => {
                    let name = op["name"].as_str().unwrap_or("").to_string();
                    for anim in op["animations"].as_array().into_iter().flatten() {
                        if anim_moves_place_or_size(anim) {
                            let s = anim["start"].as_f64().unwrap_or(0.0);
                            let d = anim["duration"].as_f64().unwrap_or(0.0);
                            let label = anim["name"].as_str().unwrap_or("anim").to_string();
                            anims_by_layer
                                .entry(name.clone())
                                .or_default()
                                .push((label, s, s + d));
                        }
                    }
                }
                "add_animation" => {
                    let name = op["layer"].as_str().unwrap_or("").to_string();
                    if let Some(anim) = op.get("animation")
                        && anim_moves_place_or_size(anim)
                    {
                        let s = anim["start"].as_f64().unwrap_or(0.0);
                        let d = anim["duration"].as_f64().unwrap_or(0.0);
                        let label = anim["name"].as_str().unwrap_or("anim").to_string();
                        anims_by_layer
                            .entry(name)
                            .or_default()
                            .push((label, s, s + d));
                    } else if let Some(preset) = op["preset"].as_str() {
                        // Record preset animations such as preset-glitch too.
                        let s = op["start"].as_f64().unwrap_or(0.0);
                        let d = op["duration"].as_f64().unwrap_or(0.0);
                        anims_by_layer.entry(name).or_default().push((
                            preset.to_string(),
                            s,
                            s + d,
                        ));
                    }
                }
                _ => {}
            }
        }
        // Check rgb-split-hit overlapping its target shot (`Kick` 0.08 + `Settle` 0.34).
        for op in ops {
            if op["op"] == "move" && op["name"] == "rgb-split-hit" {
                let target = op["layer"].as_str().unwrap_or("").to_string();
                let s = op["at"].as_f64().unwrap_or(0.0);
                anims_by_layer.entry(target).or_default().push((
                    "rgb-split-hit".into(),
                    s,
                    s + 0.42,
                ));
            }
        }
        // Check title (push-through-type) overlapping `next` shot.
        for op in ops {
            if op["op"] == "move" && op["name"] == "push-through-type" {
                let target = op["next"].as_str().unwrap_or("").to_string();
                let s = op["at"].as_f64().unwrap_or(0.0);
                let d = op["dur"].as_f64().unwrap_or(1.5);
                anims_by_layer.entry(target).or_default().push((
                    "push-through-type".into(),
                    s,
                    s + d + 0.5,
                ));
            }
        }
        for op in ops {
            if op["op"] == "move" && op["name"] == "punch-in" {
                let layer = op["layer"].as_str().unwrap_or("");
                let at = op["at"].as_f64().unwrap_or(0.0);
                let from = at;
                let to = at + 0.85;
                if let Some(list) = anims_by_layer.get(layer) {
                    for (label, s, e) in list {
                        if *s < to - 1e-6 && *e > from + 1e-6 {
                            let shot_info = plan["shots"]
                                .as_array()
                                .and_then(|arr| {
                                    arr.iter().find(|sh| format!("shot-{}", sh["n"]) == layer)
                                })
                                .cloned()
                                .unwrap_or(Value::Null);
                            issues.push(format!(
                                "punch-in on {layer} ({from:.2}..{to:.2}) overlaps {label} ({s:.2}..{e:.2}) shot={shot_info}"
                            ));
                        }
                    }
                }
            }
        }
        issues
    }

    #[test]
    fn repro_punch_in_conflicts_across_seeds() {
        let mut samples = Vec::new();
        let mut t = 0.0_f64;
        while t < 8.0 {
            samples.push(json!({
                "t": t,
                "luma": 0.45,
                "motion": 0.25 + 0.15 * (t * 1.7).sin().abs(),
                "change": 0.08,
                "dx": 0.02,
            }));
            t += 0.5;
        }
        let mut clips_map = serde_json::Map::new();
        clips_map.insert(
            "moving".into(),
            json!({ "src": "m.mp4", "width": 320, "height": 180, "duration": 8.0 }),
        );
        let mut failures = Vec::new();
        let mut plan_ok_count = 0usize;
        let mut placed_count = 0usize;
        for treatment in ["calm", "story", "punchy", "loud"] {
            for with_title in [false, true] {
                for seed in 1..=64u32 {
                    let mut input = json!({
                        "clips": [{
                            "key": "moving",
                            "name": "moving.mp4",
                            "kind": "video",
                            "width": 320,
                            "height": 180,
                            "duration": 8.0,
                            "rate": 24,
                            "samples": samples,
                            "shots": [
                                {"start": 0.0, "end": 2.1},
                                {"start": 2.1, "end": 4.2},
                                {"start": 4.2, "end": 5.9},
                                {"start": 5.9, "end": 8.0}
                            ],
                            "events": [
                                {"kind": "impact", "t": 1.2, "confidence": 0.9},
                                {"kind": "impact", "t": 3.0, "confidence": 0.9},
                                {"kind": "impact", "t": 5.0, "confidence": 0.9},
                                {"kind": "impact", "t": 6.8, "confidence": 0.9}
                            ],
                        }],
                        "music": Value::Null,
                        "voice": Value::Null,
                        "frame": { "width": 1920, "height": 1080 },
                        "treatment": treatment,
                        "seed": seed,
                        "cards": ["punch-in"],
                    });
                    if with_title {
                        input["title"] = json!("Test Title");
                    }
                    let Ok(plan) = plan_edit(&input) else {
                        continue;
                    };
                    plan_ok_count += 1;
                    let ops = footage_ops(&plan, &clips_map, None);
                    if ops
                        .iter()
                        .any(|o| o["op"] == "move" && o["name"] == "punch-in")
                    {
                        placed_count += 1;
                    }
                    for issue in check_punch_in_overlaps(&plan, &ops) {
                        failures.push(format!(
                            "{treatment} title={with_title} seed={seed}: {issue}"
                        ));
                    }
                }
            }
        }
        eprintln!(
            "plan_ok={plan_ok_count}; placed punch-in {placed_count} times; failures={}",
            failures.len()
        );
        assert!(plan_ok_count > 0, "expected plan_edit to succeed in repro");
        assert!(placed_count > 0, "expected punch-in to be placed in repro");
        assert!(
            failures.is_empty(),
            "punch-in conflicts found:\n{}",
            failures.join("\n")
        );
    }

    #[test]
    fn punch_in_skips_shots_touching_glitch_hit_mask_through_shape_or_title() {
        use std::rc::Rc;

        use super::{Slot, card, fits};
        use crate::footage_plan::moments::Moment;
        use crate::footage_plan::plan::{Shot, Transition};
        let punch = card("punch-in").expect("punch-in card");
        let make_shot = |n: usize, start: f64, end: f64, kind: Option<&str>| Shot {
            n,
            clip: "c1".into(),
            moment: Rc::new(Moment {
                id: n,
                clip: "c1".into(),
                kind: "action".into(),
                in_: start,
                out: end,
                text: None,
                words: None,
                until: None,
                hook: 0.0,
                flow: 0.0,
                value: 0.0,
                score: 1.0,
                face: None,
                motion: Some(0.3),
                text_lines: None,
                dark: None,
                why: String::new(),
            }),
            in_: start,
            start,
            end,
            speech: false,
            role: "body",
            freeze_at: None,
            impact: None,
            layout: None,
            focus: None,
            camera: None,
            transition: kind.map(|k| Transition {
                kind: k.into(),
                at: start,
                length: Some(0.45),
                mv: None,
                direction: None,
                peak: None,
            }),
            ramp: None,
            accents: None,
            volume: None,
        };
        for (kind, blocks_from, blocks_to) in [
            ("glitch-hit", true, false),
            ("mask-through-shape", true, true),
            ("title", false, true),
        ] {
            let shots = vec![
                make_shot(1, 0.0, 2.0, None),
                make_shot(2, 2.0, 4.0, Some("cut")),
                make_shot(3, 4.0, 6.0, Some(kind)),
            ];
            assert_eq!(
                !fits(
                    &punch,
                    &shots,
                    &Slot {
                        shot: 1,
                        at: 2.5,
                        prev: None
                    },
                    &[],
                ),
                blocks_from,
                "punch-in before {kind} should block={blocks_from}"
            );
            assert_eq!(
                !fits(
                    &punch,
                    &shots,
                    &Slot {
                        shot: 2,
                        at: 4.5,
                        prev: None
                    },
                    &[],
                ),
                blocks_to,
                "punch-in entering {kind} should block={blocks_to}"
            );
        }
        let steady_shots = vec![
            make_shot(1, 0.0, 2.0, None),
            make_shot(2, 2.0, 4.0, Some("cut")),
            make_shot(3, 4.0, 6.0, Some("dissolve")),
        ];
        assert!(fits(
            &punch,
            &steady_shots,
            &Slot {
                shot: 1,
                at: 2.5,
                prev: None
            },
            &[],
        ));
        // Direct overlap with rgb-split-hit window on the same shot must be rejected.
        assert!(!fits(
            &punch,
            &steady_shots,
            &Slot {
                shot: 1,
                at: 2.5,
                prev: None
            },
            &[(2, 2.6, 3.02)],
        ));
        // Non-overlapping hit or hit on another shot stays allowed.
        assert!(fits(
            &punch,
            &steady_shots,
            &Slot {
                shot: 1,
                at: 2.5,
                prev: None
            },
            &[(2, 3.4, 3.82), (3, 2.6, 3.02)],
        ));
    }

    #[test]
    fn punch_in_avoids_rgb_split_hit_on_music_drop() {
        let mut samples = Vec::new();
        let mut t = 0.0_f64;
        while t < 16.0 {
            samples.push(json!({
                "t": t,
                "luma": 0.45,
                "motion": 0.2 + 0.15 * (t * 1.3).sin().abs(),
                "change": 0.08,
                "dx": 0.02,
            }));
            t += 0.5;
        }
        let beats: Vec<f64> = (0..40)
            .map(|i| ((0.2 + i as f64 * 0.5) * 1000.0).round() / 1000.0)
            .collect();
        let onsets: Vec<Value> = beats
            .iter()
            .enumerate()
            .map(|(i, at)| json!({ "time": at, "strength": if i % 4 == 0 { 0.85 } else { 0.3 } }))
            .collect();
        let curve: Vec<f64> = (0..40)
            .map(|i| if i < 10 { -30.0 } else { -16.0 })
            .collect();
        let music = json!({
            "src": "song.mp3",
            "duration": 20.0,
            "loud": -12.0,
            "analysis": { "period": 0.5, "beats": beats, "onsets": onsets },
            "curve": curve,
            "shape": {
                "sections": [
                    { "at": 0.0, "kind": "intro" },
                    { "at": 5.2, "kind": "drop" },
                    { "at": 11.0, "kind": "chorus" }
                ],
                "drops": [{ "at": 5.2, "rise": 12.0 }],
                "lifts": [],
                "rests": [],
                "hits": []
            }
        });
        let mut clips_map = serde_json::Map::new();
        clips_map.insert(
            "moving".into(),
            json!({ "src": "m.mp4", "width": 1920, "height": 1080, "duration": 16.0 }),
        );
        let mut saw_rgb_split = 0usize;
        let mut saw_punch_in = 0usize;
        let mut failures = Vec::new();
        for treatment in ["punchy", "loud", "story", "calm"] {
            for seed in 1..=16u32 {
                let input = json!({
                    "clips": [{
                        "key": "moving",
                        "name": "moving.mp4",
                        "kind": "video",
                        "width": 1920,
                        "height": 1080,
                        "duration": 16.0,
                        "rate": 24,
                        "samples": samples,
                        "shots": [
                            { "start": 0.0, "end": 3.5 },
                            { "start": 3.5, "end": 8.0 },
                            { "start": 8.0, "end": 12.0 },
                            { "start": 12.0, "end": 16.0 }
                        ],
                        "events": [],
                    }],
                    "music": music,
                    "voice": Value::Null,
                    "frame": { "width": 1920, "height": 1080 },
                    "treatment": treatment,
                    "seed": seed,
                    "cards": ["punch-in"],
                });
                let Ok(plan) = plan_edit(&input) else {
                    continue;
                };
                let ops = footage_ops(&plan, &clips_map, None);
                if ops
                    .iter()
                    .any(|o| o["op"] == "move" && o["name"] == "rgb-split-hit")
                {
                    saw_rgb_split += 1;
                }
                if ops
                    .iter()
                    .any(|o| o["op"] == "move" && o["name"] == "punch-in")
                {
                    saw_punch_in += 1;
                }
                for issue in check_punch_in_overlaps(&plan, &ops) {
                    failures.push(format!("{treatment} seed={seed}: {issue}"));
                }
            }
        }
        assert!(
            saw_rgb_split > 0,
            "expected test to exercise rgb-split-hit on a drop"
        );
        assert!(
            saw_punch_in > 0,
            "expected test to exercise punch-in placement alongside music"
        );
        assert!(
            failures.is_empty(),
            "punch-in overlapped rgb-split-hit or another move:\n{}",
            failures.join("\n")
        );
    }
}
