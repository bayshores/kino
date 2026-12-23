//! Turns an agent's program into one checked shader module.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::OnceLock;

use naga::valid::{Capabilities, GlobalUse, ModuleInfo, ValidationFlags, Validator};

use crate::guard::limit_loops;
use crate::header::{Header, ParamKind, Units, read_header};
use crate::light::Light;
use crate::own::{self, Declared, Kind};
use crate::still::{ONLY_STILL, STILL_SHAPE, still_code};
use crate::times::Times;
use crate::{
    MAX_CARRIED, MAX_CODE, MAX_CROWD, MAX_DOTS, MAX_FLYING, ProgramError, is_shot_input, pieces,
};

const PRELUDE: &str = include_str!("prelude.wgsl");
const ENTRIES: &str = include_str!("entries.wgsl");
const FLY: &str = include_str!("fly.wgsl");
const STAGE: &str = include_str!("stage.wgsl");
const WORLD: &str = include_str!("world.wgsl");
const ROAMS: &str = include_str!("roams.wgsl");
const MODELS: &str = include_str!("models.wgsl");

/// Shader operations one pixel gets in total for the turns of all loops of a program: about a
/// second of GPU time for a full HD frame whose every pixel spends it all.
pub const MAX_LOOP_WORK: u32 = 1_200_000;

/// Values kino sets before a program runs; a program reads them and never declares them.
const GIVEN: [&str; 21] = [
    "time", "progress", "duration", "frame", "seed", "size", "aspect", "cell", "bass", "mids",
    "treble", "loud", "hit", "beat", "bar", "beats", "copy", "copies", "normal", "place", "front",
];
/// The two pictures of a transition; a program that names one is a transition.
const SHOTS: [&str; 10] = [
    "from_shot",
    "to_shot",
    "from_shot_mirror",
    "to_shot_mirror",
    "soft_from",
    "soft_to",
    "from_shot_before",
    "from_shot_after",
    "to_shot_before",
    "to_shot_after",
];
const SOUND: [&str; 6] = ["bass", "mids", "treble", "loud", "hit", "band"];
const BEAT: [&str; 3] = ["beat", "bar", "beats"];
const SHAPES: &str = "fn paint(uv: vec2f) -> vec4f, fn step(uv: vec2f) -> vec4f, \
                      fn force(uv: vec2f) -> vec2f, \
                      fn scatter(d: Dot) -> Dot, fn fly(d: Dot) -> Dot, fn bend(uv: vec2f) -> vec3f \
                      or fn solid(p: vec3f) -> f32";
/// The functions of a program that kino's code calls: these keep their names.
const HOOKS: [&str; 15] = [
    "paint", "step", "step2", "force", "scatter", "fly", "bend", "solid", "skin", "sky", "air",
    "sun", "look", "still", "wall",
];
/// What a drawn place can be made of; only `solid` has to be there.
const PLACES: &str = "fn solid(p: vec3f) -> f32, fn skin(p: vec3f, n: vec3f) -> vec4f, \
                      fn sky(dir: vec3f) -> vec4f, fn air(p: vec3f) -> vec4f, \
                      fn sun() -> vec3f, fn look(s: Spot) -> vec4f";

/// A checked program, ready for the GPU.
#[derive(Debug, Clone)]
pub struct Program {
    pub header: Header,
    pub module: naga::Module,
    pub info: ModuleInfo,
    pub has_step: bool,
    pub has_step2: bool,
    /// It pushes a liquid, whose velocity sits where `step2`'s state would.
    pub has_force: bool,
    /// It draws dots; without a `scatter` of its own they are drawn as `fly` leaves them.
    pub has_scatter: bool,
    /// Its dots remember how they move.
    pub has_fly: bool,
    /// Its dots look at each other with `crowd`.
    pub crowds: bool,
    pub has_bend: bool,
    /// The pictures `step` and the drawing functions read, one bit per binding number.
    pub step_reads: u32,
    pub draw_reads: u32,
    /// The pictures whose motion they read: bit 0 this layer's, bit 1 the first input's, and on.
    pub step_moves: u32,
    pub draw_moves: u32,
    /// The pictures whose ink they look up: bit 0 this layer's, then each input's, then the leaving
    /// shot's.
    pub step_inks: u32,
    pub draw_inks: u32,
    /// The inputs whose outline they read: bit 1 the first, and on.
    pub step_rims: u32,
    pub draw_rims: u32,
    /// The pictures the drawing functions read at other moments.
    pub times: Times,
    /// The pictures they may read past the canvas: bit 0 this layer's, then each input's, then the
    /// leaving shot's.
    pub roams: u32,
}

/// Binding numbers in prelude.wgsl.
pub mod binding {
    pub const LAYER: u32 = 2;
    pub const BEHIND: u32 = 3;
    pub const EDGE: u32 = 6;
    pub const DEPTH: u32 = 7;
    pub const PAST: u32 = 8;
    /// Where an input's picture is: the first four together, the others after the lists.
    pub const fn input(at: usize) -> u32 {
        at as u32 + if at < 4 { 9 } else { 14 }
    }
    pub const FROM: u32 = 15;
    /// The lists of numbers the program reads.
    pub const ROWS: u32 = 17;
    /// The outlines of the inputs.
    pub const RIMS: u32 = 22;
    /// The 3D objects: how far each cell is from the surface, its color, and the places on it.
    pub const MODEL_FAR: u32 = 23;
    pub const MODEL_COLOR: u32 = 24;
    pub const MODEL_ROWS: u32 = 25;
    /// The pictures with what lies around the canvas.
    pub const AROUND: u32 = 26;
    /// Every picture a `step` leaves behind, as bits.
    pub const STATES: u32 = (1 << 4) | (1 << 5) | (1 << 13);
}

/// Whether a dot's `shot` is used, which only a transition has.
fn sets_shot(bare: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut after = bare.split(".shot").skip(1);
    after.any(|rest| !rest.starts_with(word))
}

/// What some entry points reach: textures, one bit per binding, and motion and other moments, one
/// bit per picture.
#[derive(Default)]
struct Reads {
    bits: u32,
    moves: u32,
    inks: u32,
    rims: u32,
    times: Times,
}

/// What the entry points whose names pass `wanted` reach.
fn reads(module: &naga::Module, info: &ModuleInfo, wanted: impl Fn(&str) -> bool) -> Reads {
    let mut out = Reads::default();
    for (i, entry) in module.entry_points.iter().enumerate() {
        if !wanted(&entry.name) {
            continue;
        }
        let used = info.get_entry_point(i);
        for (handle, global) in module.global_variables.iter() {
            if used[handle].is_empty() {
                continue;
            }
            let name = global.name.as_deref().unwrap_or_default();
            if let Some(bound) = &global.binding {
                // Group 1 holds a text program's own letters, which are always there.
                if bound.group == 0 {
                    out.bits |= 1 << bound.binding;
                }
                continue;
            }
            for (mark, marked) in [
                ("k_moves", &mut out.moves),
                ("k_ink", &mut out.inks),
                ("k_rim", &mut out.rims),
                ("k_back", &mut out.times.back),
                ("k_ahead", &mut out.times.ahead),
            ] {
                if let Some(Ok(n)) = name.strip_prefix(mark).map(str::parse::<u32>) {
                    *marked |= 1 << n;
                }
            }
        }
    }
    // An outline is found in the input's picture.
    for i in (0..crate::MAX_INPUTS).filter(|i| out.rims & (2 << i) != 0) {
        out.bits |= 1 << binding::input(i);
    }
    out
}

