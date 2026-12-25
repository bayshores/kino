//! `library {topic:"search"}` and `{topic:"op", search}`: what kino has, by the words an agent
//! would use. Every word counts by itself, in names, fields, descriptions and the guides.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::effect_words::{MISSING, Missing, WORDS};
use super::*;

/// The most matches in one answer, and the most lines of one kind.
const MOST: usize = 8;
const MOST_OF_A_KIND: usize = 4;
/// The most characters shown of one match.
const SHOWN: usize = 200;
/// Words that say nothing about what is looked for.
const EMPTY_WORDS: &[&str] = &[
    "a", "an", "and", "add", "at", "by", "can", "do", "for", "from", "get", "how", "i", "in", "is",
    "it", "kino", "like", "make", "my", "of", "on", "or", "set", "so", "that", "the", "this", "to",
    "use", "want", "what", "with",
];

/// The layer fields agents look for most: name, a value, and the words they say for it.
const FIELDS: &[(&str, &str, &str)] = &[
    (
        "mediaOffset",
        "0.75",
        "trim or skip the start of a clip, video or sound: the in point, the second of its file it starts from",
    ),
    (
        "mediaSpeed",
        "0.5",
        "play a clip slower or faster: slow motion, speed up",
    ),
    (
        "mediaFreeze",
        "\"last\"",
        "hold or freeze the first or last frame of a clip",
    ),
    (
        "volume",
        "0.4",
        "how loud a sound or clip plays: quieter, louder, mute",
    ),
    (
        "radius",
        "24",
        "rounded corners of a box, picture or clip, in pixels",
    ),
    ("opacity", "0.5", "see-through, transparent, 0 to 1"),
    ("rotation", "10", "turn or tilt a layer, in degrees"),
    ("fill", "\"#ffcc00\"", "the color of a text or shape"),
    (
        "stroke",
        "\"#ffffff\"",
        "the color of an outline or border; strokeWidth is how thick",
    ),
    ("blur", "8", "blur or soften a layer, in pixels"),
    ("fontSize", "80", "bigger or smaller text"),
    ("fontWeight", "700", "bold or thin text"),
    (
        "textAlign",
        "\"center\"",
        "center text, or align it left or right in its box",
    ),
    (
        "letterSpacing",
        "5",
        "space between letters, tracking, a percentage of the font size",
    ),
    ("lineHeight", "1.2", "space between lines of text"),
    (
        "blendMode",
        "\"screen\"",
        "how a layer mixes with what is under it: multiply, screen, overlay",
    ),
];

/// What agents do with a whole project: its action, the words they say for it, and the call.
const CALLS: &[(&str, &str, &str)] = &[
    (
        "point at it",
        "select, cut out, isolate or recolor one person, thing or part of one (a face, hand, shirt, ball) in a video or photo by pointing at it",
        r##"edit {"ops":[{"op":"cut_out","layer":"<clip>","points":[["<x%>","<y%>"]]}]}"##,
    ),
    (
        "remove from footage",
        "remove, erase, delete or hide a person or object from a video or photo and fill in the background behind it",
        r##"edit {"ops":[{"op":"cut_out","layer":"<clip>","points":[["<x%>","<y%>"]],"output":"background"}]}"##,
    ),
    (
        "archive",
        "delete, remove or trash a project: it can be restored",
        r#"project {"action":"archive","id":"<id>"}"#,
    ),
    (
        "restore",
        "bring a deleted project back from the trash",
        r#"project {"action":"manage","options":{"resource":"trash","action":"restore","id":"<id>"}}"#,
    ),
];

/// One thing `library` has. `kind` is the topic that shows it by `name`.
struct Entry {
    kind: &'static str,
    name: String,
    text: String,
    name_words: Vec<String>,
    text_words: Vec<String>,
}

/// A word without its ending: "corners", "rounded" and "trimming" as "corner", "round", "trim".
fn stem(word: &str) -> String {
    let mut stem = word;
    for end in ["ing", "ed", "es", "s"] {
        if let Some(rest) = word.strip_suffix(end)
            && rest.len() >= 3
            && !rest.ends_with('s')
        {
            stem = rest;
            break;
        }
    }
    let mut stem = stem.to_string();
    let bytes = stem.as_bytes();
    if stem.len() >= 4
        && stem.len() < word.len()
        && bytes[bytes.len() - 1] == bytes[bytes.len() - 2]
    {
        stem.pop();
    }
    if stem.len() >= 4 && stem.ends_with('e') {
        stem.pop();
    }
    stem
}

