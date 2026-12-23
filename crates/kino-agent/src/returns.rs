//! What comes back in a scene: each made layer, word,
//! move or shot shown at two or more places, what changes between its first and last place, and
//! what the first second and the last frame share. A fact for check's answer, never a finding.
//! A check with pixels adds how alike the first and last picture are (look's endsLikeness, drawn
//! in check.rs).

use std::sync::LazyLock;

use kino_audio_plan::shown_with_groups;
use kino_schema::{Layer, LayerType, Paint, Scene};
use regex_lite::Regex;

use crate::board_look::num;

/// Places closer than this are one place (a layer and its plate starting together).
const SAME_PLACE: f64 = 0.25;
/// Two uses of one file within this many file seconds are one shot.
const SAME_SHOT: f64 = 0.5;
/// At most this many times per device.
const SHOWN_PLACES: usize = 8;

fn round(value: f64) -> f64 {
    (value * 100.0 + 0.5).floor() / 100.0 + 0.0
}

fn subtree<'a>(layers: &'a [Layer], root: &Layer) -> Vec<&'a Layer> {
    let mut ids: Vec<&str> = vec![root.id.as_str()];
    let mut grew = true;
    while grew {
        grew = false;
        for layer in layers {
            let inside = layer
                .parent_id
                .as_deref()
                .is_some_and(|parent| ids.contains(&parent));
            if inside && !ids.contains(&layer.id.as_str()) {
                ids.push(layer.id.as_str());
                grew = true;
            }
        }
    }
    layers
        .iter()
        .filter(|layer| ids.contains(&layer.id.as_str()))
        .collect()
}

/// " copy" and a trailing " 3" come off a name, so copies group with their original.
fn name_base(name: &str) -> String {
    static COPY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)( copy)+( \d+)?$").expect("copy pattern"));
    static NUMBER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r" \d+$").expect("number pattern"));
    let base = COPY.replace(name, "");
    NUMBER.replace(&base, "").trim().to_lowercase()
}

/// The stem of layers named by number ("tread-1" to "tread-4"); a name that is only a number keeps it.
fn name_stem(name: &str) -> String {
    let base = name_base(name);
    let digits = base.len() - base.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        return base;
    }
    let head = &base[..base.len() - digits];
    let head = head
        .strip_suffix(['-', '_', ' '])
        .filter(|before| {
            let mut letters = before.chars().rev();
            letters.next().is_some_and(char::is_alphabetic)
                && letters.next().is_some_and(char::is_alphabetic)
        })
        .or_else(|| {
            let mut letters = head.chars().rev();
            (letters.next().is_some_and(char::is_alphabetic)
                && letters.next().is_some_and(char::is_alphabetic))
            .then_some(head)
        });
    match head {
        Some(stem) if !stem.is_empty() => stem.to_string(),
        _ => base,
    }
}

/// A video's place is its play time, an instance's its clock, any other layer's the first Show
/// or animation start in it (0 with none).
fn place_of(layers: &[Layer], layer: &Layer) -> f64 {
    if kino_anim::has_media_play(layer) {
        return if layer.media_start.is_finite() {
            layer.media_start
        } else {
            0.0
        };
    }
    if layer.layer_type == LayerType::Component
        && let Some(start) = layer.component_start.filter(|start| start.is_finite())
    {
        return start;
    }
    kino_ops::selection_start(&subtree(layers, layer)).unwrap_or(0.0)
}

struct Use<'a> {
    time: f64,
    layer: &'a Layer,
    size: usize,
}

struct Group<'a> {
    key: String,
    label: String,
    uses: Vec<Use<'a>>,
}

