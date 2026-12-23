//! Programs nobody typed: `grow` writes a whole program from a grammar, `breed` crosses two and
//! `mutate` changes one.
//!
//! The grammar is the text files in `grow/`. A block starts with `//# slot tags | label` and holds
//! WGSL. A program is one `body` block (what happens to the layer) plus one block for every slot
//! the code calls (`pattern`, `when`, `tint`, `finish`, `piece`, ...). Because each slot is a
//! function with one fixed shape, any version of it fits any body. Inside a block:
//!
//! - `[[field]]`: another block of that slot, written in place (this nests)
//! - `[[a|b|c]]`: one of these texts
//! - `[[3..8]]`, `[[3..8 whole]]`: a number, written into the code
//! - `[[push 0.1..0.4 of 0..2]]`: a setting an agent can turn, starting between 0.1 and 0.4;
//!   `push!` makes its start follow the wish's energy; `[[push]]` later on is the same setting
//! - `[[dir]]`, `[[spot]]`: a direction, a place near the middle; `[[ink]]`, `[[shade]]`: a color
//! - `[[gently]]`: less of it when text must stay readable
//! - `$parts` in a comment: the labels of what was written in place
//!
//! Tags: `calm` keeps text readable, `deep` nests, `rough` jumps between neighbors (kept off
//! bent surfaces, it would tear them), `input`, `music` and `colors` need those.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

mod cross;

pub use cross::{breed, mutate};

/// The most settings a grown program has. Further numbers are written into the code.
const MAX_SETTINGS: usize = 6;
/// How deep a pattern nests in a pattern.
const MAX_DEPTH: u32 = 2;

/// Which of the four forms a program has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Paint,
    Step,
    Scatter,
    Bend,
}

/// What the grown program should be like.
#[derive(Debug, Clone, PartialEq)]
pub struct Wish {
    /// Any form when left out.
    pub form: Option<Form>,
    /// 0 is quiet, 1 is wild. The same seed keeps its idea at every energy.
    pub energy: f64,
    /// Only ideas that keep letters legible, and gentler ones.
    pub readable: bool,
    /// Colors to use (`#e23b1e` as 0..1 RGBA). None: the layer's own, or one matching ink.
    pub colors: Vec<[f32; 4]>,
    /// Another layer can be read: the program then declares `//! input other`.
    pub input: bool,
    /// Music plays: the program then moves with it.
    pub music: bool,
}

impl Default for Wish {
    fn default() -> Self {
        Self {
            form: None,
            energy: 0.5,
            readable: false,
            colors: Vec::new(),
            input: false,
            music: false,
        }
    }
}

/// A grown program and one sentence about what it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grown {
    pub code: String,
    pub story: String,
}

struct Block {
    slot: &'static str,
    tags: Vec<&'static str>,
    label: &'static str,
    text: String,
    /// Its `//!` lines.
    heads: Vec<&'static str>,
}

impl Block {
    fn has(&self, tag: &str) -> bool {
        self.tags.contains(&tag)
    }
}

struct Grammar {
    shared: Vec<Block>,
    forms: [(Form, Vec<Block>); 4],
}

static GRAMMAR: LazyLock<Grammar> = LazyLock::new(|| Grammar {
    shared: read_blocks(include_str!("grow/shared.txt")),
    forms: [
        (Form::Paint, read_blocks(include_str!("grow/paint.txt"))),
        (Form::Step, read_blocks(include_str!("grow/step.txt"))),
        (Form::Scatter, read_blocks(include_str!("grow/scatter.txt"))),
        (Form::Bend, read_blocks(include_str!("grow/bend.txt"))),
    ],
});

fn read_blocks(text: &'static str) -> Vec<Block> {
    text.split("//# ")
        .skip(1)
        .map(|block| {
            let (first, rest) = block.split_once('\n').unwrap_or((block, ""));
            let (names, label) = first.split_once('|').unwrap_or((first, ""));
            let mut words = names.split_whitespace();
            let own = rest.lines().take_while(|l| !l.starts_with("== "));
            let (heads, code): (Vec<&str>, Vec<&str>) = own.partition(|l| l.starts_with("//!"));
            Block {
                slot: words.next().unwrap_or_default(),
                tags: words.collect(),
                label: label.trim(),
                text: code.join("\n").trim().to_string(),
                heads,
            }
        })
        .collect()
}