/// Whether a program reads one of these values of kino's. `k_begin` only ever writes them, and a
/// variable of the program's own with the same name is another one.
fn uses(module: &naga::Module, info: &ModuleInfo, values: &[&str]) -> bool {
    let read = |entry: usize| {
        let used = info.get_entry_point(entry);
        module.global_variables.iter().any(|(handle, global)| {
            let name = global.name.as_deref().unwrap_or_default();
            // `band` is a function, which marks that it ran.
            values.contains(&name) && used[handle].contains(GlobalUse::READ)
                || name == "k_band" && values.contains(&"band") && !used[handle].is_empty()
        })
    };
    (0..module.entry_points.len()).any(read)
}

/// Whether anything but `fly` asks which dots are near.
fn looks_around(module: &naga::Module, info: &ModuleInfo) -> bool {
    let near = module
        .global_variables
        .iter()
        .find(|(_, global)| global.name.as_deref() == Some("k_near"));
    let Some((near, _)) = near else {
        return false;
    };
    let entries = module.entry_points.iter().enumerate();
    entries
        .filter(|(_, entry)| entry.name != "cs_fly")
        .any(|(i, _)| !info.get_entry_point(i)[near].is_empty())
}

/// `code` with comments blanked (newlines kept, so lines still count the same).
pub(crate) fn strip_comments(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut chars = code.chars().peekable();
    let mut depth = 0_u32;
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('/', Some('*')) => {
                chars.next();
                depth += 1;
            }
            ('*', Some('/')) if depth > 0 => {
                chars.next();
                depth -= 1;
                out.push(' ');
            }
            ('/', Some('/')) if depth == 0 => {
                for skipped in chars.by_ref() {
                    if skipped == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('\n', _) => out.push('\n'),
            _ if depth > 0 => {}
            _ => out.push(c),
        }
    }
    out
}

/// Every word of `code`, and the names it declares outside any function body.
fn words_and_names(code: &str) -> (BTreeSet<&str>, Vec<(u32, &str)>) {
    let mut words = BTreeSet::new();
    let mut names = Vec::new();
    let mut depth = 0_i32;
    let mut line = 1;
    let mut declaring = false;
    let mut angle = 0;
    let bytes = code.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &code[start..i];
            words.insert(word);
            if depth == 0 && angle == 0 {
                if declaring {
                    names.push((line, word));
                    declaring = false;
                } else {
                    declaring = matches!(
                        word,
                        "fn" | "const" | "var" | "struct" | "alias" | "override"
                    );
                }
            }
            continue;
        }
        match c {
            b'\n' => line += 1,
            b'{' | b'(' => depth += 1,
            b'}' | b')' => depth -= 1,
            b'<' if declaring => angle += 1,
            b'>' if declaring => angle -= 1,
            _ => {}
        }
        i += 1;
    }
    (words, names)
}

/// The blocks of `text` that start with `mark`, by name.
fn blocks<'a>(text: &'a str, mark: &str) -> Vec<(&'a str, &'a str)> {
    text.split(mark)
        .skip(1)
        .filter_map(|block| block.split_once('\n'))
        .map(|(name, body)| (name.trim(), body))
        .collect()
}

/// Every name kino's own code has at its top level, whichever parts of it a program gets.
fn kinos() -> &'static BTreeSet<&'static str> {
    static ALL: OnceLock<BTreeSet<&'static str>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut out: BTreeSet<&str> = ["AT", "K_LOOKS", "surface"].into();
        for text in [
            PRELUDE, ENTRIES, FLY, STAGE, WORLD, MODELS, ROWS, CURVES, BOXES, FLOWS, ROAMS,
        ] {
            let bare: &'static str = Box::leak(strip_comments(text).into_boxed_str());
            out.extend(words_and_names(bare).1.iter().map(|(_, name)| *name));
        }
        // They move and light what the program draws, so it takes them as they are.
        out.remove("Dot");
        out.remove("Spot");
        out
    })
}

/// Names that stand for two things, or for what only kino can give. All of them in one answer.
fn check_names(
    code: &str,
    header: &Header,
    names: &[(u32, &str)],
    draws_dots: bool,
) -> Result<(), ProgramError> {
    let mut said: Vec<String> = Vec::new();
    let mut first = None;
    let mut seen: Vec<(&str, &str)> = Vec::new();
    for (what, name) in header.settings() {
        if SHOTS.contains(&name) || is_shot_input(name) {
            said.push(format!(
                "the {what} `{name}` is called like a shot of a transition"
            ));
        } else if what == "input" && name == "layer" {
            said.push("the input `layer` is called like the layer the program is on".into());
        } else if let Some((other, _)) = seen.iter().find(|(_, known)| *known == name) {
            said.push(format!("`{name}` is the {other} and the {what}"));
        } else if let Some((line, _)) = names.iter().find(|(_, own)| *own == name) {
            said.push(format!(
                "`{name}` is the {what} and is declared again on {}",
                pieces::place(code, *line)
            ));
        }
        seen.push((what, name));
    }
    let kinds = [
        ("Dot", draws_dots),
        ("Spot", names.iter().any(|(_, n)| *n == "look")),
    ];
    for (line, name) in names {
        if kinds.contains(&(*name, true)) {
            first = first.or(Some(*line));
            said.push(format!(
                "`{name}` ({}) is what kino hands this program",
                pieces::place(code, *line)
            ));
        }
    }
    if said.is_empty() {
        return Ok(());
    }
    let all = format!("{}: give each its own name", said.join("; "));
    Err(match first {
        Some(line) if said.len() == 1 => ProgramError::at(line, all),
        _ => ProgramError::new(all),
    })
}

/// `code` and the same without comments, with the names that kino or WGSL also has marked.
fn own_text(code: &str, bare: &str, names: &[(u32, &str)], header: &Header) -> (String, String) {
    let starts = pieces::starts(code);
    let mut declared = own::kinds(bare, names, &starts);
    declared.retain(|one| !(one.kind == Kind::Function && HOOKS.contains(&one.name)));
    for (at, line) in code.lines().enumerate() {
        let mut words = line
            .trim_start()
            .strip_prefix("//!")
            .unwrap_or("")
            .split_whitespace();
        let (Some(_), Some(name)) = (words.next(), words.next()) else {
            continue;
        };
        for (what, _) in header.settings().filter(|(_, known)| *known == name) {
            declared.push(Declared {
                name,
                part: own::part_of(&starts, at as u32 + 1),
                kind: if what == "setting" {
                    Kind::Value
                } else {
                    Kind::Function
                },
            });
        }
    }
    let known = (kinos(), &GIVEN[..]);
    (
        own::renamed(code, &declared, &starts, known),
        own::renamed(bare, &declared, &starts, known),
    )
}

/// `step` is also a WGSL built-in, so a program's own `fn step` gets another name on the way in.
fn rename_steps(code: &str) -> String {
    let mut out = String::with_capacity(code.len() + 32);
    for (i, line) in code.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let opens = |name: &str| {
            words.windows(2).any(|w| {
                w[0] == "fn"
                    && w[1]
                        .strip_prefix(name)
                        .is_some_and(|r| r.is_empty() || r.starts_with('('))
            })
        };
        let line = if opens("step") {
            line.replacen("step", "step_state", 1)
        } else if opens("step2") {
            line.replacen("step2", "step_state2", 1)
        } else {
            line.to_string()
        };
        out.push_str(&line);
    }
    out
}

/// The line of a bracket that is never closed, or closes nothing.
fn open_bracket(bare: &str) -> Option<u32> {
    let mut open = Vec::new();
    for (index, line) in bare.lines().enumerate() {
        for c in line.chars() {
            let wanted = match c {
                '(' | '{' | '[' => {
                    open.push((c, index));
                    continue;
                }
                ')' => '(',
                '}' => '{',
                ']' => '[',
                _ => continue,
            };
            if open.pop().is_none_or(|(kind, _)| kind != wanted) {
                return Some(index as u32 + 1);
            }
        }
    }
    open.pop().map(|(_, line)| line as u32 + 1)
}

