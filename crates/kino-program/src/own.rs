//! The names a program's writer picks. One that kino, WGSL or a later WGSL already has gets a mark
//! on the way in, so the program keeps its own and kino's code keeps kino's.

use std::collections::{BTreeMap, BTreeSet};

/// What a renamed name ends with. No message shows it (`shown`).
const MARK: &str = "__own";

/// WGSL's functions that a setting, input or function is easily named after.
const WGSL_OWN: [&str; 60] = [
    "abs",
    "acos",
    "acosh",
    "all",
    "any",
    "arrayLength",
    "asin",
    "asinh",
    "atan",
    "atan2",
    "atanh",
    "ceil",
    "clamp",
    "cos",
    "cosh",
    "cross",
    "degrees",
    "determinant",
    "distance",
    "dot",
    "dpdx",
    "dpdy",
    "exp",
    "exp2",
    "floor",
    "fma",
    "fract",
    "fwidth",
    "inverseSqrt",
    "ldexp",
    "length",
    "log",
    "log2",
    "max",
    "min",
    "mix",
    "modf",
    "normalize",
    "pow",
    "radians",
    "reflect",
    "refract",
    "round",
    "saturate",
    "select",
    "sign",
    "sin",
    "sinh",
    "smoothstep",
    "sqrt",
    "step",
    "tan",
    "tanh",
    "textureDimensions",
    "textureLoad",
    "textureSample",
    "textureSampleLevel",
    "transpose",
    "trunc",
    "unpack4x8unorm",
];

/// Words WGSL keeps for later: no program can use one as it is.
fn reserved(word: &str) -> bool {
    let all = naga::keywords::wgsl::RESERVED;
    // The words of the language itself come first in naga's list, up to this one.
    let later = all.iter().position(|w| *w == "NULL").unwrap_or(all.len());
    all[later..].contains(&word)
}

/// What a name stands for: where it is followed by a bracket, everywhere else, or both.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Function,
    Value,
    Type,
}

/// A name the program declares, in which part of its text (0 its own, then each piece).
pub(crate) struct Declared<'a> {
    pub name: &'a str,
    pub part: usize,
    pub kind: Kind,
}

/// One word of a program's text.
struct Word<'a> {
    at: usize,
    text: &'a str,
    line: u32,
    /// After a dot, or a field of a struct: another name than a function or value called the same.
    member: bool,
    /// A bracket follows.
    called: bool,
    /// `fn`, `const` or whatever stands before it.
    after: &'a str,
}

/// The words of `code` outside its comments.
fn words(code: &str) -> Vec<Word<'_>> {
    let bytes = code.as_bytes();
    let mut out: Vec<Word<'_>> = Vec::new();
    let (mut i, mut line, mut depth) = (0, 1, 0);
    // The last sign that is no space, and whether the brackets around are a struct's.
    let (mut last, mut fields) = (b' ', false);
    while i < bytes.len() {
        let (c, next) = (bytes[i], bytes.get(i + 1).copied());
        if depth > 0 || (c == b'/' && next == Some(b'*')) {
            match (c, next) {
                (b'/', Some(b'*')) => (depth, i) = (depth + 1, i + 1),
                (b'*', Some(b'/')) => (depth, i) = (depth - 1, i + 1),
                (b'\n', _) => line += 1,
                _ => {}
            }
            i += 1;
        } else if c == b'/' && next == Some(b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if c.is_ascii_alphanumeric() || c == b'_' {
            let at = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            // `1.0f` and `0x1f` are numbers.
            if !c.is_ascii_digit() {
                let follows = bytes[i..].iter().find(|b| !b.is_ascii_whitespace());
                let after = match last {
                    b'a'..=b'z' | b'>' => out.last().map_or("", |w| w.text),
                    _ => "",
                };
                fields |= after == "struct";
                out.push(Word {
                    at,
                    text: &code[at..i],
                    line,
                    member: last == b'.' || fields && after != "struct" && follows == Some(&b':'),
                    called: follows == Some(&b'('),
                    after,
                });
            }
            last = bytes[i - 1];
        } else {
            match c {
                b'\n' => line += 1,
                b'}' => fields = false,
                _ => {}
            }
            if !c.is_ascii_whitespace() {
                last = c;
            }
            i += 1;
        }
    }
    out
}

/// Which part of a program a line is in: 0 its own, then each piece it carries, which begin on
/// the lines `starts`.
pub(crate) fn part_of(starts: &[u32], line: u32) -> usize {
    starts.iter().filter(|start| **start <= line).count()
}

/// How the program declares the names it has at its top level.
pub(crate) fn kinds<'a>(
    code: &'a str,
    names: &[(u32, &'a str)],
    starts: &[u32],
) -> Vec<Declared<'a>> {
    let words = words(code);
    let kind = |line: u32, name: &str| {
        let word = words.iter().find(|w| w.line == line && w.text == name);
        match word.map_or("", |w| w.after) {
            "fn" => Kind::Function,
            "struct" | "alias" => Kind::Type,
            _ => Kind::Value,
        }
    };
    names
        .iter()
        .map(|(line, name)| Declared {
            name,
            part: part_of(starts, *line),
            kind: kind(*line, name),
        })
        .collect()
}

/// What `name` is called inside: `kinos` are the names of kino's own code.
pub(crate) fn inner(name: &str, kinos: &BTreeSet<&str>) -> String {
    let clashes = kinos.contains(name)
        || name.starts_with("k_")
        || name.starts_with("K_")
        || WGSL_OWN.contains(&name)
        || reserved(name);
    format!("{name}{}", if clashes { MARK } else { "" })
}

/// `code` with every declared name that kino or WGSL also has renamed as `inner` does. In a part
/// that does not declare it, one of kino's `given` values and one of WGSL's functions stay theirs.
pub(crate) fn renamed(
    code: &str,
    declared: &[Declared<'_>],
    starts: &[u32],
    (kinos, given): (&BTreeSet<&str>, &[&str]),
) -> String {
    let mut table: BTreeMap<&str, Vec<&Declared<'_>>> = BTreeMap::new();
    for one in declared {
        if inner(one.name, kinos) != one.name {
            table.entry(one.name).or_default().push(one);
        }
    }
    let mut out = String::with_capacity(code.len() + 256);
    let mut done = 0;
    for word in words(code) {
        let part = part_of(starts, word.line);
        let own = table.get(word.text).is_some_and(|all| {
            all.iter().any(|one| {
                let fits = match one.kind {
                    Kind::Function => word.called,
                    Kind::Value => !word.called,
                    Kind::Type => true,
                };
                let here = part == one.part
                    || !WGSL_OWN.contains(&word.text)
                        && (one.kind == Kind::Function || !given.contains(&word.text));
                fits && here
            })
        });
        if reserved(word.text) || own && !word.member {
            let end = word.at + word.text.len();
            out.push_str(&code[done..end]);
            out.push_str(MARK);
            done = end;
        }
    }
    out.push_str(&code[done..]);
    out
}

/// `text` as its writer knows it.
pub(crate) fn shown(text: &str) -> String {
    text.replace(MARK, "")
}

/// Which of `given` is the program's own on this renamed line.
pub(crate) fn replaced<'g>(line: &str, given: &[&'g str]) -> Vec<&'g str> {
    let words = words(line);
    let own = |name: &str| {
        let named = |w: &Word<'_>| w.text.strip_suffix(MARK) == Some(name);
        words.iter().any(named)
    };
    given.iter().copied().filter(|name| own(name)).collect()
}
