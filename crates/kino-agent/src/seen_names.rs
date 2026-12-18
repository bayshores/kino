//! The kino names a reference label's words stand for (backend/agent/seen-names.mjs
//! seenNameList), read by the deck when it deals from labeled references.
//!
//! seen_names.json holds the original's tables, written once from the JavaScript: `all` (the
//! effects, moves, ops and topics kino can name, in the original's order), `seenAs` (a phrase to
//! its names, in the original's key order), `loose` and `generic` (words too vague to match alone)
//! and `noMaker` (phrases kino has no maker for yet). Names kino cannot read are left out.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tables {
    ops: Vec<String>,
    all: Vec<String>,
    seen_as: Vec<(String, Vec<String>)>,
    loose: Vec<String>,
    generic: Vec<String>,
    no_maker: Vec<String>,
}

struct Names {
    ops: Vec<String>,
    all: Vec<String>,
    seen_as: Vec<(String, Vec<String>)>,
    by_key: HashMap<String, usize>,
    loose: HashSet<String>,
    generic: HashSet<String>,
    no_maker: Vec<String>,
}

static NAMES: LazyLock<Names> = LazyLock::new(|| {
    let tables: Tables =
        serde_json::from_str(include_str!("seen_names.json")).expect("seen_names.json is valid");
    let by_key = tables
        .seen_as
        .iter()
        .enumerate()
        .map(|(index, (key, _))| (key.clone(), index))
        .collect();
    Names {
        ops: tables.ops,
        all: tables.all,
        seen_as: tables.seen_as,
        by_key,
        loose: tables.loose.into_iter().collect(),
        generic: tables.generic.into_iter().collect(),
        no_maker: tables.no_maker,
    }
});

/// Lowercase, with every run of other characters as one space, trimmed ("Bloom!" is "bloom").
pub(crate) fn plain_words(query: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in query.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if gap && !out.is_empty() {
                out.push(' ');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    out
}

/// The bare kino names a label's words stand for, best first (seenNameList with its default ops).
pub(crate) fn seen_name_list(query: &str) -> Vec<String> {
    let names = &*NAMES;
    let text = plain_words(query);
    if text.is_empty() {
        return Vec::new();
    }
    let words: Vec<&str> = text.split(' ').filter(|word| word.len() > 2).collect();
    let joined = text.replace(' ', "-");
    let snake = text.replace(' ', "_");
    let mut found: Vec<String> = Vec::new();
    let add = |found: &mut Vec<String>, name: &str| {
        if !found.iter().any(|one| one == name) {
            found.push(name.to_string());
        }
    };
    let seen_as = |key: &str| {
        names
            .by_key
            .get(key)
            .map_or(&[][..], |index| names.seen_as[*index].1.as_slice())
    };
    for name in &names.all {
        if *name == joined || *name == snake {
            add(&mut found, name);
        }
    }
    for name in seen_as(&text) {
        add(&mut found, name);
    }
    let padded = format!(" {text} ");
    for (key, list) in &names.seen_as {
        if key.contains(' ') && padded.contains(&format!(" {key} ")) {
            for name in list {
                add(&mut found, name);
            }
        }
    }
    for word in words.iter().filter(|word| !names.loose.contains(**word)) {
        for name in seen_as(word) {
            add(&mut found, name);
        }
    }
    // Else a word that is a whole part of a name ("leaks" in light-leaks); ops are left out here.
    let no_maker = names
        .no_maker
        .iter()
        .any(|phrase| padded.contains(&format!(" {phrase} ")));
    if found.is_empty() && !no_maker {
        let open = words.iter().filter(|word| {
            word.len() > 3 && !names.loose.contains(**word) && !names.generic.contains(**word)
        });
        for word in open {
            for name in names.all.iter().filter(|name| !names.ops.contains(name)) {
                if name.split('-').any(|part| part == *word) {
                    add(&mut found, name);
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::seen_name_list;

    #[test]
    fn label_words_name_what_the_original_names() {
        let cases: [(&str, &[&str]); 9] = [
            ("Bloom!", &["glow", "overexpose", "light-shape"]),
            (
                "green outline traced on the figure",
                &["rim-light", "glow", "cut_out"],
            ),
            ("speed ramp into slow mo", &["speed-ramp", "clip-speed"]),
            ("crisp cutout edge", &["cut_out", "edge-lines", "rim-light"]),
            ("light leaks", &["light-leaks"]),
            ("dialogue over music", &["keep_line"]),
            ("dissolve", &["blur-dissolve"]),
            ("paper texture", &[]),
            ("whip pan", &["whip-pan"]),
        ];
        for (words, names) in cases {
            assert_eq!(seen_name_list(words), names, "{words}");
        }
        assert!(seen_name_list("  !! ").is_empty());
    }
}