/// The words of `code`, each with whether a `(` follows it.
fn words(code: &str) -> Vec<(&str, bool)> {
    let bytes = code.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if !(bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
        out.push((&code[start..i], bytes.get(i) == Some(&b'(')));
    }
    out
}

/// A small seeded random source: the same seed grows the same program on every machine.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1_u64 << 53) as f64
    }

    fn between(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.unit()
    }

    fn index(&mut self, len: usize) -> usize {
        (self.next() % len.max(1) as u64) as usize
    }
}

/// A number as WGSL and as short as it stays useful.
fn number(value: f64) -> String {
    let digits = match value.abs() {
        v if v >= 10.0 => 1,
        v if v >= 1.0 => 2,
        v if v >= 0.1 => 3,
        _ => 4,
    };
    let mut text = format!("{value:.digits$}");
    while text.ends_with('0') && !text.ends_with(".0") {
        text.pop();
    }
    if text.starts_with("-0.0") && text.parse() == Ok(0.0) {
        text.remove(0);
    }
    text
}

fn hex(color: [f32; 4]) -> String {
    let mut out = "#".to_string();
    for part in &color[..3] {
        let _ = write!(out, "{:02x}", (part.clamp(0.0, 1.0) * 255.0).round() as u8);
    }
    out
}

/// A color of even lightness for its hue (degrees), as the prelude's `oklch`.
fn oklch(l: f64, c: f64, hue: f64) -> [f32; 4] {
    let (b, a) = hue.to_radians().sin_cos();
    let (a, b) = (a * c, b * c);
    let x = (l + 0.396_337_8 * a + 0.215_803_76 * b).powi(3);
    let y = (l - 0.105_561_35 * a - 0.063_854_17 * b).powi(3);
    let z = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    let curve = |v: f64| {
        let v = v.clamp(0.0, 1.0);
        (if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }) as f32
    };
    [
        curve(4.076_741_7 * x - 3.307_711_6 * y + 0.230_969_93 * z),
        curve(-1.268_438 * x + 2.609_757_4 * y - 0.341_319_4 * z),
        curve(-0.004_196_086 * x - 0.703_418_6 * y + 1.707_614_7 * z),
        1.0,
    ]
}

fn span(text: &str) -> Option<(f64, f64)> {
    let (a, b) = text.split_once("..")?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

struct Grower<'w> {
    dice: Dice,
    wish: &'w Wish,
    form: Form,
    own: &'static [Block],
    /// Which material and color rule are next, so neighboring seeds never share one.
    turn: u64,
    /// `//!` lines, settings apart.
    heads: Vec<String>,
    settings: Vec<String>,
    /// What `[[name]]` stands for once a setting, number or color has that name.
    named: BTreeMap<String, String>,
    /// Labels of blocks written in place: what it is first, how it is changed second.
    labels: Vec<(bool, String)>,
    code: Vec<String>,
    /// Names the code defines so far.
    done: Vec<String>,
}