/// The words of a text, with `mediaOffset` as itself and as "media" and "offset".
fn words(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for whole in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut part = String::new();
        let mut parts = 0;
        for c in whole.chars() {
            if c.is_ascii_uppercase() && part.ends_with(|c: char| c.is_ascii_lowercase()) {
                found.push(stem(&part));
                part.clear();
                parts += 1;
            }
            part.push(c.to_ascii_lowercase());
        }
        if !part.is_empty() {
            found.push(stem(&part));
        }
        if parts > 0 {
            found.push(stem(&whole.to_ascii_lowercase()));
        }
    }
    found
}

/// A guide's paragraphs and list items, each on one line. Code samples are left out.
fn passages(guide: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let (mut code, mut open) = (false, false);
    for line in guide.lines() {
        let text = line.trim();
        if text.starts_with("```") {
            code = !code;
        }
        if code || text.is_empty() || text.starts_with(['#', '`', '{', '|']) {
            open = false;
            continue;
        }
        let item = text.strip_prefix("- ");
        match found.last_mut().filter(|_| open && item.is_none()) {
            Some(last) => {
                last.push(' ');
                last.push_str(text);
            }
            None => found.push(item.unwrap_or(text).to_string()),
        }
        open = true;
    }
    found
}

fn entries() -> &'static [Entry] {
    static ENTRIES: OnceLock<Vec<Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        let mut all = Vec::new();
        let mut put = |kind, name: &str, text: String| {
            all.push(Entry {
                kind,
                name: name.to_string(),
                name_words: words(name),
                text_words: words(&text),
                text,
            });
        };
        for (name, value, about) in FIELDS {
            put(
                "field",
                name,
                format!("{about}: properties:{{\"{name}\":{value}}}"),
            );
        }
        for (name, about, call) in CALLS {
            put("call", name, format!("{about}: {call}"));
        }
        for op in all_known_ops() {
            let (fields, note) = op_rows().get(op).cloned().unwrap_or_default();
            let help = scene_op_help(op).unwrap_or_default();
            put("op", op, format!("{fields} {note} {help}").trim().into());
        }
        for sheet in SHEETS.iter() {
            let text = format!("{} {} {}", sheet.about, sheet.fits, sheet.tags.join(", "));
            put("moves", &sheet.name, text);
        }
        for effect in effects() {
            let said = WORDS.iter().find(|(key, _)| *key == effect.key);
            let said = said.map_or("", |(_, words)| words);
            put(
                "effects",
                &effect.key,
                format!("{}, {}: {said}", effect.label, effect.group),
            );
        }
        for (id, name, kind) in PRESETS {
            put("presets", id, format!("{name}, {kind}"));
        }
        for (name, about) in TRANSITIONS {
            put("transitions", name, about.to_string());
        }
        for (name, about) in EASINGS {
            put("easings", name, about.to_string());
        }
        for look in LOOK_NAMES {
            put("looks", look, String::new());
        }
        for recipe in recipe_names() {
            put("recipes", recipe, String::new());
        }
        for rule in RULES.iter().filter(|rule| !rule.unlisted) {
            put("rules", rule.code, rule.summary.to_string());
        }
        for (name, guide) in GUIDES {
            for passage in passages(guide) {
                put("guide", name, passage);
            }
        }
        all
    })
}

/// How well a word asked for is one of `have`: whole, or the start of a longer one.
fn meets(asked: &str, have: &[String]) -> f64 {
    if have.iter().any(|word| word == asked) {
        1.0
    } else if asked.len() >= 4 && have.iter().any(|word| word.starts_with(asked)) {
        0.6
    } else {
        0.0
    }
}

