//! Named pieces of code that several programs share (`//! use ink`).
//!
//! A program stays one whole text: the pieces it uses are carried at its end, each after a line
//! `//! piece ink`. So everything that runs, copies, exports or remembers a program by its text
//! needs to know nothing about pieces, and the author's own lines keep their numbers.

use std::collections::BTreeSet;

use crate::ProgramError;
use crate::header::is_name;

/// The longest text all pieces of one program have together.
pub const MAX_CARRIED: usize = 48_000;

/// The words after `//! <word>` when `line` is such a line.
fn named<'c>(line: &'c str, word: &str) -> Option<std::str::SplitWhitespace<'c>> {
    let mut words = line.trim_start().strip_prefix("//!")?.split_whitespace();
    (words.next()?.trim_end_matches(':') == word).then_some(words)
}

/// The piece a line `//! piece ink` begins.
fn begins(line: &str) -> Option<&str> {
    named(line, "piece")?.next()
}

/// Where the first carried piece begins in `code`.
fn first_piece(code: &str) -> Option<usize> {
    let mut at = 0;
    for line in code.split_inclusive('\n') {
        if begins(line).is_some() {
            return Some(at);
        }
        at += line.len();
    }
    None
}

/// The lines of `code` on which a carried piece begins (1 is the first).
pub(crate) fn starts(code: &str) -> Vec<u32> {
    let lines = code.lines().enumerate();
    lines
        .filter_map(|(at, line)| begins(line).map(|_| at as u32 + 1))
        .collect()
}

/// What the author wrote, without the pieces it carries.
pub fn own_code(code: &str) -> &str {
    match first_piece(code) {
        Some(at) => code[..at].strip_suffix('\n').unwrap_or(&code[..at]),
        None => code,
    }
}

/// The pieces `code` carries: each one's name and text.
pub fn carried(code: &str) -> Vec<(&str, &str)> {
    let Some(mut rest) = first_piece(code).map(|at| &code[at..]) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    while let Some(name) = rest.lines().next().and_then(begins) {
        let body = rest.split_once('\n').map_or("", |(_, body)| body);
        let end = first_piece(body).unwrap_or(body.len());
        out.push((name, body[..end].trim_end()));
        rest = &body[end..];
    }
    out
}