impl Grower<'_> {
    /// A setting called `name`, or `text` itself once the program has enough of them.
    fn setting(&mut self, name: &str, range: &str, default: &str, text: String) -> String {
        let taken = |line: &String| line.split_whitespace().nth(2) == Some(name);
        if self.settings.len() >= MAX_SETTINGS || self.settings.iter().any(taken) {
            return text;
        }
        self.settings
            .push(format!("//! param {name} {range} = {default}"));
        name.to_string()
    }

    /// `[[push! 0.1..0.4 whole of 0..2]]`
    fn number(&mut self, rule: &str) -> String {
        let (start, range) = rule.split_once(" of ").unwrap_or((rule, ""));
        let mut name = None;
        let mut bounds = (0.0, 1.0);
        let mut whole = false;
        for word in start.split_whitespace() {
            if let Some(found) = span(word) {
                bounds = found;
            } else if word == "whole" {
                whole = true;
            } else {
                name = Some(word);
            }
        }
        let (lo, hi) = bounds;
        let roll = self.dice.unit();
        let driven = name.is_some_and(|n| n.ends_with('!'));
        let mut value = if driven {
            let energy = if self.wish.energy.is_finite() {
                self.wish.energy.clamp(0.0, 1.0)
            } else {
                0.5
            };
            let gentle = if self.wish.readable { 0.6 } else { 1.0 };
            (lo + (hi - lo) * (0.12 + 0.7 * energy + 0.18 * roll)) * gentle
        } else {
            lo + (hi - lo) * roll
        };
        if whole {
            value = value.round();
        }
        let text = number(value);
        let Some(name) = name.map(|n| n.trim_end_matches('!')) else {
            return text;
        };
        let (from, to) = span(range).unwrap_or((lo.min(lo * 0.4), hi.max(hi * 1.6)));
        let range = format!("{}..{}", number(from), number(to));
        let out = self.setting(name, &range, &text, text.clone());
        self.named.insert(name.to_string(), out.clone());
        out
    }

    fn color(&mut self, name: &str) -> String {
        if let Some(known) = self.named.get(name) {
            return known.clone();
        }
        let given = &self.wish.colors;
        let first = (self.dice.0 % given.len().max(1) as u64) as usize;
        let color = match (name, given.len()) {
            // Hues between blue and magenta are left out: that is the look every tool makes.
            ("ink", 0) => {
                let hue = self.dice.between(-20.0, 215.0);
                let light = self.dice.between(0.55, 0.8);
                oklch(light, self.dice.between(0.09, 0.17), hue)
            }
            ("ink", _) => given[first],
            ("shade", 0) => {
                let hue = self.dice.between(-20.0, 250.0);
                oklch(self.dice.between(0.2, 0.32), 0.05, hue)
            }
            (_, 1) => given[0].map(|part| part * 0.3),
            (_, len) => given[(first + 1) % len],
        };
        let flat = format!(
            "vec4f({}, {}, {}, 1.0)",
            number(f64::from(color[0])),
            number(f64::from(color[1])),
            number(f64::from(color[2]))
        );
        let out = self.setting(name, "color", &hex(color), flat);
        self.named.insert(name.to_string(), out.clone());
        out
    }

    /// Whether the wish allows this block.
    fn fits(&self, block: &Block, depth: u32) -> bool {
        // `pixel` and `when` have a version of their own for inputs and music; it is then a must.
        let must = |tag: &str, wished: bool, slot: &str| {
            let tagged = block.has(tag);
            (wished || !tagged) && (block.slot != slot || tagged == wished)
        };
        must("input", self.wish.input, "pixel")
            && must("music", self.wish.music, "when")
            && (self.wish.colors.is_empty() || block.slot != "tint" || block.has("colors"))
            && (!self.wish.readable || block.slot != "body" || block.has("calm"))
            && (!block.has("deep") || depth < MAX_DEPTH)
            && (!block.has("rough") || self.form != Form::Bend)
    }

    fn pick(&mut self, slot: &str, depth: u32) -> Option<&'static Block> {
        let all: Vec<&'static Block> = self
            .own
            .iter()
            .chain(&GRAMMAR.shared)
            .filter(|b| b.slot == slot && self.fits(b, depth))
            .collect();
        let at = match slot {
            "finish" | "tint" => (self.turn % all.len().max(1) as u64) as usize,
            _ => self.dice.index(all.len()),
        };
        all.get(at).copied()
    }

    /// Writes a block's text with every `[[...]]` replaced.
    fn fill(&mut self, text: &str, depth: u32) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(open) = rest.find("[[") {
            out.push_str(&rest[..open]);
            let inner = &rest[open + 2..];
            let Some(close) = inner.find("]]") else {
                break;
            };
            let written = self.rule(&inner[..close], depth);
            out.push_str(&written);
            rest = &inner[close + 2..];
        }
        out.push_str(rest);
        out
    }

    fn rule(&mut self, rule: &str, depth: u32) -> String {
        if rule.contains('|') {
            let choices: Vec<&str> = rule.split('|').collect();
            let choice = choices[self.dice.index(choices.len())];
            return if span(choice).is_some() {
                self.number(choice)
            } else {
                choice.to_string()
            };
        }
        if rule.contains("..") {
            return self.number(rule);
        }
        match rule {
            "dir" => {
                let (s, c) = self.dice.between(0.0, std::f64::consts::TAU).sin_cos();
                return format!("vec2f({}, {})", number(c), number(s));
            }
            "spot" => {
                let (x, y) = (self.dice.between(-0.6, 0.6), self.dice.between(-0.3, 0.3));
                return format!("vec2f({}, {})", number(x), number(y));
            }
            "ink" | "shade" => return self.color(rule),
            // Dots that go all the way take the letters with them.
            "gently" => return if self.wish.readable { " * 0.3" } else { "" }.to_string(),
            _ => {}
        }
        if let Some(known) = self.named.get(rule) {
            return known.clone();
        }
        let Some(block) = self.pick(rule, depth) else {
            return String::new();
        };
        let before = std::mem::take(&mut self.labels);
        let written = self.fill(&block.text, depth + 1);
        let inner = std::mem::replace(&mut self.labels, before);
        if !block.label.is_empty() {
            let label = block.label.replace("$parts", &join(&inner, " and "));
            self.labels.push((matches!(rule, "fold" | "late"), label));
        }
        written
    }

    /// Adds one block of functions to the program.
    fn write(&mut self, block: &'static Block) {
        self.labels.clear();
        // The comment holds `$parts` until everything it names is written.
        for head in &block.heads {
            let line = self.fill(head, 0);
            let into = if line.starts_with("//! param") {
                &mut self.settings
            } else {
                &mut self.heads
            };
            if !into.contains(&line) {
                into.push(line);
            }
        }
        let text = self.fill(&block.text, 0);
        let text = text.replace("$parts", &join(&self.labels, ", "));
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim_end)
            .filter(|l| !l.is_empty())
            .collect();
        for line in &lines {
            if let Some(rest) = line.strip_prefix("fn ") {
                self.done
                    .push(rest.split('(').next().unwrap_or_default().to_string());
            }
        }
        self.code.push(lines.join("\n"));
    }

    /// A function the program calls and nobody has written yet, as its slot and tags.
    fn missing(&self) -> Option<&'static str> {
        // Colors and timing go first, so their settings are among the six that are kept.
        const FIRST: [&str; 3] = ["tint", "when", "piece"];
        let mut wanted: Vec<&'static str> = Vec::new();
        for text in &self.code {
            for (word, called) in words(&crate::assemble::strip_comments(text)) {
                if !called || self.done.iter().any(|d| d == word) {
                    continue;
                }
                let found = GRAMMAR.shared.iter().chain(self.own).find_map(|b| {
                    if b.slot == "help" {
                        b.tags.first().filter(|name| **name == word).copied()
                    } else {
                        (b.slot == word).then_some(b.slot)
                    }
                });
                wanted.extend(found);
            }
        }
        FIRST
            .iter()
            .find(|f| wanted.contains(f))
            .copied()
            .or_else(|| wanted.first().copied())
    }

    fn finish(mut self, body: &'static Block) -> Grown {
        self.write(body);
        if let Some(main) = self.own.iter().find(|b| b.slot == "main") {
            self.write(main);
        }
        while let Some(name) = self.missing() {
            let helper = GRAMMAR
                .shared
                .iter()
                .find(|b| b.slot == "help" && b.has(name));
            let Some(block) = helper.or_else(|| self.pick(name, 0)) else {
                break;
            };
            self.write(block);
        }
        let mut heads = self.heads;
        heads.extend(self.settings);
        assemble(&heads, &self.code)
    }
}

