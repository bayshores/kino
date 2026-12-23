//! Crossing two programs, and changing one. Both work on the code as it is now, edited or not:
//! functions with the same name and the same shape in both programs can trade places.

use super::{Dice, Form, Grown, MAX_SETTINGS, Wish, assemble, grow, number, words};
use crate::assemble::strip_comments;
use crate::header::{ParamKind, read_header};

/// How many different crossings are tried before giving up.
const TRIES: usize = 8;
const ENTRIES: [&str; 6] = ["paint", "step", "step2", "scatter", "fly", "bend"];

/// One function or constant with the comments above it.
#[derive(Clone)]
struct Item {
    name: String,
    /// Its types without its argument names, so versions with other names still match.
    shape: String,
    text: String,
}

#[derive(Clone)]
struct Setting {
    name: String,
    line: String,
}

#[derive(Clone)]
struct Parts {
    heads: Vec<String>,
    settings: Vec<Setting>,
    items: Vec<Item>,
}

fn shape(text: &str) -> String {
    let bare = strip_comments(text);
    let head = bare.split('{').next().unwrap_or_default();
    let mut out = String::new();
    for part in head.split([',', '(']).skip(1) {
        out.push_str(part.split_once(':').map_or(part, |(_, ty)| ty).trim());
        out.push(',');
    }
    out.split_whitespace().collect()
}

fn read_parts(code: &str) -> Parts {
    let bare = strip_comments(code);
    let mut parts = Parts {
        heads: Vec::new(),
        settings: Vec::new(),
        items: Vec::new(),
    };
    let mut open: Vec<&str> = Vec::new();
    let (mut depth, mut inside) = (0_i32, false);
    for (raw, clean) in code.lines().zip(bare.lines()) {
        let text = raw.trim();
        if !inside {
            if let Some(head) = text.strip_prefix("//!") {
                let mut head_words = head.split_whitespace();
                if head_words.next() == Some("param") {
                    parts.settings.push(Setting {
                        name: head_words.next().unwrap_or_default().to_string(),
                        line: text.to_string(),
                    });
                } else {
                    parts.heads.push(text.to_string());
                }
                open.clear();
                continue;
            }
            if text.is_empty() {
                open.clear();
                continue;
            }
            inside = !clean.trim().is_empty();
        }
        open.push(raw);
        for c in clean.chars() {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
        }
        let ends = clean.trim_end();
        if inside && depth <= 0 && (ends.ends_with('}') || ends.ends_with(';')) {
            let text = open.join("\n");
            let own = strip_comments(&text);
            let name = words(&own).get(1).map_or("", |(w, _)| *w).to_string();
            parts.items.push(Item {
                shape: shape(&text),
                name,
                text,
            });
            open.clear();
            (depth, inside) = (0, false);
        }
    }
    parts
}

fn rename(text: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut at = 0;
    for (word, _) in words(text) {
        // `words` gives slices of `text`, so the distance between them is the place in it.
        let start = word.as_ptr() as usize - text.as_ptr() as usize;
        if word == from {
            out.push_str(&text[at..start]);
            out.push_str(to);
            at = start + word.len();
        }
    }
    out.push_str(&text[at..]);
    out
}

fn rename_all(parts: &mut Parts, from: &str, to: &str) {
    for item in &mut parts.items {
        item.text = rename(&item.text, from, to);
        if item.name == from {
            item.name = to.to_string();
        }
    }
    for setting in &mut parts.settings {
        if setting.name == from {
            setting.name = to.to_string();
            setting.line = rename(&setting.line, from, to);
        }
    }
}

/// A setting's line as a fixed value in the code.
fn fixed(line: &str) -> Option<String> {
    let header = read_header(line).ok()?;
    let param = header.params.first()?;
    Some(match param.kind {
        ParamKind::Number { default, .. } => {
            format!("const {}: f32 = {};", param.name, number(default))
        }
        ParamKind::Color {
            default: [r, g, b, a],
        } => format!(
            "const {}: vec4f = vec4f({r:.3}, {g:.3}, {b:.3}, {a:.3});",
            param.name
        ),
    })
}

