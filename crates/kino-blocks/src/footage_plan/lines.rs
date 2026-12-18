//! Which spoken lines of the clips stay heard (`engine/footage/lines.js`): up to one per
//! LINE_EVERY seconds by default, ranked so a short clear or repeated line can win.

use super::cuts::js_space;
use super::moments::M;
use super::{jmax, order};
use std::collections::{HashMap, HashSet};

pub const LINE_EVERY: f64 = 6.0;
pub const LINE_BAR: f64 = 60.0;
const SHORT: f64 = 15.0;
const REPEAT: f64 = 15.0;
const LOUD: f64 = 5.0;
const MESSAGE: f64 = 10.0;
const MESSAGE_MOST: f64 = 30.0;
const STOP: &[&str] = &[
    "the", "and", "you", "are", "for", "was", "this", "that", "with", "have", "not", "but", "what",
    "all", "can", "her", "his", "him", "she", "they", "them", "out", "just", "get", "got", "its",
    "it's", "i'm",
];

/// `\p{L}` or `\p{N}`.
fn letter_or_number(c: char) -> bool {
    c.is_alphabetic() || c.is_numeric()
}

/// `key(text)`: lowercase letters and numbers only.
fn key(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|&c| letter_or_number(c))
        .collect()
}

/// `tokens(text)`: runs of letters, numbers and apostrophes, apostrophes dropped.
fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !(letter_or_number(c) || c == '\''))
        .filter(|run| !run.is_empty())
        .map(|run| run.replace('\'', ""))
        .collect()
}

/// `namesLine(moment, text)`.
pub fn names_line(moment_text: &str, text: &str) -> bool {
    let wanted = key(text);
    let said = key(moment_text);
    let (wanted_len, said_len) = (wanted.encode_utf16().count(), said.encode_utf16().count());
    wanted_len >= 2 && (said.contains(&wanted) || (wanted.contains(&said) && said_len >= 4))
}

/// One ranked line: its moment, line score and why.
#[derive(Debug, Clone)]
pub struct Ranked {
    pub moment: M,
    pub score: f64,
    pub why: Vec<String>,
}

fn text_of(moment: &M) -> &str {
    moment.text.as_deref().unwrap_or("")
}

/// `rankLines(moments, {all, message})`.
pub fn rank_lines(moments: &[M], all: &[M], message: &str) -> Vec<Ranked> {
    let asked: HashSet<String> = tokens(message)
        .into_iter()
        .filter(|t| t.encode_utf16().count() >= 3 && !STOP.contains(&t.as_str()))
        .collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for moment in all {
        *counts.entry(key(text_of(moment))).or_insert(0) += 1;
    }
    let mut ranked: Vec<Ranked> = moments
        .iter()
        .map(|moment| {
            let words = moment.words.as_deref().unwrap_or(&[]);
            let own = tokens(text_of(moment));
            let mut why = Vec::new();
            let mut score = moment.score;
            if words.len() >= 2
                && words.len() <= 3
                && words
                    .iter()
                    .all(|w| !w.unclear && w.p.unwrap_or(1.0) >= 0.6)
            {
                score += SHORT;
                why.push("short and clear".to_string());
            }
            let unique: Vec<&String> = {
                let mut seen = HashSet::new();
                own.iter().filter(|t| seen.insert(t.as_str())).collect()
            };
            if counts.get(&key(text_of(moment))).copied().unwrap_or(0) > 1
                || unique.len() < own.len()
            {
                score += REPEAT;
                why.push("repeated".to_string());
            }
            if text_of(moment).contains('!') {
                score += LOUD;
                why.push("exclaimed".to_string());
            }
            let shared = unique.iter().filter(|t| asked.contains(t.as_str())).count();
            if shared > 0 {
                score += MESSAGE_MOST.min(shared as f64 * MESSAGE);
                why.push(format!("{shared} of your words"));
            }
            Ranked {
                moment: M::clone(moment),
                score,
                why,
            }
        })
        .collect();
    ranked.sort_by(|a, b| {
        let diff = b.score - a.score;
        order(if diff != 0.0 && !diff.is_nan() {
            diff
        } else {
            a.moment.in_ - b.moment.in_
        })
    });
    ranked
}