/// The entries that hold the words, best first. A rare word counts more than a common one, a name
/// more than its text, and a short text more than a long one.
fn best(asked: &[String], kind: Option<&str>) -> Vec<&'static Entry> {
    let of_kind = |entry: &&Entry| kind.is_none_or(|kind| kind == entry.kind);
    let all: Vec<&Entry> = entries().iter().filter(of_kind).collect();
    let mut scores = vec![0.0; all.len()];
    let mut met = vec![0.0; all.len()];
    for word in asked {
        let hits: Vec<(f64, f64)> = (all.iter())
            .map(|entry| {
                (
                    meets(word, &entry.name_words),
                    meets(word, &entry.text_words),
                )
            })
            .collect();
        let holding = hits.iter().filter(|(name, text)| name + text > 0.0).count();
        let rare = (1.0 + all.len() as f64 / holding.max(1) as f64).ln();
        for (at, (name, text)) in hits.into_iter().enumerate() {
            let long = (1.0 + all[at].text_words.len() as f64 / 60.0).sqrt();
            scores[at] += (3.0 * name + 2.0 * text / long) * rare;
            met[at] += name.max(text);
        }
    }
    let for_sound = is_for_sound(asked);
    for (at, entry) in all.iter().enumerate() {
        // Holding more of the words counts. What can be used at once comes before
        // a guide to read, and a rule is what `check` looks at, not a way to do it.
        scores[at] *= met[at] / asked.len() as f64;
        scores[at] *= match entry.kind {
            "field" | "call" => 1.5,
            "rules" if kind.is_none() => 0.4,
            "guide" => 0.6,
            "effects" | "moves" if for_sound => 0.3,
            _ => 1.0,
        };
    }
    let top = scores.iter().copied().fold(0.0, f64::max);
    let mut order: Vec<usize> = (0..all.len())
        .filter(|at| scores[*at] > 0.0 && scores[*at] >= top * 0.35)
        .collect();
    order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
    let mut taken: HashMap<&str, usize> = HashMap::new();
    let most = if kind.is_some() { MOST } else { MOST_OF_A_KIND };
    (order.into_iter().map(|at| all[at]))
        .filter(|entry| {
            let count = taken.entry(entry.kind).or_default();
            *count += 1;
            *count <= most
        })
        .take(MOST)
        .collect()
}

/// The part of a text that holds most of the words asked for.
fn part(text: &str, asked: &[String]) -> String {
    let pieces: Vec<&str> = text.split_whitespace().collect();
    let hits: Vec<bool> = (pieces.iter())
        .map(|piece| {
            let have = words(piece);
            asked.iter().any(|word| meets(word, &have) > 0.0)
        })
        .collect();
    let mut found = (0, 0, 0);
    for from in 0..pieces.len() {
        let (mut to, mut long, mut held) = (from, 0, 0);
        while to < pieces.len() && long + pieces[to].chars().count() < SHOWN {
            long += pieces[to].chars().count() + 1;
            held += usize::from(hits[to]);
            to += 1;
        }
        if held > found.2 || from == 0 {
            found = (from, to, held);
        }
    }
    let (from, to, _) = found;
    // Some words before the first one asked for, so that the part reads.
    let first = (from..to).find(|at| hits[*at]).unwrap_or(from);
    let from = if to == pieces.len() {
        from
    } else {
        from.max(first.saturating_sub(8))
    };
    let before = if from > 0 { "... " } else { "" };
    let after = if to < pieces.len() { " ..." } else { "" };
    format!("{before}{}{after}", pieces[from..to].join(" "))
}

/// Whether the words ask for something to hear: no effect to see is the answer then.
fn is_for_sound(asked: &[String]) -> bool {
    let heard = ["sound", "sfx", "audio"].map(|word| words(word).remove(0));
    asked.iter().any(|word| heard.contains(word))
}

/// The effect asked for that kino has no ready one of: the one with the longest phrase that is all
/// asked for. An effect whose name is asked for as it is comes first.
fn not_made(asked: &[String]) -> Option<&'static Missing> {
    let held = |phrase: &str| {
        let phrase = words(phrase);
        (phrase.iter().all(|word| asked.contains(word))).then_some(phrase.len())
    };
    let longest = |one: &Missing| one.words.iter().filter_map(|phrase| held(phrase)).max();
    let (length, one) = (MISSING.iter().filter_map(|one| Some((longest(one)?, one))))
        .reduce(|a, b| if b.0 > a.0 { b } else { a })?;
    // An effect that holds more of what is asked is the ready one.
    let holds_all = |entry: &Entry| {
        let holds = |word| entry.name_words.contains(word) || entry.text_words.contains(word);
        entry.kind == "effects" && asked.iter().all(holds)
    };
    let is_ready = asked.len() > length && entries().iter().any(holds_all);
    (!is_ready && !is_for_sound(asked)).then_some(one)
}

