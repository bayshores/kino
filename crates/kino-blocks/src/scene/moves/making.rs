//! What a move's code makes: new layers, animations on them and on the scene's own layers, and
//! the showing, hiding and resetting that follow from them.
use super::kit::{FADE, hide, motion, show, span};
use super::runner::{Ctx, OnLayer, Part, Place};
use super::stage::RESTORED;
use crate::scene::values::{Fields, Object, object, round, round_to};
use kino_anim::visible_by_operations;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// What a layer that left goes back to once it is hidden, when it says nothing itself, so a
/// later move or Show brings it back at rest.
const REST: [(&str, f64); 13] = [
    ("x", 0.0),
    ("y", 0.0),
    ("width", 0.0),
    ("height", 0.0),
    ("scaleX", 1.0),
    ("scaleY", 1.0),
    ("rotation", 0.0),
    ("rotateX", 0.0),
    ("rotateY", 0.0),
    ("skewX", 0.0),
    ("skewY", 0.0),
    ("opacity", 1.0),
    ("blur", 0.0),
];

/// Whether a part name is lowercase letters, digits and dashes.
fn is_part(name: &str) -> bool {
    name.len() <= 41
        && !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == b'-')
}

impl Ctx<'_> {
    // ---- making ---------------------------------------------------------------------------

    /// Adds a layer on top of the stack.
    pub fn add(&mut self, part: &str, layer: Object) -> Part {
        self.add_at(part, layer, Place::Top, None)
    }

    /// Adds a layer at a place. In a group the move made (`parent`), a layer's x and y are from
    /// that group's corner. Beside a layer of yours inside a group, it goes in that group.
    pub fn add_at(
        &mut self,
        part: &str,
        layer: Object,
        place: Place,
        parent: Option<Part>,
    ) -> Part {
        let id = format!("{}-{part}", self.id);
        if !is_part(part) {
            self.mistaken(format!("bad part name {part}."));
        }
        if self.added.iter().any(|(made, _)| made.string("id") == id) {
            self.mistaken(format!("part {part} is made twice."));
        }
        let group = match parent {
            Some(parent) => Some(self.id_of(parent)),
            None => place.beside().and_then(|beside| {
                let lifted = self.lifted.iter().find(|(lifted, _)| lifted == beside);
                lifted.and_then(|(_, group)| group.clone())
            }),
        };
        let mut made = layer;
        made.put("id", id.as_str());
        made.put("name", id);
        made.put("parentId", group);
        made.put("animations", json!([]));
        made.put(
            "move",
            json!({ "name": self.name(), "instance": self.id, "part": part }),
        );
        self.added.push((made, place));
        Part(self.added.len() - 1)
    }

    /// Adds a layer inside a group the move made.
    pub fn add_in(&mut self, group: Part, part: &str, layer: Object) -> Part {
        self.add_at(part, layer, Place::Top, Some(group))
    }

    pub fn id_of(&self, part: Part) -> String {
        self.made(part).string("id").to_string()
    }

    /// A layer the move added.
    pub fn made(&self, part: Part) -> &Object {
        &self.added[part.0].0
    }

    pub fn made_mut(&mut self, part: Part) -> &mut Object {
        &mut self.added[part.0].0
    }

    fn mistaken(&mut self, message: String) {
        let name = self.name();
        self.mistake
            .get_or_insert_with(|| format!("{name}: {message}"));
    }

    fn take_name(&mut self, id: &str) {
        if !self.names.insert(id.to_string()) {
            self.mistaken(format!("animation {id} is made twice."));
        }
    }

    /// Puts an animation on a layer the move added.
    pub fn animate(&mut self, part: Part, name: &str, animation: Object) {
        let id = format!("{}.{name}", self.id_of(part));
        self.take_name(&id);
        let mut animation = animation;
        animation.put("id", id);
        if let Some(Value::Array(list)) = self.made_mut(part).get_mut("animations") {
            list.push(Value::Object(animation));
        }
    }

    /// Puts an animation on one of the scene's layers under a short role name such as "from".
    pub fn animate_layer(&mut self, layer: &Object, role: &str, name: &str, animation: Object) {
        let id = format!("{}.{role}-{name}", self.id);
        self.take_name(&id);
        let hides = role == "from" && animation.string("kind") == "hide";
        let start = animation.number("start");
        self.put_on(layer.string("id"), &id, Some(role), animation);
        if hides {
            self.keep_until(layer, &id, start);
        }
    }

    fn put_on(&mut self, layer: &str, id: &str, role: Option<&str>, animation: Object) {
        let mut animation = animation;
        animation.put("id", id);
        self.animations.push(OnLayer {
            layer: layer.to_string(),
            animation,
            role: role.map(str::to_string),
        });
    }

    // A card the move carries out stays until the move hides it: a hold that ends while the move
    // still runs (a hide step of the card's own) is shown again at that time. The show names the
    // hold it keeps, the move's hide and how long before that hide the move starts, so a hold
    // edited later still counts only while it falls inside the move.
    fn keep_until(&mut self, layer: &Object, hide_id: &str, hide_at: f64) {
        let target = layer.string("id").to_string();
        let own = self.enabled_on(&target);
        let from = self.start - 1e-6;
        let holds: Vec<&Object> = own
            .iter()
            .filter(|step| {
                let start = step.number("start");
                step.string("kind") == "hide" && start >= from && start < hide_at - 1e-6
            })
            .collect();
        let numbered = |base: &str, index: usize, count: usize| {
            let number = if count > 1 {
                (index + 1).to_string()
            } else {
                String::new()
            };
            format!("{hide_id}-{base}{number}")
        };
        for (index, hold) in holds.iter().enumerate() {
            let id = numbered("keep", index, holds.len());
            self.names.insert(id.clone());
            let mut keep = show(hold.number("start"));
            keep.put("start", hold.number("start"));
            keep.put("keeps", hold.string("id"));
            keep.put("until", hide_id);
            keep.put("lead", round(hide_at - self.start));
            self.put_on(&target, &id, None, keep);
        }
        // The card's own fade-out that ends at a kept hold would play inside the move. It is held
        // at full opacity until the move takes the card off: by the move's own fade when it has
        // one, else by the same fade played again so that it ends where the move hides the card.
        let move_fades: Vec<f64> = self
            .animations
            .iter()
            .filter(|entry| {
                entry.layer == target && changed_keys(&entry.animation).contains("opacity")
            })
            .map(|entry| entry.animation.number("start"))
            .collect();
        let fades: Vec<&Object> = own
            .iter()
            .filter(|step| {
                let (start, duration) = (step.number("start"), step.number("duration"));
                let goes = step.get("to").and_then(|to| to["opacity"].as_f64()) == Some(0.0);
                step.string("kind") == "out"
                    && goes
                    && start >= from
                    && move_fades.iter().all(|fade| *fade >= start - 1e-6)
                    && holds
                        .iter()
                        .any(|hold| (start + duration - hold.number("start")).abs() < 0.05)
            })
            .collect();
        for (index, fade) in fades.iter().enumerate() {
            let (start, duration) = (fade.number("start"), fade.number("duration"));
            let begins = if move_fades.is_empty() {
                round(hide_at - duration)
            } else {
                hide_at
            };
            if begins <= start + 1e-6 {
                continue;
            }
            let full = fade
                .get("from")
                .and_then(|from| from["opacity"].as_f64())
                .or_else(|| {
                    let before = self.state_at(&target, (start - 1e-3).max(0.0)).ok()?;
                    Some(before.opacity)
                })
                .unwrap_or(1.0);
            let pin = numbered("fade-hold", index, fades.len());
            self.names.insert(pin.clone());
            let held = json!({ "opacity": full });
            let hold = motion(
                "Hold",
                span(start, begins - start),
                FADE,
                held.clone(),
                held,
            );
            self.put_on(&target, &pin, None, hold);
            let ends = round_to(start + duration, 2);
            if !move_fades.is_empty() {
                self.note(format!(
                    "{target}'s own fade-out (it ends at {ends} s) waits: the move's own fade takes it off"
                ));
                continue;
            }
            let again = numbered("fade", index, fades.len());
            self.names.insert(again.clone());
            let mut copy = (*fade).clone();
            let mut pose = copy.get("from").cloned().map(object).unwrap_or_default();
            pose.put("opacity", full);
            copy.put("start", begins);
            copy.put("from", pose);
            self.put_on(&target, &again, None, copy);
            self.note(format!(
                "{target}'s own fade-out (it ends at {ends} s) plays at {begins} s instead, ending where the move hides it"
            ));
        }
    }

    /// The animations this move has put on one of the scene's layers so far.
    pub fn own_animations(&self, layer: &str) -> Vec<&Object> {
        let mine = self.animations.iter().filter(|entry| entry.layer == layer);
        mine.map(|entry| &entry.animation).collect()
    }

    /// Changes a clip's timing on one of the scene's layers; removing the move puts it back.
    pub fn set(&mut self, layer: &str, fields: Value) {
        let fields = object(fields);
        if let Some(key) = fields.keys().find(|key| !RESTORED.contains(&key.as_str())) {
            self.mistaken(format!("a move cannot change {key}."));
        }
        self.sets.push((layer.to_string(), fields));
    }

    /// Moves one of the scene's layers to just above another: a reveal needs the new shot on top.
    pub fn raise(&mut self, layer: &str, above: &str) {
        self.raises.push((layer.to_string(), above.to_string()));
        self.note(format!("put {layer} above {above}"));
    }

    // ---- after the build ------------------------------------------------------------------

    /// The scene layers the move animates, in the order it first touched them.
    fn touched(&self) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for entry in &self.animations {
            if !found.contains(&entry.layer) {
                found.push(entry.layer.clone());
            }
        }
        found
    }

    // A layer the move reveals (or that was hidden before its entrance) gets a Show at that
    // entrance's start, so one hidden by an earlier move comes back whatever order moves came in.
    pub(super) fn show_revealed(&mut self) {
        for id in self.touched() {
            let own = || self.animations.iter().filter(|entry| entry.layer == id);
            if own().any(|entry| entry.animation.string("kind") == "show") {
                continue;
            }
            let entrances = own().filter(|entry| entry.animation.string("kind") == "in");
            let Some(first) = entrances.min_by(|a, b| {
                let starts = [a, b].map(|entry| entry.animation.number("start"));
                starts[0].total_cmp(&starts[1])
            }) else {
                continue;
            };
            let reveal_at = first.animation.number("start");
            if reveal_at <= 0.0 {
                continue;
            }
            let role = first.role.clone();
            let reveals = matches!(role.as_deref(), Some("to" | "into" | "next"));
            let hidden = self
                .typed(&id)
                .is_some_and(|layer| !visible_by_operations(&layer.animations, reveal_at));
            if !reveals && !hidden {
                continue;
            }
            let role = role.unwrap_or_else(|| id.clone());
            let mut name = format!("{}.{role}-show", self.id);
            if self.names.contains(&name) {
                name = format!("{}.{role}-reveal-show", self.id);
            }
            self.names.insert(name.clone());
            let mut reveal = show(reveal_at);
            reveal.put("start", reveal_at);
            self.put_on(&id, &name, None, reveal);
        }
    }

    // What the move changed on a layer it hid goes back to the layer's own values while hidden,
    // so a later move or Show does not inherit a 5x zoom or 0 opacity. It starts 1 ms after the
    // hide, so the leaving pose is still there at the hide itself.
    pub(super) fn rest_hidden(&mut self) {
        for id in self.touched() {
            let Some(layer) = self.find(&id) else {
                continue;
            };
            let own: Vec<&OnLayer> = self
                .animations
                .iter()
                .filter(|entry| entry.layer == id)
                .collect();
            let hides = own.iter().filter(|entry| {
                entry.role.as_deref() == Some("from") && entry.animation.string("kind") == "hide"
            });
            let Some(last) = hides.reduce(|latest, entry| {
                let later = entry.animation.number("start") > latest.animation.number("start");
                if later { entry } else { latest }
            }) else {
                continue;
            };
            let hide_at = last.animation.number("start");
            let mut timed: Vec<&Object> = own
                .iter()
                .map(|entry| &entry.animation)
                .filter(|step| !matches!(step.string("kind"), "show" | "hide" | "effect"))
                .collect();
            timed.sort_by(|a, b| a.number("start").total_cmp(&b.number("start")));
            let (before, after): (Vec<&Object>, Vec<&Object>) = timed
                .into_iter()
                .partition(|step| step.number("start") < hide_at - 1e-6);
            let changed_after: BTreeSet<String> =
                after.into_iter().flat_map(changed_keys).collect();
            let mut left: BTreeMap<String, Value> = BTreeMap::new();
            for step in before {
                for key in changed_keys(step) {
                    let value = ["to", "from"]
                        .iter()
                        .find_map(|end| step.get(*end)?.get(&key).cloned());
                    left.insert(key, value.unwrap_or_default());
                }
            }
            let mut rest = Object::new();
            for (key, value) in left {
                if changed_after.contains(&key) {
                    continue;
                }
                let own = layer.get(&key).filter(|value| !value.is_null()).cloned();
                let usual = REST.iter().find(|(name, _)| *name == key);
                let target = match (usual, key.as_str()) {
                    (Some((_, usual)), _) => own.unwrap_or(json!(usual)),
                    (None, "radius") => own.unwrap_or(json!(0.0)),
                    (None, "perspective" | "fill") => match own {
                        Some(own) => own,
                        None => continue,
                    },
                    _ => continue,
                };
                let same = value == target
                    || value
                        .as_f64()
                        .is_some_and(|value| target.as_f64() == Some(value));
                if !same {
                    rest.insert(key, target);
                }
            }
            let reset = format!("{}-reset", last.animation.string("id"));
            if rest.is_empty() || !self.names.insert(reset.clone()) {
                continue;
            }
            let rest = Value::Object(rest);
            let resting = motion(
                "Reset",
                span(round(hide_at + 0.001), 0.001),
                FADE,
                rest.clone(),
                rest,
            );
            self.put_on(&id, &reset, None, resting);
        }
    }

    /// Hides one of the scene's layers at `time` as the one that leaves.
    pub fn hide_from(&mut self, layer: &Object, time: f64) {
        self.animate_layer(layer, "from", "hide", hide(time));
    }
}

/// What an animation changes: the keys of its from and its to.
pub(super) fn changed_keys(animation: &Object) -> BTreeSet<String> {
    ["from", "to"]
        .iter()
        .filter_map(|end| animation.get(*end)?.as_object())
        .flat_map(|pose| pose.keys().cloned())
        .collect()
}