/// Labels in reading order: what it is, then how it is changed.
fn join(labels: &[(bool, String)], between: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for second in [false, true] {
        for (late, label) in labels {
            if *late == second && !parts.contains(&label.as_str()) {
                parts.push(label);
            }
        }
    }
    parts.join(between)
}

/// Puts a program together and tells what it does from the `// idea:` and other comments.
fn assemble(heads: &[String], code: &[String]) -> Grown {
    let note = |name: &str| {
        code.iter()
            .flat_map(|text| text.lines())
            .filter_map(|line| {
                line.strip_prefix("// ")?
                    .strip_prefix(name)?
                    .strip_prefix(": ")
            })
            .find(|said| !said.is_empty())
    };
    let idea = note("idea").unwrap_or("it is redrawn by its own program");
    let mut story = idea[..1].to_uppercase() + &idea[1..];
    for (name, before) in [
        ("pieces", ", the pieces being "),
        ("dots", ", drawn as "),
        ("force", ", "),
        ("view", ", seen "),
        ("pattern", ", with "),
        ("timing", "; it "),
        ("material", ", finished as "),
        ("color", ", in "),
        ("picture", ", showing "),
    ] {
        if let Some(said) =
            note(name).filter(|_| name != "picture" || heads.iter().any(|h| h.contains("input")))
        {
            story.push_str(before);
            story.push_str(said);
        }
    }
    story.push('.');
    let mut text = format!("// {story}\n");
    for head in heads {
        text.push_str(head);
        text.push('\n');
    }
    for part in code {
        text.push('\n');
        text.push_str(part);
        text.push('\n');
    }
    Grown { code: text, story }
}