/// What a search answers: the best matches by name, each with the part that holds the words.
pub(super) fn answer(search: &str, kind: Option<&str>) -> ToolResponse {
    let mut asked = words(search);
    asked.retain(|word| !EMPTY_WORDS.contains(&word.as_str()));
    asked.sort();
    asked.dedup();
    let mut found = best(&asked, kind);
    let not_made = not_made(&asked).filter(|_| kind.is_none_or(|kind| kind == "effects"));
    if let Some(one) = not_made {
        // The closest one leads, then the other ready effects and moves: a guide that holds the
        // word says nothing of how it looks.
        let is_closest = |entry: &Entry| (entry.kind, entry.name.as_str()) == one.closest;
        found.retain(|entry| matches!(entry.kind, "effects" | "moves") && !is_closest(entry));
        found.splice(0..0, entries().iter().find(|entry| is_closest(entry)));
    }
    let data: Vec<Value> = (found.iter())
        .map(|entry| {
            let text = part(&entry.text, &asked);
            json!({ "topic": entry.kind, "name": entry.name, "text": text })
        })
        .collect();
    let Some(first) = found.first() else {
        let text = format!(
            "Nothing found for \"{search}\". Say what you want to see or change in a few plain words, or list what there is."
        );
        return ToolResponse::ok(
            json!({ "topic": "search", "query": search, "found": [] }),
            text,
        )
        .with_next(if kind.is_some() {
            r#"library {"topic":"op"}"#
        } else {
            r#"library {"topic":"topics"}"#
        });
    };
    let mut text = not_made.map_or(String::new(), |one| {
        let ((_, closest), how) = (one.closest, one.how);
        format!(
            "kino has no ready {} yet. Closest is {closest}: {how}.\n",
            one.name
        )
    });
    text.push_str(&format!(
        "Best matches for \"{search}\" (a field goes in update_layer's properties, a call is sent as it is; read any other: library {{topic, name}}):"
    ));
    for one in &data {
        let [topic, name, part] =
            ["topic", "name", "text"].map(|key| one[key].as_str().unwrap_or(""));
        text.push_str(&format!("\n- {topic} {name}"));
        if !part.is_empty() {
            text.push_str(&format!(": {part}"));
        }
    }
    ToolResponse::ok(
        json!({ "topic": "search", "query": search, "found": data,
            "notMade": not_made.map(|one| one.name) }),
        text,
    )
    .with_next(next_call(first))
}