/// The `step` of a liquid that only has `force`.
const FLOWS: &str = "fn step_state(uv: vec2f) -> vec4f {
    let c = k_canvas(uv);
    let back = k_upstream(c);
    return vec4f(uv - k_local(back) + textureSampleLevel(k_was, k_samp, back, 0.0).xy, 0.0, 1.0);
}
";

/// The part of the dots' code called `name`.
fn part(name: &str) -> &'static str {
    let found = blocks(FLY, "//@ ").into_iter().find(|(n, _)| *n == name);
    found.map_or("", |(_, body)| body)
}

/// `text` without the lines whose `//+name` mark is not in `on`.
fn marked(text: &str, on: &[&str]) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let name = line.rsplit_once(" //+").map(|(_, name)| name);
        if name.is_none_or(|name| on.contains(&name)) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// What `fly` and the lines about bumping rule out.
fn check_fly(header: &Header, has_fly: bool, crowds: bool) -> Result<(), ProgramError> {
    let bumps = header.bumps.any();
    if !has_fly {
        return if bumps {
            Err(ProgramError::new(
                "`//! solid`, `floor` and `walls` stop dots that remember how they move: write `fn fly(d: Dot) -> Dot`",
            ))
        } else {
            Ok(())
        };
    }
    if header.bumps.on.is_some() && header.units.is_none() {
        return Err(ProgramError::new(
            "`//! solid on` stops letters, words and lines: use it with `//! dots letters`. Other dots can read the input and turn around in `fly`",
        ));
    }
    let looks = crowds || header.bumps.solid > 0.0;
    let (most, why) = if looks {
        (
            MAX_CROWD,
            " when they look at each other (`crowd`, `//! solid`)",
        )
    } else {
        (MAX_FLYING, "")
    };
    if header.units.is_none() && header.dots > most {
        return Err(ProgramError::new(format!(
            "{} dots; `fly` moves at most {most}{why}. Draw more with `//! copies`",
            header.dots
        )));
    }
    Ok(())
}

/// Reads the lists in `k_rows`: row `i` of list `n`, and what it holds at time `t` when the first
/// number of each row is its time.
const ROWS: &str = "fn k_row(n: i32, i: i32) -> vec4f {
    let head = k_rows[n];
    if (i < 0 || i >= i32(head.y)) { return vec4f(0.0); }
    return k_rows[i32(head.x) + i];
}
fn k_row_at(n: i32, t: f32) -> vec4f {
    let head = k_rows[n];
    let first = i32(head.z);
    let last = i32(head.y) - 1;
    if (last < 0) { return vec4f(0.0); }
    var low = 0;
    var high = last;
    while (low < high) {
        let mid = (low + high + 1) / 2;
        if (k_rows[first + mid].x <= t) { low = mid; } else { high = mid - 1; }
    }
    let a = k_rows[first + low];
    if (low == last || t <= a.x) { return a; }
    let b = k_rows[first + low + 1];
    return mix(a, b, (t - a.x) / (b.x - a.x));
}
";

/// A list of `[time, x, y, width]` read as one smooth curve, and what lies along a stretch of it.
/// `t` is the time at the nearest place, `side` the distance from the curve (positive right of its
/// way), `along` the length from the stretch's start and `long` the whole of it, `part` the share.
const CURVES: &str = "struct Body { side: f32, along: f32, long: f32, part: f32, t: f32, width: f32, at: vec2f, way: vec2f }
fn k_row_curve(n: i32, t: f32) -> vec4f {
    let head = k_rows[n];
    let first = i32(head.z);
    let last = i32(head.y) - 1;
    if (last < 0) { return vec4f(0.0); }
    var low = 0;
    var high = last;
    while (low < high) {
        let mid = (low + high + 1) / 2;
        if (k_rows[first + mid].x <= t) { low = mid; } else { high = mid - 1; }
    }
    let a = k_rows[first + low];
    if (low == last || t <= a.x) { return a; }
    let b = k_rows[first + low + 1];
    let before = k_rows[first + max(low - 1, 0)];
    let after = k_rows[first + min(low + 2, last)];
    let h = b.x - a.x;
    let u = (t - a.x) / h;
    let leaves = (b - before) / max(b.x - before.x, 1e-6) * h;
    let comes = (after - a) / max(after.x - a.x, 1e-6) * h;
    let v = u - 1.0;
    let to = u * u * (3.0 - 2.0 * u);
    return vec4f(t, (mix(a, b, to) + leaves * u * v * v + comes * u * u * v).yzw);
}
fn k_row_body(n: i32, p: vec2f, start: f32, end: f32) -> Body {
    let head = k_rows[n];
    let first = i32(head.z);
    var body = Body(1e6, 0.0, 0.0, 0.0, start, 0.0, vec2f(-1e6), vec2f(1.0, 0.0));
    if (head.y < 1.5) { return body; }
    let from_t = max(start, k_rows[first].x);
    let to_t = min(end, k_rows[first + i32(head.y) - 1].x);
    if (to_t <= from_t) { return body; }
    var a = k_row_curve(n, from_t);
    var best = 1e12;
    var gone = 0.0;
    for (var i = 1; i <= K_BODY; i++) {
        let b = k_row_curve(n, mix(from_t, to_t, f32(i) / f32(K_BODY)));
        let way = b.yz - a.yz;
        let step_long = length(way);
        if (step_long > 1e-5) {
            let u = clamp(dot(p - a.yz, way) / (step_long * step_long), 0.0, 1.0);
            let at = a.yz + way * u;
            let off = dot(p - at, p - at);
            if (off < best) {
                best = off;
                body.along = gone + step_long * u;
                body.t = mix(a.x, b.x, u);
                body.width = mix(a.w, b.w, u);
                body.at = at;
                body.way = way / step_long;
            }
            gone += step_long;
        }
        a = b;
    }
    let right = dot(p - body.at, vec2f(-body.way.y, body.way.x));
    body.side = select(sqrt(best), -sqrt(best), right < 0.0);
    body.long = gone;
    body.part = body.along / max(gone, 1e-6);
    return body;
}
const K_BODY: i32 = 96;
";

/// The boxes around the ink of a text's pieces, two rows each: its corners in the text layer's own
/// uv, then its word, its line and whether it shows. `source` is the input it is, -1 for the layer.
const BOXES: &str = "struct Box { mid: vec2f, half: vec2f, word: f32, line: f32, shown: f32 }
fn k_box(n: i32, i: i32, source: i32) -> Box {
    if (i < 0 || i * 2 >= i32(k_rows[n].y)) { return Box(vec2f(-1e3), vec2f(0.0), -1.0, -1.0, 0.0); }
    let ink = k_row(n, i * 2);
    let who = k_row(n, i * 2 + 1);
    var low = ink.xy;
    var high = ink.zw;
    if (source >= 0) {
        let a = k_local(k_canvas_in(source, ink.xy));
        let b = k_local(k_canvas_in(source, ink.zy));
        let c = k_local(k_canvas_in(source, ink.zw));
        let d = k_local(k_canvas_in(source, ink.xw));
        low = min(min(a, b), min(c, d));
        high = max(max(a, b), max(c, d));
    }
    return Box((low + high) * 0.5, (high - low) * 0.5, who.x, who.y, who.z);
}
";