fn is_body(block: &Block) -> bool {
    block.slot == "body"
}

/// Every body the wish allows, the forms taking turns.
fn bodies(wish: &Wish) -> Vec<(Form, &'static [Block], &'static Block)> {
    let fits = |b: &Block| {
        is_body(b) && (!wish.readable || b.has("calm")) && (wish.input || !b.has("input"))
    };
    let lists: Vec<(Form, &'static [Block], Vec<&'static Block>)> = GRAMMAR
        .forms
        .iter()
        .filter(|(form, _)| wish.form.is_none_or(|wanted| wanted == *form))
        .map(|(form, all)| {
            (
                *form,
                all.as_slice(),
                all.iter().filter(|b| fits(b)).collect(),
            )
        })
        .collect();
    let longest = lists.iter().map(|(_, _, l)| l.len()).max().unwrap_or(0);
    (0..longest)
        .flat_map(|i| {
            lists
                .iter()
                .filter_map(move |(form, own, list)| Some((*form, *own, *list.get(i)?)))
        })
        .collect()
}

/// A step through `len` places that visits all of them before it repeats, neighbors far apart.
fn stride(len: usize) -> usize {
    let common = |mut a: usize, mut b: usize| {
        while b > 0 {
            (a, b) = (b, a % b);
        }
        a
    };
    let wanted = (len as f64 * 0.618).round() as usize;
    (wanted.max(1)..)
        .find(|s| common(*s, len) == 1)
        .unwrap_or(1)
}

/// Writes a program from `seed`. The same seed and wish always give the same program; seeds that
/// follow each other get different ideas until every idea has had a turn, so ask for `seed`,
/// `seed + 1`, `seed + 2` to see a varied sheet.
pub fn grow(seed: u64, wish: &Wish) -> Grown {
    let all = bodies(wish);
    let len = all.len();
    let at = (seed % len as u64) as usize * stride(len) % len;
    let (form, own, body) = all[at];
    Grower {
        dice: Dice(seed.wrapping_mul(0xd134_2543_de82_ef95) ^ 0x6b69_6e6f),
        wish,
        form,
        own,
        // The second part shifts the pairing of idea and material on every round of ideas.
        turn: seed.wrapping_add(seed / len as u64),
        heads: Vec::new(),
        settings: Vec::new(),
        named: BTreeMap::new(),
        labels: Vec::new(),
        code: Vec::new(),
        done: Vec::new(),
    }
    .finish(body)
}

#[cfg(test)]
mod tests;