/// The pieces `code` asks for with `//! use ink`, in order.
pub fn uses(code: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for name in code.lines().filter_map(|line| named(line, "use")).flatten() {
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// The author's part of `code` with every piece it uses after it, also those a piece uses itself,
/// each once. `Err`: the name of a piece `find` does not have.
pub fn with_pieces<'p>(
    code: &str,
    find: impl Fn(&str) -> Option<&'p str>,
) -> Result<String, String> {
    let own = own_code(code);
    let mut out = own.to_string();
    let mut wanted: Vec<String> = uses(own).into_iter().map(str::to_string).collect();
    let mut at = 0;
    while at < wanted.len() {
        let name = wanted[at].clone();
        let text = find(&name).ok_or_else(|| name.clone())?;
        out.push_str(&format!("\n//! piece {name}\n{}", text.trim_end()));
        for more in uses(text) {
            if !wanted.iter().any(|w| w == more) {
                wanted.push(more.to_string());
            }
        }
        at += 1;
    }
    Ok(out)
}

/// `code` as one text of its own that names no pieces, for a program that others are grown from.
pub fn inlined(code: &str) -> String {
    let mut seen = BTreeSet::new();
    let kept = code.lines().filter(|line| {
        if begins(line).is_some() || named(line, "use").is_some() {
            return false;
        }
        // The first line that declares a name is the one that counts.
        ["param", "input", "data"].iter().all(|word| {
            let name = named(line, word).and_then(|mut words| words.next());
            name.is_none_or(|name| seen.insert(name.to_string()))
        })
    });
    kept.collect::<Vec<_>>().join("\n")
}

/// A line of `code` in the author's words: "line 3", or "piece ink, line 2".
pub(crate) fn place(code: &str, line: u32) -> String {
    let before = code.lines().take(line as usize).enumerate();
    match before
        .filter_map(|(at, text)| Some((at as u32 + 1, begins(text)?)))
        .last()
    {
        Some((start, name)) if start < line => format!("piece {name}, line {}", line - start),
        _ => format!("line {line}"),
    }
}

/// `error` with its line counted inside the piece it is in.
pub(crate) fn placed(code: &str, error: ProgramError) -> ProgramError {
    let Some(line) = error.line else { return error };
    let place = place(code, line);
    match error.message.strip_prefix(&format!("line {line}: ")) {
        Some(said) if place.starts_with("piece") => ProgramError::new(format!("{place}: {said}")),
        _ => error,
    }
}

/// Reads the names of a `//! use` line.
pub(crate) fn read_use<'c>(
    line: u32,
    names: impl Iterator<Item = &'c str>,
    out: &mut Vec<(u32, String)>,
) -> Result<(), ProgramError> {
    let before = out.len();
    for name in names {
        if !is_name(name) {
            out.truncate(before);
            break;
        }
        out.push((line, name.to_string()));
    }
    if out.len() > before {
        return Ok(());
    }
    Err(ProgramError::at(
        line,
        "a piece of shared code reads `//! use ink`: the name it was saved under",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile;

    const INK: &str = "//! use grain\n//! param wet 0..1 = 0.5\nfn ink(uv: vec2f) -> vec4f {\n  return vec4f(wet * grain(uv));\n}\n";
    const GRAIN: &str = "fn grain(uv: vec2f) -> f32 { return fract(uv.x * 91.7); }";
    const PAINT: &str =
        "//! use ink\n//! param wet 0..1 = 0.9\nfn paint(uv: vec2f) -> vec4f { return ink(uv); }";

    fn find(name: &str) -> Option<&'static str> {
        [("ink", INK), ("grain", GRAIN)]
            .into_iter()
            .find_map(|(known, text)| (known == name).then_some(text))
    }

    #[test]
    fn a_program_carries_the_pieces_it_uses_once_and_gives_its_own_part_back() {
        let whole = with_pieces(PAINT, find).unwrap();
        let names: Vec<&str> = carried(&whole).iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["ink", "grain"]);
        assert_eq!(carried(&whole)[0].1, INK.trim_end());
        assert_eq!(own_code(&whole), PAINT);
        assert_eq!(with_pieces(&whole, find).unwrap(), whole);
        // Its settings are the program's, and the program's own line for one goes first.
        let header = compile(&whole).unwrap().header;
        assert_eq!(header.params.len(), 1);
        assert!(whole.contains("= 0.9") && inlined(&whole).contains("= 0.9"));
        compile(&inlined(&whole)).unwrap();
        assert_eq!(with_pieces("//! use foam\n", find), Err("foam".to_string()));
        let alone = compile(PAINT).unwrap_err().message;
        assert!(alone.contains("line 1") && alone.contains("ink"), "{alone}");
    }

    #[test]
    fn a_mistake_names_the_piece_and_its_line() {
        let bad = |ink: &'static str| {
            let whole = with_pieces(
                PAINT,
                |name| if name == "ink" { Some(ink) } else { find(name) },
            );
            compile(&whole.unwrap()).unwrap_err().message
        };
        let said = bad("fn ink(uv: vec2f) -> vec4f {\n  return vec4f(wett);\n}");
        assert!(said.starts_with("piece ink, line 2: "), "{said}");
        // A value of kino's that a piece has itself is the piece's own; outside it stays kino's.
        let own = "fn ink(uv: vec2f) -> vec4f { return vec4f(size + front(1.0)); }\nconst size = 2.0;\nfn front(a: f32) -> f32 { return a; }";
        let asks = PAINT.replace("ink(uv);", "ink(uv) * size.x * front(1.0);");
        let find_own = |name: &str| if name == "ink" { Some(own) } else { find(name) };
        compile(&with_pieces(&asks, find_own).unwrap()).unwrap();
        let own = with_pieces(&PAINT.replace("ink(uv)", "inky(uv)"), find).unwrap();
        let said = compile(&own).unwrap_err().message;
        assert!(said.starts_with("line 3: "), "{said}");

        // A piece may hold the whole shape. Beside a `solid` of the program's own it needs a name.
        let ball = |_: &str| Some("fn solid(p: vec3f) -> f32 { return length(p) - 300.0; }");
        compile(&with_pieces("//! use ball", ball).unwrap()).unwrap();
        let both = "//! use ball\nfn solid(p: vec3f) -> f32 { return 900.0 - p.y; }";
        let said = compile(&with_pieces(both, ball).unwrap())
            .unwrap_err()
            .message;
        for words in [
            "this program and its piece ball",
            "`ball_solid`",
            "own `solid`",
        ] {
            assert!(said.contains(words), "{said}");
        }
    }
}