/// The texts whose pieces the code asks the boxes of, by calling `<layer>_word(i)` or
/// `<layer>_words()`. A function of the program's own by that name is not kino's.
fn boxes_read(
    header: &Header,
    words: &BTreeSet<&str>,
    has: &dyn Fn(&str) -> bool,
) -> Vec<(Option<usize>, Units)> {
    let inputs = header.inputs.iter().enumerate();
    let sources = inputs.map(|(i, input)| (Some(i), input.name.as_str()));
    let mut out = Vec::new();
    for (from, name) in std::iter::once((None, "layer")).chain(sources) {
        for units in [Units::Letters, Units::Words, Units::Lines] {
            let one = format!("{name}_{}", units.one());
            let all = format!("{one}s");
            let asks = |named: &str| words.contains(named) && !has(named);
            if asks(&one) || asks(&all) {
                out.push((from, units));
            }
        }
    }
    out
}

/// Gives the program's own `var<private>`s their first values again, so what one moment of the
/// shutter summed up in them does not reach the next.
fn fresh(bare: &str) -> String {
    let mut out = String::from("fn k_fresh() {\n");
    for rest in bare.split("var<private>").skip(1) {
        let Some((declared, _)) = rest.split_once(';') else {
            continue;
        };
        let (left, value) = match declared.split_once('=') {
            Some((left, value)) => (left, Some(value.trim())),
            None => (declared, None),
        };
        let (name, ty) = left.split_once(':').unwrap_or((left, ""));
        let (name, ty) = (name.trim(), ty.trim());
        let _ = match value {
            Some(value) => writeln!(out, "    {name} = {value};"),
            None => writeln!(out, "    {name} = {ty}();"),
        };
    }
    out.push_str("}\n");
    out
}

/// The code that lights, focuses and blurs what the program draws.
fn stage(light: &Light, on: &[&str], bend: bool) -> String {
    let (kind, vertex, corners) = if bend {
        ("surface", "KMeshOut", "k_mesh_vertex")
    } else {
        ("dots", "KDotOut", "k_dot_vertex")
    };
    let mut out = format!(
        "const K_SHADOW: f32 = {:?};\nconst K_SOFT: f32 = {:?};\nconst K_ROUGH: f32 = {:?};\n",
        light.shadow.unwrap_or(0.0),
        light.soft,
        light.ball.unwrap_or(0.4),
    );
    for (name, body) in blocks(STAGE, "//@ ") {
        if name == "all" || name == kind || name == "reach" && on.contains(&"shutter") {
            out.push_str(&marked(body, on));
        }
    }
    out.replace("KStageIn", vertex)
        .replace("k_stage_vertex", corners)
}

/// The code that sends rays into a place, with what the program does not say itself.
fn world(header: &Header, has: &dyn Fn(&str) -> bool) -> String {
    let light = &header.light;
    let far = header.far.unwrap_or_default();
    let [r, g, b] = light.color.unwrap_or([1.0, 0.96, 0.89]);
    let mut out = format!(
        "const K_SHADOW: f32 = {:?};\nconst K_SOFT: f32 = {:?};\nconst K_FAR: f32 = {:?};\n\
         const K_HAZE: f32 = {:?};\nconst K_STRIDE: f32 = {:?};\nconst K_AIR_FAR: f32 = {:?};\n\
         const K_HAS_SKY: bool = {};\nconst K_HAS_AIR: bool = {};\n\
         const K_SUN_COLOR = vec3f({:?}, {:?}, {:?});\n",
        light.shadow.unwrap_or(1.0),
        light.soft,
        far.end,
        far.haze,
        far.stride,
        far.end.min(if far.haze > 0.0 {
            far.haze * 3.0
        } else {
            far.end
        }),
        has("sky"),
        has("air"),
        linear(r),
        linear(g),
        linear(b),
    );
    out.push_str(if has("sun") {
        "fn k_sun_now() -> vec3f { let to = sun(); return to / max(length(to), 1e-6); }\n"
    } else {
        "fn k_sun_now() -> vec3f { return K_SUN; }\n"
    });
    let plain = WORLD.find("//# ").unwrap_or(WORLD.len());
    for (name, body) in blocks(&WORLD[..plain], "//@ ") {
        if name == "all" || !has(name) {
            out.push_str(body);
        }
    }
    for (_, body) in blocks(WORLD, "//# ") {
        out.push_str(body);
    }
    out
}

/// Which pictures the program may read past the canvas (`Program::roams`): any it reads at another
/// place than the pixel's own. `moves` says that its dots or its surface carry the layer about.
fn roaming(bare: &str, header: &Header, taken: &dyn Fn(&str) -> bool, moves: bool) -> u32 {
    // `uv` is the pixel's own place only where nothing else is called that.
    let one = bare.matches("uv: vec2f").count() + bare.matches("uv : vec2f").count() < 2
        && !bare.contains("var uv")
        && !bare.contains("let uv");
    let reads = |name: &str, anywhere: bool| {
        let calls = bare.match_indices(name).any(|(at, _)| {
            let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
            let rest = bare[at + name.len()..].trim_start();
            let Some(given) = rest
                .strip_prefix('(')
                .filter(|_| !bare[..at].ends_with(word))
            else {
                return false;
            };
            anywhere
                || !one
                || !given
                    .trim_start()
                    .trim_start_matches("uv")
                    .trim_start()
                    .starts_with(')')
        });
        calls && !taken(name)
    };
    let layer = moves
        || reads("layer", false)
        || reads("to_shot", false)
        || [
            "layer_mirror",
            "layer_wrap",
            "layer_hold",
            "layer_wide",
            "origin",
            "to_shot_mirror",
        ]
        .iter()
        .any(|name| reads(name, true));
    let mut found = u32::from(layer);
    for (i, input) in header.inputs.iter().enumerate() {
        let name = &input.name;
        let more = ["fit", "fit_mirror", "mirror", "wide", "fit_wide"];
        // An input's own name is a setting of the program's.
        let plain = format!("{name}(");
        let away = bare.match_indices(&plain).any(|(at, _)| {
            let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
            let own = bare[at + plain.len()..].starts_with("uv)");
            !bare[..at].ends_with(word) && !(one && own)
        });
        if away
            || more
                .iter()
                .any(|what| reads(&format!("{name}_{what}"), true))
        {
            found |= 2 << i;
        }
    }
    if header.shots && (moves || reads("from_shot", false) || reads("from_shot_mirror", true)) {
        found |= 1 << crate::LEAVING;
    }
    found
}

/// What reads the program's 3D objects. Dots and bent surfaces count z toward the viewer, a drawn
/// place away from it; the object faces the viewer in both.
fn models(header: &Header, toward: bool, taken: &dyn Fn(&str) -> bool) -> String {
    let way = if toward { "-1.0" } else { "1.0" };
    let mut out = format!("const K_MODEL_WAY: f32 = {way};\n{MODELS}");
    for (n, name) in header.models.iter().enumerate() {
        for (what, takes, gives, read) in [
            ("solid", "p: vec3f, tall: f32", "f32", "p, tall"),
            ("color", "p: vec3f, tall: f32", "vec3f", "p, tall"),
            ("half", "tall: f32", "vec3f", "tall"),
            ("spot", "k: f32, tall: f32", "vec3f", "k, tall"),
            ("spot_color", "k: f32", "vec3f", "k"),
            ("spot_normal", "k: f32", "vec3f", "k"),
        ] {
            let named = format!("{name}_{what}");
            if !taken(&named) {
                let _ = writeln!(
                    out,
                    "fn {named}({takes}) -> {gives} {{ return k_model_{what}({n}, {read}); }}"
                );
            }
        }
    }
    out
}