/// The text left after `/\[[^\]]*\]|\([^)]*\)|\S*[*()[\]]\S*/g` is taken out.
fn without_tags(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let special = |c: char| matches!(c, '*' | '(' | ')' | '[' | ']');
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        let here = chars[index];
        if here == '['
            && let Some(close) = chars[index + 1..].iter().position(|&c| c == ']')
        {
            index += close + 2;
            continue;
        }
        if here == '('
            && let Some(close) = chars[index + 1..].iter().position(|&c| c == ')')
        {
            index += close + 2;
            continue;
        }
        let mut end = index;
        while end < chars.len() && !js_space(chars[end]) {
            end += 1;
        }
        if chars[index..end].iter().any(|&c| special(c)) {
            index = end;
            continue;
        }
        out.push(here);
        index += 1;
    }
    out
}

fn said(text: &str) -> bool {
    without_tags(text).chars().any(char::is_alphabetic)
}

/// compose's `lines` option.
#[derive(Debug, Clone, PartialEq)]
pub enum LinesOption {
    Default,
    Count(f64),
    List(Vec<String>),
    Off,
}

pub struct Picked {
    pub chosen: Vec<Ranked>,
    pub left: Vec<Ranked>,
    pub missing: Vec<String>,
}

/// `pickLines(candidates, {option, duration, opening, budget, all, message, least})`.
#[allow(clippy::too_many_arguments)]
pub fn pick_lines(
    candidates: &[M],
    option: &LinesOption,
    duration: f64,
    opening_speech: bool,
    budget: f64,
    all: &[M],
    message: &str,
    least: usize,
) -> Picked {
    let kept: Vec<M> = candidates
        .iter()
        .filter(|m| said(m.text.as_deref().unwrap_or("undefined")))
        .cloned()
        .collect();
    let ranked = rank_lines(&kept, all, message);
    if *option == LinesOption::Off {
        return Picked {
            chosen: Vec::new(),
            left: ranked,
            missing: Vec::new(),
        };
    }
    let count = match option {
        LinesOption::List(list) => list.len() as f64,
        LinesOption::Count(count) if count.fract() == 0.0 && count.is_finite() => *count,
        _ => jmax(jmax(1.0, (duration / LINE_EVERY).floor()), least as f64),
    };
    let room = jmax(0.0, count - if opening_speech { 1.0 } else { 0.0 });
    let mut chosen: Vec<usize> = Vec::new();
    let mut missing = Vec::new();
    let mut spoken = 0.0;
    let mut take = |index: usize, chosen: &mut Vec<usize>| -> bool {
        let moment = &ranked[index].moment;
        let length = moment.out - moment.in_;
        if chosen.contains(&index) || spoken + length > budget {
            return false;
        }
        chosen.push(index);
        spoken += length;
        true
    };
    if let LinesOption::List(list) = option {
        for text in list {
            let entry = ranked
                .iter()
                .position(|item| names_line(text_of(&item.moment), text));
            if !entry.is_some_and(|index| take(index, &mut chosen)) {
                missing.push(text.clone());
            }
        }
    } else {
        for (index, entry) in ranked.iter().enumerate() {
            if chosen.len() as f64 >= room {
                break;
            }
            if entry.score >= LINE_BAR {
                take(index, &mut chosen);
            }
        }
    }
    let left = (0..ranked.len())
        .filter(|i| !chosen.contains(i))
        .map(|i| ranked[i].clone())
        .collect();
    Picked {
        chosen: chosen.iter().map(|&i| ranked[i].clone()).collect(),
        left,
        missing,
    }
}