fn group_uses<'a>(scene: &'a Scene, scenes: &'a [Scene]) -> Vec<Group<'a>> {
    let layers = &scene.layers;
    let mut groups: Vec<Group<'a>> = Vec::new();
    let add = |groups: &mut Vec<Group<'a>>, key: String, label: String, use_: Use<'a>| match groups
        .iter_mut()
        .find(|group| group.key == key)
    {
        Some(group) => group.uses.push(use_),
        None => groups.push(Group {
            key,
            label,
            uses: vec![use_],
        }),
    };
    struct Shot<'s> {
        src: &'s str,
        offset: f64,
        key: String,
        label: String,
    }
    let mut shots: Vec<Shot<'a>> = Vec::new();
    // instance key → (group key, label, time, layer)
    let mut instances: Vec<(String, String, String, f64, &'a Layer)> = Vec::new();
    for layer in layers {
        // The pieces of a clip in a hidden group are a program's source, not places of a shot.
        let video = layer.layer_type == LayerType::Video;
        if layer.layer_type == LayerType::Audio || (video && !shown_with_groups(layers, layer)) {
            continue;
        }
        let time = place_of(layers, layer);
        if let Some(moved) = layer
            .move_ref
            .as_ref()
            .filter(|moved| !moved.name.is_empty())
        {
            // A move's parts are one place per instance, at its earliest part.
            let key = format!("move:{}", moved.name);
            let instance = format!("{key}#{}", moved.instance);
            match instances.iter_mut().find(|entry| entry.0 == instance) {
                Some(entry) if entry.3 > time => {
                    entry.3 = time;
                    entry.4 = layer;
                }
                Some(_) => {}
                None => {
                    instances.push((instance, key, format!("move {}", moved.name), time, layer))
                }
            }
            continue;
        }
        let one = |layer| Use {
            time,
            layer,
            size: 1,
        };
        if layer.layer_type == LayerType::Video && !layer.src.is_empty() {
            let offset = if layer.media_offset.is_finite() {
                layer.media_offset
            } else {
                0.0
            };
            let at = match shots
                .iter()
                .position(|shot| shot.src == layer.src && (shot.offset - offset).abs() <= SAME_SHOT)
            {
                Some(at) => at,
                None => {
                    let name = if layer.name.is_empty() {
                        &layer.id
                    } else {
                        &layer.name
                    };
                    shots.push(Shot {
                        src: &layer.src,
                        offset,
                        key: format!("shot:{}", shots.len()),
                        label: format!("shot {name} (file {}s)", num(round(offset))),
                    });
                    shots.len() - 1
                }
            };
            let (key, label) = (shots[at].key.clone(), shots[at].label.clone());
            add(&mut groups, key, label, one(layer));
            continue;
        }
        if layer.parent_id.is_some() {
            continue;
        }
        if layer.layer_type == LayerType::Component {
            let id = layer.component_scene_id.clone().unwrap_or_default();
            let label = scenes
                .iter()
                .find(|item| item.id == id)
                .map_or_else(|| id.clone(), |source| source.name.clone());
            add(&mut groups, format!("component:{id}"), label, one(layer));
        } else if layer.layer_type == LayerType::Text && !layer.text.trim().is_empty() {
            let text = layer
                .text
                .trim()
                .to_lowercase()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let shown = if text.encode_utf16().count() > 24 {
                format!("{}…", text.chars().take(23).collect::<String>())
            } else {
                text.clone()
            };
            add(
                &mut groups,
                format!("text:{text}"),
                format!("\"{shown}\""),
                one(layer),
            );
        } else if layer.layer_type == LayerType::Image && !layer.src.is_empty() {
            // An image returns when its file does: two imports both named "image" are not one device.
            let base = name_base(&layer.name);
            let label = if base.is_empty() || base == "image" {
                "image".to_string()
            } else {
                format!("image {base}")
            };
            add(
                &mut groups,
                format!("image:{}", layer.src),
                label,
                one(layer),
            );
        } else {
            // A group counts once; the layers inside it are the device's size.
            let stem = name_stem(&layer.name);
            let kind = layer.layer_type.as_str();
            let size = if layer.layer_type == LayerType::Group {
                subtree(layers, layer).len().saturating_sub(1).max(1)
            } else {
                1
            };
            let label = if stem.is_empty() {
                kind.to_string()
            } else {
                stem.clone()
            };
            add(
                &mut groups,
                format!("{kind}:{stem}"),
                label,
                Use { time, layer, size },
            );
        }
    }
    for (_, key, label, time, layer) in instances {
        add(
            &mut groups,
            key,
            label,
            Use {
                time,
                layer,
                size: 1,
            },
        );
    }
    for group in &mut groups {
        group.uses.sort_by(|a, b| a.time.total_cmp(&b.time));
    }
    groups
}