/// `a` with the functions called `taken` as `b` has them, and all that those need.
fn graft(a: &Parts, b: &Parts, taken: &[&str]) -> Option<Grown> {
    let mut b = b.clone();
    let names: Vec<String> = a
        .items
        .iter()
        .map(|i| i.name.clone())
        .chain(a.settings.iter().map(|s| s.name.clone()))
        .collect();
    // A name both use for different things gets another one on its way in.
    let clashing: Vec<String> = b
        .settings
        .iter()
        .map(|s| s.name.clone())
        .chain(b.items.iter().filter_map(|item| {
            let same = a
                .items
                .iter()
                .any(|i| i.name == item.name && i.shape == item.shape);
            (!same).then(|| item.name.clone())
        }))
        .filter(|name| names.contains(name))
        .collect();
    for name in clashing {
        let free = (2..)
            .map(|n| format!("{name}{n}"))
            .find(|n| !names.contains(n) && b.items.iter().all(|i| i.name != *n))?;
        rename_all(&mut b, &name, &free);
    }

    let find = |name: &str, first: &Parts, second: &Parts| {
        let of = |p: &Parts| p.items.iter().find(|i| i.name == name).cloned();
        of(first).or_else(|| of(second))
    };
    let mut code: Vec<Item> = a
        .items
        .iter()
        .filter(|i| ENTRIES.contains(&i.name.as_str()))
        .cloned()
        .collect();
    let mut settings: Vec<Setting> = Vec::new();
    let mut next = 0;
    // Follow every name from the drawing functions on, so nothing unused is carried along.
    while next < code.len() {
        let text = strip_comments(&code[next].text);
        for (word, _) in words(&text) {
            if code.iter().any(|i| i.name == word) {
                continue;
            }
            let from_b = taken.contains(&word);
            let found = if from_b {
                find(word, &b, a)
            } else {
                find(word, a, &b)
            };
            code.extend(found);
            let mut both = a.settings.iter().chain(&b.settings);
            if let Some(setting) = both.find(|s| s.name == word)
                && settings.iter().all(|s| s.name != word)
            {
                settings.push(setting.clone());
            }
        }
        next += 1;
    }
    let mut texts: Vec<String> = code.into_iter().map(|i| i.text).collect();
    for extra in settings.drain(MAX_SETTINGS.min(settings.len())..) {
        texts.push(fixed(&extra.line)?);
    }
    let all = texts.join("\n");
    let mut heads = a.heads.clone();
    for head in &b.heads {
        let is_new_input = head.contains("input") && !heads.contains(head);
        let name = head.split_whitespace().last().unwrap_or_default();
        if is_new_input && all.contains(name) {
            heads.push(head.clone());
        }
    }
    heads.extend(settings.into_iter().map(|s| s.line));
    let grown = assemble(&heads, &texts);
    crate::compile(&grown.code).ok().map(|_| grown)
}

/// Names of the functions both have in the same shape and in different versions.
fn trades<'a>(a: &'a Parts, b: &Parts) -> Vec<&'a str> {
    let bare = |text: &str| strip_comments(text).split_whitespace().collect::<String>();
    a.items
        .iter()
        .filter(|i| !ENTRIES.contains(&i.name.as_str()))
        .filter(|i| {
            b.items
                .iter()
                .any(|o| o.name == i.name && o.shape == i.shape && bare(&o.text) != bare(&i.text))
        })
        .map(|i| i.name.as_str())
        .collect()
}

fn cross(a: &Parts, b: &Parts, dice: &mut Dice, only_one: bool) -> Option<Grown> {
    let can = trades(a, b);
    if can.is_empty() {
        return None;
    }
    for _ in 0..TRIES {
        let sure = dice.index(can.len());
        let taken: Vec<&str> = can
            .iter()
            .enumerate()
            .filter(|(i, _)| *i == sure || (!only_one && dice.unit() < 0.5))
            .map(|(_, name)| *name)
            .collect();
        if let Some(grown) = graft(a, b, &taken) {
            return Some(grown);
        }
    }
    None
}

/// Crosses two programs: what happens to the layer comes from `a`, and some of its parts
/// (pattern, timing, material, color, force) come from `b`. Hand-edited programs work too, as
/// long as both still have a function of the same name and shape; `None` when they do not.
pub fn breed(a: &str, b: &str, seed: u64) -> Option<Grown> {
    cross(&read_parts(a), &read_parts(b), &mut Dice(seed), false)
}

/// Moves a number setting's start by up to a sixth of its range.
fn nudge(line: &str, dice: &mut Dice) -> String {
    let moved = || {
        let header = read_header(line).ok()?;
        let ParamKind::Number { min, max, default } = header.params.first()?.kind else {
            return None;
        };
        // A whole number may be a count, which has to stay one.
        if default.fract() == 0.0 {
            return None;
        }
        let to = (default + (max - min) * dice.between(-1.0, 1.0) / 6.0).clamp(min, max);
        // The rounded text has to stay inside the range it was clamped to.
        let to = number(to);
        let value: f64 = to.parse().ok()?;
        let (left, _) = line.split_once('=')?;
        (value >= min && value <= max).then(|| format!("{}= {to}", left))
    };
    let mut moved = moved;
    moved().unwrap_or_else(|| line.to_string())
}

/// Changes one part of a program (its pattern, timing, material, color or force) for a newly
/// grown one and moves its settings a little. `None` when the code no longer has such a part.
pub fn mutate(code: &str, seed: u64) -> Option<Grown> {
    let mut parts = read_parts(code);
    let has = |name: &str| parts.items.iter().any(|i| i.name == name);
    let form = if has("scatter") || has("fly") {
        Form::Scatter
    } else if has("bend") {
        Form::Bend
    } else if has("step") {
        Form::Step
    } else {
        Form::Paint
    };
    let wish = Wish {
        form: Some(form),
        input: parts.heads.iter().any(|h| h == "//! input other"),
        music: crate::compile(code).ok()?.header.hears(),
        ..Wish::default()
    };
    let mut dice = Dice(seed);
    for setting in &mut parts.settings {
        setting.line = nudge(&setting.line, &mut dice);
    }
    (0..TRIES).find_map(|_| {
        let fresh = grow(dice.next(), &wish);
        cross(&parts, &read_parts(&fresh.code), &mut dice, true)
    })
}