/// A color part 0..1 as an amount of light.
fn linear(part: f32) -> f32 {
    if part <= 0.04045 {
        part / 12.92
    } else {
        ((part + 0.055) / 1.055).powf(2.4)
    }
}

/// The most shader operations one pixel, dot or corner runs outside extra loop turns.
const MAX_WORK: u64 = 100_000;

/// The shapes of kino's own functions called on `line`, when `message` says that a call got the
/// wrong things. The compiler names the types, never the function that wanted them.
fn shapes_called(message: &str, line: &str) -> String {
    let wrong = ["cannot convert", "expected `", "arguments", "Argument "];
    if !wrong.iter().any(|words| message.contains(words)) {
        return String::new();
    }
    let shapes: Vec<&str> = [PRELUDE, FLY, STAGE, WORLD]
        .iter()
        .flat_map(|part| part.lines())
        .filter_map(|text| text.strip_prefix("fn ")?.split(" {").next())
        .filter(|shape| {
            let call = &shape[..=shape.find('(').unwrap_or(0)];
            line.match_indices(call).any(|(at, _)| {
                !line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.')
            })
        })
        .take(3)
        .collect();
    if shapes.is_empty() {
        return String::new();
    }
    let mut said = format!("; kino's own: `{}`", shapes.join("`, `"));
    // What takes a place in space where these take one in the picture.
    let deeper = [
        ("hash(", "hash31(p: vec3f) -> f32"),
        ("hash2(", "hash33(p: vec3f) -> vec3f"),
        ("hash3(", "hash33(p: vec3f) -> vec3f"),
        ("noise(", "noise3(p: vec3f) -> f32"),
        ("fbm(", "fbm3(p: vec3f) -> f32"),
    ];
    let meant = |(flat, _): &&(&str, &str)| shapes.iter().any(|shape| shape.starts_with(flat));
    if message.contains("vec3")
        && let Some((_, deep)) = deeper.iter().find(meant)
    {
        let _ = write!(said, "; for a vec3f: `{deep}`");
    }
    said
}

/// What to do when `name` is declared twice and one of the two is in a shared piece.
fn twice_named(code: &str, names: &[(u32, &str)], name: &str) -> Option<String> {
    let mut places = names.iter().filter(|(_, n)| *n == name);
    let mut place = || Some(pieces::place(code, places.next()?.0));
    let (first, second) = (place()?, place()?);
    let piece = second.strip_prefix("piece ")?.split(',').next()?;
    let called = format!("{piece}_{name}");
    let owners = match first
        .strip_prefix("piece ")
        .and_then(|p| p.split(',').next())
    {
        Some(other) => format!("the pieces {other} and {piece}"),
        None => format!("this program and its piece {piece}"),
    };
    let then = match matches!(
        name,
        "solid" | "paint" | "scatter" | "bend" | "step" | "fly"
    ) {
        true => format!(", and call that from the program's own `{name}`"),
        false => String::new(),
    };
    Some(format!(
        "; {owners} both have it, and all of them share one set of names: call it `{called}` in the piece{then}"
    ))
}

/// The checker's words without its own numbering: "[132]" says nothing to the program's writer.
fn plain_words(text: &str) -> String {
    if text.contains("doesn't match the type stored in") {
        return "this gives another type than the thing it is stored in (an f32 into a vec2f, or the other way)".into();
    }
    let mut out = text;
    if text.starts_with("Function [")
        && let Some((_, rest)) = text.split_once("is invalid: ")
    {
        out = rest;
    }
    let mut plain = String::with_capacity(out.len());
    let mut rest = out;
    while let Some(at) = rest.find('[') {
        let (head, tail) = rest.split_at(at);
        plain.push_str(head);
        let inside = tail[1..].find(']').map(|end| &tail[1..=end]);
        match inside {
            Some(n) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => {
                plain.push_str("a value");
                rest = &tail[n.len() + 2..];
            }
            _ => {
                plain.push('[');
                rest = &tail[1..];
            }
        }
    }
    plain.push_str(rest);
    plain
}

/// Reads, checks and assembles one program. A mistake in a piece it uses is named by the piece.
pub fn compile(code: &str) -> Result<Program, ProgramError> {
    whole(code).map_err(|mut error| {
        error.message = own::shown(&error.message);
        pieces::placed(code, error)
    })
}