/// Uses closer than SAME_PLACE are one place; its size is the layers they add up to.
fn places_of<'a>(uses: &[Use<'a>]) -> Vec<Use<'a>> {
    let mut places: Vec<Use<'a>> = Vec::new();
    for use_ in uses {
        match places.last_mut() {
            Some(last) if use_.time - last.time < SAME_PLACE => last.size += use_.size,
            _ => places.push(Use {
                time: use_.time,
                layer: use_.layer,
                size: use_.size,
            }),
        }
    }
    places
}

struct Device {
    key: String,
    label: String,
    places: Vec<f64>,
    layers: usize,
    changes: Vec<(&'static str, String, String)>,
}

fn paint_text(paint: &Paint) -> String {
    match paint {
        Paint::Solid(color) => color.clone(),
        Paint::Gradient(_) => "gradient".to_string(),
    }
}

/// What differs between a device's first and last layer: at most 2 of scaleX, scaleY, rotation,
/// opacity, fill, fontSize, width and height.
fn changes(first: &Layer, last: &Layer) -> Vec<(&'static str, String, String)> {
    let numbers = [
        ("scaleX", first.scale_x, last.scale_x),
        ("scaleY", first.scale_y, last.scale_y),
        ("rotation", first.rotation, last.rotation),
        ("opacity", first.opacity, last.opacity),
    ];
    let mut out: Vec<(&'static str, String, String)> = numbers
        .iter()
        .filter(|(_, a, b)| a != b)
        .map(|(key, a, b)| (*key, num(*a), num(*b)))
        .collect();
    if first.fill != last.fill {
        out.push(("fill", paint_text(&first.fill), paint_text(&last.fill)));
    }
    for (key, a, b) in [
        ("fontSize", first.font_size, last.font_size),
        ("width", first.width, last.width),
        ("height", first.height, last.height),
    ] {
        if a != b {
            out.push((key, num(a), num(b)));
        }
    }
    out.truncate(2);
    out
}

/// The devices that return, two or more places each, most places first.
fn returning_devices(scene: &Scene, scenes: &[Scene]) -> Vec<Device> {
    let mut devices = Vec::new();
    for group in group_uses(scene, scenes) {
        let places = places_of(&group.uses);
        if places.len() < 2 {
            continue;
        }
        let (first, last) = (places[0].layer, places[places.len() - 1].layer);
        devices.push(Device {
            key: group.key,
            label: group.label,
            places: places.iter().map(|place| round(place.time)).collect(),
            layers: places.iter().map(|place| place.size).max().unwrap_or(1),
            changes: changes(first, last),
        });
    }
    // A shot inside a returning group returns with it: listed once, as the group.
    let groups: Vec<Vec<f64>> = devices
        .iter()
        .filter(|device| !device.key.starts_with("shot:"))
        .map(|device| device.places.clone())
        .collect();
    devices.retain(|device| !device.key.starts_with("shot:") || !groups.contains(&device.places));
    devices.sort_by(|a, b| {
        b.places
            .len()
            .cmp(&a.places.len())
            .then_with(|| a.places[0].total_cmp(&b.places[0]))
    });
    devices
}

/// The labels shown in the first second that come back in the last frame (duration - 0.05 s).
fn open_and_close(scene: &Scene, scenes: &[Scene]) -> Vec<String> {
    let duration = scene.duration;
    let end = (duration - 0.05).max(0.0);
    let visible_at_end = |layer: &Layer| {
        let flat = kino_anim::flatten_animations(&layer.animations, false).unwrap_or_default();
        if !kino_anim::visible_by_operations(&flat, end) {
            return false;
        }
        if !kino_anim::has_media_play(layer) {
            return true;
        }
        kino_anim::media_playback_range(layer, duration)
            .is_some_and(|range| range.start <= end && end < range.end)
    };
    group_uses(scene, scenes)
        .into_iter()
        .filter(|group| {
            let first = group.uses[0].time;
            first < 1.0
                && group
                    .uses
                    .iter()
                    .any(|use_| use_.time - first >= SAME_PLACE && visible_at_end(use_.layer))
        })
        .map(|group| group.label)
        .collect()
}

fn returns_line(devices: &[Device], share: &[String], limit: usize) -> String {
    let times = |places: &[f64]| {
        let shown: Vec<String> = places.iter().take(SHOWN_PLACES).map(|t| num(*t)).collect();
        if places.len() > SHOWN_PLACES {
            format!("{} … ({} places)", shown.join(" "), places.len())
        } else {
            format!("{} ×{}", shown.join(" "), places.len())
        }
    };
    let listed: Vec<String> = devices
        .iter()
        .take(limit)
        .map(|device| {
            let layers = if device.layers > 1 {
                format!(" ({} layers)", device.layers)
            } else {
                String::new()
            };
            let changes = if device.changes.is_empty() {
                String::new()
            } else {
                let parts: Vec<String> = device
                    .changes
                    .iter()
                    .map(|(key, first, last)| format!("{key} {first} to {last}"))
                    .collect();
                format!(" ({})", parts.join(", "))
            };
            format!(
                "{}{layers} at {}{changes}",
                device.label,
                times(&device.places)
            )
        })
        .collect();
    let rest = devices.get(limit..).unwrap_or_default();
    let more = if rest.is_empty() {
        String::new()
    } else {
        let named: Vec<String> = rest
            .iter()
            .take(8)
            .map(|device| format!("{} ×{}", device.label, device.places.len()))
            .collect();
        format!(
            " · +{} more ({}{})",
            rest.len(),
            named.join(", "),
            if rest.len() > 8 { ", ..." } else { "" }
        )
    };
    let head = if listed.is_empty() {
        "no made layer, word, move or shot is shown twice".to_string()
    } else {
        format!("{}{more}", listed.join(" · "))
    };
    format!(
        "returns: {head} · first 1 s and last frame share: {}",
        if share.is_empty() {
            "nothing".to_string()
        } else {
            share.join(", ")
        }
    )
}

/// The line for a saved scene, as check prints it. `scenes` (the document's) names component
/// instances.
pub(crate) fn scene_returns_line(scene: &Scene, scenes: &[Scene]) -> String {
    returns_line(
        &returning_devices(scene, scenes),
        &open_and_close(scene, scenes),
        4,
    )
}

/// The line with `likeness` (0 to 1, the share of two small frames' pixels that match) beside the
/// share: the layers can share while the pictures differ, or the pictures match with nothing
/// shared.
pub(crate) fn with_likeness(line: String, likeness: Option<f64>) -> String {
    match likeness.filter(|value| value.is_finite()) {
        Some(value) => format!(
            "{line} \u{b7} first and last picture alike: {} (1 is the same picture)",
            num(value)
        ),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lose_copy_and_number() {
        assert_eq!(name_base("Ring copy 2"), "ring");
        assert_eq!(name_base("Ring copy copy"), "ring");
        assert_eq!(name_base("Dot 3"), "dot");
        assert_eq!(name_base("Plain"), "plain");
        assert_eq!(name_stem("tread-1"), "tread");
        assert_eq!(name_stem("tread4"), "tread");
        assert_eq!(name_stem("x1"), "x1");
        assert_eq!(name_stem("12"), "12");
    }

    #[test]
    fn a_word_shown_twice_returns_with_what_changed() {
        let mut scene = kino_schema::create_document().scenes.remove(0);
        scene.duration = 4.0;
        for (start, scale) in [(0.0, 1.0), (2.0, 1.5)] {
            let mut word = kino_schema::create_layer(LayerType::Text);
            word.text = "Go  Big".to_string();
            word.scale_x = scale;
            word.animations = vec![
                serde_json::from_value(serde_json::json!({ "id": format!("show{start}"), "name": "Show", "kind": "show", "start": start }))
                    .expect("show"),
            ];
            scene.layers.push(word);
        }
        assert_eq!(
            scene_returns_line(&scene, &[]),
            "returns: \"go big\" at 0 2 ×2 (scaleX 1 to 1.5) · first 1 s and last frame share: \"go big\""
        );
    }
}