/// The call that uses or shows a match.
fn next_call(entry: &Entry) -> String {
    let listed = |list: &'static [(&str, &str, &str)]| list.iter().find(|one| one.0 == entry.name);
    match entry.kind {
        "field" => listed(FIELDS).map(|(name, value, _)| {
            format!(
                "edit {{\"ops\":[{{\"op\":\"update_layer\",\"layer\":\"<layer>\",\"properties\":{{\"{name}\":{value}}}}}]}}"
            )
        }),
        "call" => listed(CALLS).map(|(_, _, call)| (*call).to_string()),
        _ => None,
    }
    .unwrap_or_else(|| format!("library {}", json!({ "topic": entry.kind, "name": entry.name })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_words_find_the_field_the_op_or_the_guide() {
        for (search, wanted) in [
            ("trim clip", "field mediaOffset"),
            ("video layer source in point trim", "field mediaOffset"),
            ("fade text in", "presets fade-in"),
            ("rounded corners", "field radius"),
            ("blur", "presets blur"),
            ("shadow", "presets shadow"),
            ("slow motion", "field mediaSpeed"),
            ("quieter music", "field volume"),
            ("select one person in a group", "call point at it"),
            ("recolor a shirt", "call point at it"),
            ("remove a person from a video", "call remove from footage"),
        ] {
            let found = answer(search, None);
            assert!(found.text.contains(wanted), "{search}: {}", found.text);
            assert!(found.text.len() < 2_400, "{search}: {}", found.text.len());
        }
        let next = |search: &str| answer(search, None).next.unwrap_or_default();
        assert!(next("trim clip").contains(r#""properties":{"mediaOffset":0.75}"#));
        assert!(
            next("fade text in").contains("fade-in"),
            "{}",
            next("fade text in")
        );
        for search in [
            "delete a project",
            "delete a project trash",
            "remove project",
        ] {
            let found = next(search);
            assert!(found.contains(r#""action":"archive""#), "{search}: {found}");
        }
        let ops = answer("font for all titles", Some("op"));
        assert!(ops.text.contains("- op set_font"), "{}", ops.text);
        assert!(!ops.text.contains("- guide"), "{}", ops.text);
        let nothing = answer("zzqx", None);
        assert!(
            nothing.text.starts_with("Nothing found"),
            "{}",
            nothing.text
        );
    }

    #[test]
    fn plain_words_find_an_effect_or_say_there_is_none() {
        for (search, wanted) in [
            ("make it look dreamy", "effects color-look"),
            ("neon sign", "effects glow"),
            ("old film", "effects film-burn"),
            ("censor his face", "effects pixelate"),
            ("miniature town", "effects focus-band"),
            ("sunbeams through the trees", "effects light-rays"),
            ("earthquake", "effects wiggle"),
            ("ghost trail behind her", "effects echo"),
            ("it disintegrates", "effects noise-mask"),
            ("underwater", "effects fluid-warp"),
            ("green screen", "effects color-remover"),
            ("lens flare", "effects lens-flare"),
            ("rain", "effects rain"),
            ("the car explodes", "effects explosion"),
            ("boom", "effects explosion"),
            ("flames", "effects fire"),
            ("smoke from the chimney", "effects smoke"),
            ("freeze frame", "field mediaFreeze"),
            ("water ripple", "effects ripple"),
            ("burning film", "effects film-burn"),
            ("explosion sound effect", "guide sound"),
            ("text wave", "field textAlign"),
        ] {
            let found = answer(search, None);
            let first = found.text.split("\n- ").nth(1).unwrap_or_default();
            let text = &found.text;
            assert!(first.starts_with(wanted), "{search}: {text}");
            assert_eq!(found.data["notMade"], Value::Null, "{search}: {text}");
        }
        for (search, name, closest) in [
            ("old tape", "VHS tape", "effects rgb-shift"),
            ("a portal opens behind them", "portal", "effects twirl"),
            ("water splash", "water splash", "effects ripple"),
            ("muzzle flash", "muzzle flash", "moves flash"),
            ("hologram", "hologram", "effects edge-lines"),
        ] {
            let found = answer(search, None);
            let text = &found.text;
            assert_eq!(found.data["notMade"], name, "{search}: {text}");
            assert!(
                text.starts_with(&format!("kino has no ready {name} yet")),
                "{text}"
            );
            let first = text.split("\n- ").nth(1).unwrap_or_default();
            assert!(first.starts_with(closest), "{search}: {text}");
            assert!(!text.contains("- guide") && text.len() < 2_400, "{text}");
        }
        // Every effect has its words, and every closest one is there.
        for effect in effects() {
            assert!(
                WORDS.iter().any(|(key, _)| *key == effect.key),
                "{}",
                effect.key
            );
        }
        for (key, _) in WORDS {
            assert!(effects().iter().any(|effect| effect.key == *key), "{key}");
        }
        for one in MISSING {
            let there = |entry: &Entry| (entry.kind, entry.name.as_str()) == one.closest;
            assert!(entries().iter().any(there), "{}", one.name);
        }
    }

    #[test]
    fn every_field_a_search_names_is_one_an_edit_takes() {
        let unknown = ("noSuchField", "1", "");
        for (name, value, _) in FIELDS.iter().chain([&unknown]) {
            let value: Value = serde_json::from_str(value).expect("a value");
            for kind in ["video", "text"] {
                let kind = serde_json::from_value(json!(kind)).expect("a type");
                let mut doc = kino_schema::create_document();
                doc.scenes[0].layers = vec![kino_schema::create_layer_with_id(kind, "one")];
                let op =
                    json!({ "op": "update_layer", "layer": "one", "properties": { *name: value } });
                let codes = kino_store::AgentCodes::default();
                let mut refs = crate::refs::RefResolver::new(&doc, &codes);
                let scene = doc.scenes[0].id.clone();
                let taken =
                    crate::translate::translate_operations_all(&doc, &mut refs, &scene, &[op]);
                assert_eq!(
                    taken.is_ok(),
                    *name != unknown.0,
                    "{name}: {:?}",
                    taken.err()
                );
            }
        }
    }

    #[test]
    fn everything_a_search_names_can_be_read_by_that_name() {
        for (name, text) in GUIDES {
            let guide = topic_guide(Some(name)).expect("a guide");
            assert_eq!(guide.text, text.trim_end(), "{name}");
        }
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../skills/kino/references");
        for file in std::fs::read_dir(folder).expect("the guides") {
            let path = file.expect("a file").path();
            let name = path.file_stem().expect("a name").to_string_lossy();
            // The fields are what `op` answers, one op at a time.
            if name != "fields" {
                let guide = topic_guide(Some(&name)).expect("a guide");
                assert_eq!(guide.data["name"], json!(name));
            }
        }
        for (name, _) in TRANSITIONS {
            let one = topic_transitions(name).expect("a transition");
            assert!(one.text.contains(name), "{name}");
        }
    }
}