fn whole(code: &str) -> Result<Program, ProgramError> {
    let text = code.strip_suffix(ONLY_STILL).unwrap_or(code);
    let long = pieces::own_code(text).len();
    if long > MAX_CODE {
        return Err(ProgramError::new(format!(
            "{long} characters; a program holds at most {MAX_CODE}. Save the parts that draw one thing with set_code {{name, code}} and read them with `//! use <name>`: those do not count"
        )));
    }
    if text.len() - long > MAX_CARRIED {
        return Err(ProgramError::new(format!(
            "the pieces it uses hold {} characters together (at most {MAX_CARRIED})",
            text.len() - long
        )));
    }
    let mut header = read_header(code)?;
    let bare = strip_comments(code);
    if let Some(line) = open_bracket(&bare) {
        return Err(ProgramError::at(line, "this bracket is never matched"));
    }
    let (words, names) = words_and_names(&bare);
    if let Some(line) = bare.lines().position(|l| l.contains('@')) {
        return Err(ProgramError::at(
            line as u32 + 1,
            format!("no `@` lines: kino supplies the entry points and textures. Write {SHAPES}"),
        ));
    }
    let has = |name: &str| names.iter().any(|(_, n)| *n == name);
    header.shots |= SHOTS.iter().any(|name| words.contains(name) && !has(name)) || sets_shot(&bare);
    let draws_dots = has("scatter") || has("fly");
    check_names(code, &header, &names, draws_dots)?;
    header.boxes = boxes_read(&header, &words, &|name: &str| {
        has(name) || header.settings().any(|(_, known)| known == name)
    });
    // From here on the program's own names cannot meet kino's.
    let (code_in, bare_in) = own_text(code, &bare, &names, &header);
    let inside = |name: &str| own::inner(name, kinos());
    header.draws_still = has("still");
    // The reduced motion version of a program with a `fn still` runs nothing but that.
    let frozen = header.only_still && header.draws_still;
    let runs = |name: &str| !frozen && has(name);
    let (has_paint, has_step, has_step2) = (runs("paint"), runs("step"), runs("step2"));
    let (has_fly, has_bend, has_force) = (runs("fly"), runs("bend"), runs("force"));
    let has_scatter = runs("scatter") || has_fly;
    // Beside the other forms `solid` is a function of the program's own.
    let has_world = runs("solid") && !(has_paint || has_scatter || has_bend);
    // `fly` is still in the text then, so what it names has to be there too.
    let idle_fly = frozen && has("fly");
    let sun = header.light.toward(has_world);
    if frozen {
        header.units = None;
        header.light = Light::default();
        header.far = None;
        header.bumps = Header::default().bumps;
    }
    if header.shots && header.still.is_some() {
        return Err(ProgramError::new(
            "a transition cannot stop halfway: write `fn still(uv: vec2f) -> vec4f` for reduced motion, or leave out `//! still` and it becomes a short dissolve",
        ));
    }
    if !(frozen || has_paint || has_step || has_force || has_scatter || has_bend || has_world) {
        return Err(ProgramError::new(format!("a program needs {SHAPES}")));
    }
    if has_scatter && has_bend {
        return Err(ProgramError::new(
            "dots (`scatter`, `fly`) and `bend` are two programs: add them as two effects",
        ));
    }
    if has_scatter && has_paint {
        return Err(ProgramError::new(
            "dots color themselves: set `d.color` in `scatter` or `fly` and drop `paint`, or add it as a second effect",
        ));
    }
    if has_step2 && has_force {
        return Err(ProgramError::new(
            "`force` keeps the liquid's motion where `step2` would keep its state: use one of them",
        ));
    }
    if header.units.is_some() && !has_scatter {
        return Err(ProgramError::new(
            "`//! dots letters`, `words` and `lines` move with `fn scatter(d: Dot) -> Dot` or `fn fly(d: Dot) -> Dot`: write one",
        ));
    }
    if has_scatter && header.units.is_none() && header.dots.saturating_mul(header.copies) > MAX_DOTS
    {
        return Err(ProgramError::new(format!(
            "{} dots times {} copies; a program draws at most {MAX_DOTS} dots",
            header.dots, header.copies
        )));
    }
    let crowds = has_fly && words.contains("crowd") && !has("crowd");
    check_fly(&header, has_fly, crowds)?;
    // The shutter of dots and surfaces is the stage's; `paint` averages itself.
    if !(has_scatter || has_bend || has_world || frozen) {
        let open = std::mem::take(&mut header.light.shutter);
        if open > 0.0 && !has_paint {
            return Err(ProgramError::new(
                "`//! shutter` averages what is drawn, and `step` or `force` run on their own clock: write a `paint` too (`fn paint(uv: vec2f) -> vec4f { return state(uv); }`)",
            ));
        }
        header.open = if header.only_still { 0.0 } else { open };
    }
    header.light.check(
        has_scatter && header.units.is_none(),
        has_scatter || has_bend,
        has_world,
    )?;
    if header.far.is_some() && !has_world {
        return Err(ProgramError::new(
            "`//! far`, `haze` and `stride` belong to a place with depth: write `fn solid(p: vec3f) -> f32`",
        ));
    }
    if has_world && header.shots {
        return Err(ProgramError::new(
            "a transition covers the picture with `paint`, `scatter`, `fly` or `bend`: `solid` draws a place of its own",
        ));
    }
    if has_step2 && !has_step {
        return Err(ProgramError::new(
            "`step2` runs after `step`: write `step` too",
        ));
    }

    let taken = |name: &str| has(name) || header.settings().any(|(_, known)| known == name);
    let fixed_end = PRELUDE.find("//# ").unwrap_or(PRELUDE.len());
    let mut source = String::with_capacity(PRELUDE.len() + ENTRIES.len() + code.len() + 2_048);
    let fields = if has_fly || idle_fly {
        part("fields")
    } else {
        ""
    };
    let fixed = PRELUDE[..fixed_end].replace("    //+ fly\n", fields);
    // A drawn place has its pictures whole.
    let moves = (has_scatter || has_bend) && header.units.is_none() || has_force && !has_step;
    let roams = match has_world {
        true => 0,
        false => roaming(&bare, &header, &taken, moves),
    };
    if roams == 0 {
        source.push_str(&fixed);
    } else {
        let plain = ["fn k_there(", "fn k_held(", "fn k_tap("];
        for line in fixed.lines() {
            if !plain.iter().any(|name| line.starts_with(name)) {
                source.push_str(line);
                source.push('\n');
            }
        }
        source.push_str(ROAMS);
    }
    for (name, body) in blocks(PRELUDE, "//# ") {
        if !(HOOKS.contains(&name) && has(name)) {
            source.push_str(body);
        }
    }
    source.push('\n');
    for param in &header.params {
        let ty = match param.kind {
            ParamKind::Number { .. } => "f32",
            ParamKind::Color { .. } => "vec4f",
        };
        let _ = writeln!(source, "var<private> {}: {ty};", inside(&param.name));
    }
    // The scene second it starts at: `AT + time` is the second of the scene.
    source.push_str("var<private> AT: f32;\n");
    source.push_str("fn k_params() {\n    k_lod = 0.0;\n");
    for (i, param) in header.params.iter().enumerate() {
        let part = match param.kind {
            ParamKind::Number { .. } => ".x",
            ParamKind::Color { .. } => "",
        };
        let _ = writeln!(
            source,
            "    {} = k_u.params[{i}]{part};",
            inside(&param.name)
        );
    }
    if has_fly {
        source.push_str("    dt = k_u.past.z;\n");
    }
    source.push_str("    AT = k_u.box.w;\n");
    let slips = header.light.shutter > 0.0 || header.open > 0.0;
    if slips {
        source.push_str("    time = max(time + k_slip, 0.0);\n    progress = clamp(progress + k_slip / max(duration, 1e-6), 0.0, 1.0);\n");
    }
    source.push_str("}\n");
    if slips {
        source.push_str(
            "// how far from the frame's own time this draw is\nvar<private> k_slip: f32;\n",
        );
    }
    for (i, input) in header.inputs.iter().enumerate() {
        let name = &input.name;
        let n = i + 1;
        let _ = writeln!(
            source,
            "fn {}(uv: vec2f) -> vec4f {{ return k_get({n}, k_in{i}, k_canvas(uv)); }}",
            inside(name)
        );
        for (what, takes, gives, read) in [
            (
                "fit",
                "uv: vec2f",
                "vec4f",
                format!("return k_get({n}, k_in{i}, k_canvas_in({i}, uv));"),
            ),
            (
                "fit_mirror",
                "uv: vec2f",
                "vec4f",
                format!("return k_get_held({n}, k_in{i}, k_canvas_in({i}, k_fold(uv)));"),
            ),
            (
                "mirror",
                "uv: vec2f",
                "vec4f",
                format!(
                    "return k_get_held({n}, k_in{i}, k_canvas_in({i}, k_fold(k_through(k_u.in_local[{i}], k_canvas(uv)))));"
                ),
            ),
            (
                "spot",
                "id: f32",
                "vec2f",
                format!("k_ink{n} = true; return k_local(k_place(k_in{i}, {n}, id));"),
            ),
            (
                "flow",
                "uv: vec2f",
                "vec2f",
                format!("k_moves{n} = true; return k_moved_here({n}, k_canvas(uv));"),
            ),
            (
                "fit_flow",
                "uv: vec2f",
                "vec2f",
                format!("k_moves{n} = true; return k_moved_in({i}, uv);"),
            ),
        ] {
            let named = format!("{name}_{what}");
            // A program that already has a function or a setting of this name keeps its own.
            if !taken(&named) {
                let _ = writeln!(source, "fn {named}({takes}) -> {gives} {{ {read} }}");
            }
        }
        let mut shapes = vec![
            ("edge", "uv: vec2f", format!("k_rim({i}, k_canvas(uv))")),
            ("fit_edge", "uv: vec2f", format!("k_rim_fit({i}, uv)")),
        ];
        if has_world {
            let plate = format!("k_input_plate({i}, p, wide, deep)");
            shapes.push(("solid", "p: vec3f, wide: f32, deep: f32", plate));
        }
        for (what, takes, read) in shapes {
            let named = format!("{name}_{what}");
            if !taken(&named) {
                let _ = writeln!(
                    source,
                    "fn {named}({takes}) -> f32 {{ k_rim{n} = true; return {read}; }}"
                );
            }
        }
        for (form, matrix) in [
            ("", "k_u.to_canvas".to_string()),
            ("_fit", format!("k_u.in_canvas[{i}]")),
        ] {
            let named = format!("{name}{form}_wide");
            if !taken(&named) {
                let _ = writeln!(
                    source,
                    "fn {named}(uv: vec2f, x: vec2f, y: vec2f) -> vec4f {{ return k_wide({n}, k_in{i}, {matrix}, uv, x, y); }}"
                );
            }
        }
        for (form, at) in [
            ("", "k_canvas(uv)".to_string()),
            ("_fit", format!("k_canvas_in({i}, uv)")),
        ] {
            for (way, mark, read) in [
                ("before", "k_back", "k_past_of"),
                ("after", "k_ahead", "k_next_of"),
            ] {
                let named = format!("{name}{form}_{way}");
                if !taken(&named) {
                    let _ = writeln!(
                        source,
                        "fn {named}(seconds: f32, uv: vec2f) -> vec4f {{ {mark}{n} = true; return {read}({n}, k_in{i}, seconds, {at}); }}",
                        n = i + 1
                    );
                }
            }
        }
    }
    if !header.data.is_empty() || !header.boxes.is_empty() {
        source.push_str(ROWS);
    }
    if !header.boxes.is_empty() {
        source.push_str(BOXES);
    }
    for (i, (from, units)) in header.boxes.iter().enumerate() {
        let n = header.data.len() + i;
        let name = from.map_or("layer", |from| &header.inputs[from].name);
        let one = format!("{name}_{}", units.one());
        let from = from.map_or(-1, |from| from as i32);
        if !taken(&one) {
            let _ = writeln!(
                source,
                "fn {one}(i: i32) -> Box {{ return k_box({n}, i, {from}); }}"
            );
        }
        if !taken(&format!("{one}s")) {
            let _ = writeln!(
                source,
                "fn {one}s() -> i32 {{ return i32(k_rows[{n}].y) / 2; }}"
            );
        }
    }
    // Only for a program that asks: it may have a `Body` of its own.
    let curves = (header.data.iter()).any(|name| {
        bare.contains(&format!("{name}_body")) || bare.contains(&format!("{name}_curve"))
    });
    if curves {
        source.push_str(CURVES);
    }
    for (i, name) in header.data.iter().enumerate() {
        for (named, shape) in [
            (
                inside(name),
                format!("(i: i32) -> vec4f {{ return k_row({i}, i); }}"),
            ),
            (
                format!("{name}_len"),
                format!("() -> i32 {{ return i32(k_rows[{i}].y); }}"),
            ),
            (
                format!("{name}_at"),
                format!("(t: f32) -> vec4f {{ return k_row_at({i}, t); }}"),
            ),
            (
                format!("{name}_curve"),
                format!("(t: f32) -> vec4f {{ return k_row_curve({i}, t); }}"),
            ),
            (
                format!("{name}_body"),
                format!("(p: vec2f, start: f32, end: f32) -> Body {{ return k_row_body({i}, p, start, end); }}"),
            ),
        ].into_iter().take(if curves { 5 } else { 3 }) {
            if !taken(&named) || named == *name {
                let _ = writeln!(source, "fn {named}{shape}");
            }
        }
    }
    if !header.models.is_empty() {
        source.push_str(&models(&header, has_scatter || has_bend, &taken));
    }
    if header.open > 0.0 {
        let _ = writeln!(source, "const K_LOOKS: i32 = {};", header.light.looks);
    }
    let _ = writeln!(source, "const K_ADD: bool = {};", header.add);
    let _ = writeln!(source, "const K_SHOW_CUT: bool = {};", header.show_cut);
    let _ = writeln!(source, "const K_MOST_WORK: u32 = {MAX_LOOP_WORK}u;");
    let _ = writeln!(source, "const K_SHOTS: bool = {};", header.shots);
    let _ = writeln!(source, "const K_INK: bool = {};", header.ink);
    let _ = writeln!(source, "const K_TILES: bool = {};", header.units.is_none());
    let _ = writeln!(source, "const K_SHARP: bool = {};", header.sharp);
    let light = &header.light;
    let [x, y, z] = sun;
    let _ = writeln!(source, "const K_SUN = vec3f({x:?}, {y:?}, {z:?});");
    // Letters just outside the picture still cast a shadow into it.
    let seen = if light.casts() { 1.8 } else { 1.0 };
    let _ = writeln!(source, "const K_SEEN: f32 = {seen:?};");
    source.push_str("fn k_cover(uv: vec2f, c: vec2f) -> f32 {\n");
    source.push_str(if header.spill {
        "    return 1.0;\n}\n"
    } else {
        // Each edge is a straight line on the canvas, and how far off it this pixel is follows from
        // the numbers of the line. Slopes of `uv` would not do: they run away near the horizon.
        "    let m = k_u.to_local;
    let at = m * vec3f(c, 1.0);
    // Past its horizon a floor would be behind the eye.
    if (at.z <= 1e-6) { return 0.0; }
    let low = k_u.reach.xy;
    let high = 1.0 + low;
    let ax = m[0] * k_u.res.z;
    let ay = m[1] * k_u.res.w;
    let low_x = ax.xy + low * ax.z;
    let low_y = ay.xy + low * ay.z;
    let high_x = high * ax.z - ax.xy;
    let high_y = high * ay.z - ay.xy;
    let low_step = max(sqrt(low_x * low_x + low_y * low_y), vec2f(1e-9));
    let high_step = max(sqrt(high_x * high_x + high_y * high_y), vec2f(1e-9));
    let inside = min((at.xy + low * at.z) / low_step, (high * at.z - at.xy) / high_step);
    // A side of a place reaches half a pixel on, or what is behind shines through where two meet.
    let over = select(0.5, 1.0, abs(m[0].z) + abs(m[1].z) > 1e-5);
    let d = clamp(inside + over, vec2f(0.0), vec2f(1.0));
    return d.x * d.y;\n}\n"
    });
    let before = source.matches('\n').count() as u32;
    source.push_str(&rename_steps(&code_in));
    source.push('\n');
    let own_lines = code.lines().count() as u32;
    // A liquid without a `step` remembers how far each place was carried, which keeps the picture
    // sharp however long it flows.
    let flows = has_force && !has_step;
    if flows {
        source.push_str(FLOWS);
    }
    let own_paint = frozen || has_paint || has_scatter || has_bend || has_world;
    if !own_paint {
        source.push_str(if flows {
            "fn paint(uv: vec2f) -> vec4f { return layer(origin(uv)); }\n"
        } else {
            "fn paint(uv: vec2f) -> vec4f { return state(uv); }\n"
        });
    }
    if has_fly && !has("scatter") {
        source.push_str("fn scatter(d: Dot) -> Dot { return d; }\n");
    }
    if has_bend {
        source.push_str(if has_paint {
            "fn surface(uv: vec2f) -> vec4f { return paint(uv); }\n"
        } else {
            "fn surface(uv: vec2f) -> vec4f { return k_shown(copy % 2.0, k_canvas(uv)); }\n"
        });
        // A `paint` that shows only a part of the picture on each copy needs less blur than the
        // whole picture at that size: where it read tells, and only those pixels run again. No
        // derivative may follow a `discard`, so a program with one keeps the first answer.
        source.push_str(if has_paint && !has("discard") {
            "fn k_surface(uv: vec2f) -> vec4f {
    k_seen = vec2f(0.0);
    let first = surface(uv);
    let x = dpdx(k_seen);
    let y = dpdy(k_seen);
    let less = k_blur_of(x, y);
    if (less < k_lod - 0.05 && dot(x, x) + dot(y, y) > 1e-12) {
        k_lod = less;
        return surface(uv);
    }
    return first;
}\n"
        } else {
            "fn k_surface(uv: vec2f) -> vec4f { return surface(uv); }\n"
        });
    }
    let mut on = Vec::new();
    // A place has its own light.
    let light = if has_world { Light::default() } else { *light };
    for (mark, wanted) in [
        ("staged", light.any()),
        ("lit", light.lit()),
        ("shadow", light.casts()),
        ("ball", light.ball.is_some()),
        ("focus", light.focus.is_some()),
        ("shutter", light.shutter > 0.0),
        ("fly", has_fly),
        ("tiles", has_scatter && header.units.is_none()),
        ("flat", !has_paint),
    ] {
        if wanted {
            on.push(mark);
        }
    }
    for (name, body) in blocks(ENTRIES, "//@ ") {
        let wanted = match name {
            "full" => true,
            "look" => !(has_scatter || has_bend || has_world),
            "paint" => !(has_scatter || has_bend || has_world) && header.open <= 0.0,
            "open" => header.open > 0.0,
            "step" => has_step || has_force,
            "step2" => has_step2,
            "force" => has_force,
            "dots" => has_scatter,
            "tiles" => has_scatter && header.units.is_none(),
            "letters" => has_scatter && header.units.is_some(),
            _ => has_bend,
        };
        if wanted && frozen {
            source.push_str(&marked(body, &on).replace("paint(uv)", "still(uv)"));
        } else if wanted {
            source.push_str(&marked(body, &on));
        }
    }
    let _ = writeln!(source, "const K_SPILL: bool = {};", header.spill);
    if header.open > 0.0 || !has_scatter && !has_bend {
        source.push_str(&fresh(&bare_in));
    }
    if has_world {
        source.push_str(&world(&header, &has));
    } else if light.any() {
        source.push_str(&stage(&light, &on, has_bend));
    }
    if has_scatter {
        source.push_str(&marked(part(if has_fly { "kept" } else { "still" }), &on));
    }
    if has_fly {
        source.push_str(part("tick"));
        source.push_str(part(match header.units {
            Some(_) => "tick_letters",
            None => "tick_tiles",
        }));
    }
    if crowds {
        source.push_str(part("crowd_seen"));
        source.push_str(part("crowd"));
    } else if idle_fly {
        source.push_str("var<private> dt: f32;\n");
        if !has("crowd") {
            source.push_str(part("crowd_seen"));
            source.push_str("fn crowd(d: Dot, radius: f32) -> Crowd { return Crowd(); }\n");
        }
    }

    let place = |line: Option<u32>, message: String| -> ProgramError {
        match line {
            Some(l) if l > before && l <= before + own_lines => {
                let line = source.lines().nth(l as usize - 1).unwrap_or("").trim();
                let replaced = own::replaced(line, &GIVEN);
                let text = own::shown(line);
                let shown: String = text.chars().take(90).collect();
                let mut hints = shapes_called(&message, &text);
                if !replaced.is_empty() {
                    let _ = write!(
                        hints,
                        "; `{}` is this program's own here, not kino's value",
                        replaced.join("`, `")
                    );
                }
                let message = if shown.is_empty() || message.contains('`') {
                    message
                } else {
                    format!("{message}, in `{shown}`")
                };
                ProgramError::at(l - before, message + &hints)
            }
            Some(l) if l > before + own_lines => ProgramError::new(format!(
                "a function has the wrong shape; write {} ({message})",
                match (frozen, has_world) {
                    (true, _) => STILL_SHAPE,
                    (_, true) => PLACES,
                    _ => SHAPES,
                }
            )),
            _ => ProgramError::new(message),
        }
    };
    let named: Vec<String> = (header.inputs.iter())
        .map(|one| format!("`{}(uv)`", one.name))
        .collect();
    let inputs_read = format!("; each input is read by its own name: {}", named.join(", "));
    let mut module = naga::front::wgsl::parse_str(&source).map_err(|e| {
        let line = e.location(&source).map(|l| l.line_number);
        let unknown = e.message().contains("no definition in scope");
        let said = e.message();
        let twice = said.strip_prefix("redefinition of `");
        let twice = twice.and_then(|rest| twice_named(code, &names, rest.split('`').next()?));
        let hint = if let Some(twice) = &twice {
            twice.as_str()
        } else if words.contains("gl_FragCoord") || words.contains("void") {
            "; this is GLSL, a program is WGSL"
        } else if unknown && !header.models.is_empty() && e.message().contains("_") {
            "; a model gives _solid(p, tall), _color(p, tall), _half(tall), _spot(k, tall), _spot_color(k) and _spot_normal(k) after its name"
        } else if unknown && !header.inputs.is_empty() {
            inputs_read.as_str()
        } else if !has_fly && has_scatter && e.message().contains("accessor") {
            "; `vel`, `spin`, `age`, `mem` and `solid` are there for `fn fly(d: Dot) -> Dot`"
        } else {
            ""
        };
        place(line, format!("{}{hint}", e.message()))
    })?;
    if !module.overrides.is_empty() {
        return Err(ProgramError::new(
            "`override` has no value here; use `const`, or `//! param` for a setting",
        ));
    }
    let work = limit_loops(&mut module, MAX_LOOP_WORK);
    if work > MAX_WORK {
        return Err(ProgramError::new(format!(
            "about {work} operations for every pixel (at most {MAX_WORK}): functions that call each other several times multiply; compute a value once and pass it on"
        )));
    }
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .map_err(|e| {
            // The first span is the whole function; the shortest one is the mistake itself.
            let line = e
                .spans()
                .filter(|(span, _)| span.is_defined())
                .min_by_key(|(span, _)| span.to_range().map_or(usize::MAX, |r| r.len()))
                .map(|(span, _)| span.location(&source).line_number);
            let mut text = e.as_inner().to_string();
            let mut cause = std::error::Error::source(e.as_inner());
            while let Some(inner) = cause {
                let _ = write!(text, ": {inner}");
                cause = inner.source();
            }
            place(line, plain_words(&text))
        })?;
    let steps = |name: &str| name.starts_with("fs_step") || name == "cs_fly";
    let stepped = reads(&module, &info, steps);
    let drawn = reads(&module, &info, |name| !steps(name));
    if crowds && looks_around(&module, &info) {
        return Err(ProgramError::new(
            "`crowd` works in `fly`, where the dots move: keep what `scatter` needs of it in `d.mem`",
        ));
    }
    let later = stepped.times.ahead != 0 && stepped.times.back == 0;
    for (bit, name) in [
        (binding::BEHIND, "behind"),
        (binding::PAST, if later { "after" } else { "before" }),
    ] {
        if stepped.bits & (1 << bit) != 0 {
            return Err(ProgramError::new(format!(
                "`{name}` works in paint, scatter and bend; `step` and `fly` remember through `was`"
            )));
        }
    }
    let mut times = drawn.times;
    times.shots = SHOTS[6..]
        .iter()
        .any(|name| words.contains(name) && !has(name));
    times.check(header.history)?;
    if frozen && drawn.bits & binding::STATES != 0 {
        return Err(ProgramError::new(
            "`still` cannot read `state` or `was`: under reduced motion no `step` runs",
        ));
    }
    if header.draws_still && !frozen {
        compile(&still_code(code))?;
    }
    header.world = has_world;
    header.depth = (stepped.bits | drawn.bits) & (1 << binding::DEPTH) != 0;
    header.see_through = header.shots
        || drawn.bits & (1 << binding::BEHIND) != 0
        || has_world
        || ((has_scatter || has_bend) && !header.keep);
    // Held still, it does not move with the music either.
    header.hears_sound = !header.only_still && uses(&module, &info, &SOUND);
    header.hears_beat = !header.only_still && uses(&module, &info, &BEAT);
    Ok(Program {
        has_step: has_step || has_force,
        has_step2,
        has_force,
        has_scatter,
        has_fly,
        crowds,
        has_bend,
        step_reads: stepped.bits,
        draw_reads: drawn.bits,
        step_moves: stepped.moves,
        draw_moves: drawn.moves,
        step_inks: stepped.inks,
        draw_inks: drawn.inks,
        step_rims: stepped.rims,
        draw_rims: drawn.rims,
        times,
        roams,
        header,
        module,
        info,
    })
}
