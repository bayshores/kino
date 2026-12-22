//! Recommends moves for storyboard shots and enforces the board stop's `move_needed` gate:
//! a screen recording gets a UI move, a
//! typed prompt a typing move, a name a type move, and so on, each with the reference moment it
//! copies. Most shots are a plain cut on the voice or the beat, so only the key beats (the hook,
//! the reveal and the payoff) need a designed move; once the board uses a device, a shot of the
//! same kind is offered that device again (a motif). Pure: the same board and file names always
//! give the same picks.

use std::collections::HashMap;
use std::sync::LazyLock;

use kino_schema::{BoardMove, BoardMoveKind, BoardShot, BoardSound, BoardSubject, BoardText};
use regex_lite::Regex;
use serde_json::Value;

/// One move a shot could take: the board's move {kind, name, ref}, and a few words said after the name.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Pick {
    pub kind: String,
    pub name: String,
    pub reference: String,
    pub note: String,
}

fn pick(kind: &str, name: &str, reference: &str, note: &str) -> Pick {
    Pick {
        kind: kind.to_string(),
        name: name.to_string(),
        reference: reference.to_string(),
        note: note.to_string(),
    }
}

// A plain cut, no designed move: the board's move {none:"cut"}. The default for most shots.
fn cut() -> Pick {
    pick("cut", "cut", "", "on the voice or the beat")
}

// The moves for each kind of shot, best first.
fn shot_picks(kind: &str) -> Vec<Pick> {
    match kind {
        "screen" => vec![
            pick("ui", "ui-plane", "agent-launch@21.95", ""),
            pick("ui", "build-in", "agent-launch@12.0", "after split_image"),
            pick("ui", "cursor", "calendar-launch@0.95", "click"),
        ],
        "device" => vec![
            pick("transition", "carry", "app-launch@16.4", "into the screen"),
            pick("transition", "zoom-through", "phone-film@7.27", ""),
        ],
        "prompt" => vec![
            pick("type", "type-on", "agent-launch@6.25", ""),
            pick("type", "rewrite", "agent-launch@22.5", ""),
            pick("type", "stream", "calendar-launch@18.6", ""),
        ],
        "voice" => vec![
            pick("type", "caption-words", "phone-film@4.4", "small grouped"),
            pick("type", "status-line", "phone-film@4.4", ""),
            pick("type", "accent-hit", "suite-ad@19.5", "on the key word"),
        ],
        "list" => vec![pick("ui", "roll", "app-launch@28.27", "")],
        "name" => vec![
            pick("type", "assemble", "suite-ad@23.3", ""),
            pick("type", "decode", "agent-launch@29.73", ""),
            pick("type", "light-sweep", "agent-launch@46.0", ""),
        ],
        "end" => vec![pick(
            "type",
            "logo-settle",
            "agent-launch@50.4",
            "as a quiet end",
        )],
        "change" => vec![
            pick("transition", "whip", "calendar-launch@19.95", ""),
            pick("transition", "zoom-through", "phone-film@7.27", ""),
            pick("transition", "carry", "app-launch@16.4", ""),
        ],
        "footage" => vec![
            pick("camera", "window-punch-in", "phone-film@3.13", ""),
            pick("camera", "frame", "agent-launch@11.25", "reframe"),
        ],
        _ => Vec::new(),
    }
}

// How the refusal names each kind of shot.
fn kind_word(kind: &str) -> &'static str {
    match kind {
        "screen" => "app recording",
        "still" => "app still",
        "device" => "phone footage",
        "prompt" => "typed prompt",
        "voice" => "spoken line",
        "list" => "list",
        "name" => "name",
        "end" => "last shot",
        "change" => "shot change",
        _ => "footage",
    }
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("move pick pattern")
}

// A file whose name says it is a screen recording or screenshot.
static SCREEN_NAME: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)screen|recording|\brec\b|capture|screencast"));
static IMAGE: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\.(png|jpe?g|webp|gif|heic|avif|bmp|tiff?)$"));
static APP_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)\b(app|apps|screen|screens|ui|dashboard|interface|website|web page|inbox|editor|settings|desktop|browser|screenshot)\b",
    )
});
static DEVICE_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)\b(phone|iphone|device|laptop|tablet|holding|holds|hands?|scroll(?:s|ing)?|taps?)\b",
    )
});
static PROMPT_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)\b(types?|typed|typing|prompt|asks?|search(?:es)?|query|command|request)\b")
});
static VOICE_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)\b(says?|said|voice|voiceover|spoken|speaks?|narrat\w*|vo|talks?)\b")
});
static LIST_WORDS: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\b(list|items|features|steps|one after another)\b"));
static NAME_WORDS: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\b(logo|wordmark|title|brand|product name|name card)\b"));
static REVEAL_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)\b(reveal\w*|introduc\w*|meet|finally|launch\w*|unveil\w*|here(?:'s| is))\b")
});

fn has(src: &str) -> bool {
    src != "none"
}

fn is_image(src: &str, name: Option<&str>) -> bool {
    IMAGE.is_match(name.unwrap_or("")) || IMAGE.is_match(src)
}

/// "none", "screen", "still" or "footage" for a shot's media src and its file name.
fn media_kind(src: &str, name: Option<&str>) -> &'static str {
    if !has(src) {
        return "none";
    }
    if SCREEN_NAME.is_match(name.unwrap_or(src)) {
        return "screen";
    }
    if is_image(src, name) {
        "still"
    } else {
        "footage"
    }
}

// The words a shot holds: its on-screen text, its subject, its why and its sound.
fn words_of(shot: &BoardShot) -> String {
    let text = match &shot.text {
        BoardText::Spec(spec) => spec.text.as_str(),
        BoardText::None(_) => "",
    };
    let subject = match &shot.subject {
        BoardSubject::Detail(detail) => detail.what.as_str(),
        BoardSubject::None(_) => "",
    };
    let sound = match &shot.sound {
        BoardSound::Spec(spec) => spec.what.as_deref().unwrap_or(""),
        BoardSound::None(_) => "",
    };
    [text, subject, shot.why.as_str(), sound].join(" \u{b7} ")
}

fn line_of(shot: &BoardShot) -> &str {
    match &shot.text {
        BoardText::Spec(spec) => spec.text.trim(),
        BoardText::None(_) => "",
    }
}

fn names_it(shot: &BoardShot) -> bool {
    let line = line_of(shot);
    NAME_WORDS.is_match(&words_of(shot))
        || (!has(&shot.media) && !line.is_empty() && line.split_whitespace().count() <= 3)
}

fn shows_app(shot: &BoardShot, name: Option<&str>) -> bool {
    media_kind(&shot.media, name) == "screen"
        || (has(&shot.media) && APP_WORDS.is_match(&words_of(shot)))
}

// A line in straight or curly double quotes (/^["“].+["”]$/).
fn quoted(line: &str) -> bool {
    let chars: Vec<char> = line.chars().collect();
    chars.len() >= 3
        && ['"', '\u{201c}'].contains(&chars[0])
        && ['"', '\u{201d}'].contains(&chars[chars.len() - 1])
        && !chars[1..chars.len() - 1]
            .iter()
            .any(|c| ['\n', '\r', '\u{2028}', '\u{2029}'].contains(c))
}

/// A shot's neighbors and file names (shotKinds' context).
#[derive(Default, Clone, Copy)]
struct Context<'a> {
    name: Option<&'a str>,
    prev: Option<&'a BoardShot>,
    next: Option<&'a BoardShot>,
    prev_name: Option<&'a str>,
    next_name: Option<&'a str>,
    last: bool,
}

/// The kinds of `shot`, best first, and the word the refusal names it by (shotKinds).
fn shot_kinds(shot: &BoardShot, context: &Context) -> (Vec<&'static str>, &'static str) {
    let media = media_kind(&shot.media, context.name);
    let words = words_of(shot);
    let line = line_of(shot);
    let screen = shows_app(shot, context.name);
    let mut kinds = Vec::new();
    if context.last {
        kinds.push("end");
    }
    // A typed request is typed even inside an app recording, so it comes first.
    if PROMPT_WORDS.is_match(&words) || quoted(line) || line.ends_with('?') {
        kinds.push("prompt");
    }
    if screen {
        kinds.push("screen");
    }
    let near_app = context
        .prev
        .is_some_and(|prev| shows_app(prev, context.prev_name))
        || context
            .next
            .is_some_and(|next| shows_app(next, context.next_name));
    if !screen && media == "footage" && DEVICE_WORDS.is_match(&words) && near_app {
        kinds.push("device");
    }
    if VOICE_WORDS.is_match(&words) {
        kinds.push("voice");
    }
    let parts = line
        .split([',', '\u{b7}', '/', '\n'])
        .filter(|part| !part.trim().is_empty())
        .count();
    if LIST_WORDS.is_match(&words) || parts >= 3 {
        kinds.push("list");
    }
    if NAME_WORDS.is_match(&words)
        || (media == "none" && !line.is_empty() && line.split_whitespace().count() <= 3)
    {
        kinds.push("name");
    }
    // Footage with nothing else to build on: a transition from the shot before, else a camera move.
    if !kinds.iter().any(|kind| *kind != "end") {
        kinds.push(if media == "none" {
            "name"
        } else if context.prev.is_some_and(|prev| has(&prev.media)) {
            "change"
        } else {
            "footage"
        });
    }
    let word = if kinds[0] == "screen" && is_image(&shot.media, context.name) {
        kind_word("still")
    } else {
        kind_word(kinds[0])
    };
    (kinds, word)
}

// The roles where a designed move earns its place. "end" (the last shot after the spine's payoff)
// is named but is not one: a quiet end or a plain cut is right there.
const KEY_ROLES: [&str; 3] = ["hook", "reveal", "payoff"];

// The spine's payoff beat (the last one with a time range), or None.
fn payoff_of(spine: Option<&Value>) -> Option<(f64, f64)> {
    spine?
        .as_array()?
        .iter()
        .filter_map(|beat| {
            let (from, to) = (beat["from"].as_f64()?, beat["to"].as_f64()?);
            (beat["role"] == "payoff" && to > from).then_some((from, to))
        })
        .next_back()
}

// The shots (after the first) inside the payoff beat: those whose middle is in it, else the one
// that holds its start.
fn payoff_shots(shots: &[BoardShot], beat: Option<(f64, f64)>) -> Vec<usize> {
    let Some((from, to)) = beat else {
        return Vec::new();
    };
    let timed: Vec<usize> = (1..shots.len())
        .filter(|index| shots[*index].cue.is_finite() && shots[*index].dur > 0.0)
        .collect();
    let inside: Vec<usize> = timed
        .iter()
        .copied()
        .filter(|index| {
            let middle = shots[*index].cue + shots[*index].dur / 2.0;
            middle >= from && middle < to
        })
        .collect();
    if !inside.is_empty() {
        return inside;
    }
    timed
        .into_iter()
        .find(|index| shots[*index].cue <= from && shots[*index].cue + shots[*index].dur > from)
        .into_iter()
        .collect()
}

/// Each shot's role: "hook" (the first), "payoff" (the last), "reveal" (the first shot between
/// them that says so, names the product, or first shows the app), else None. With a spine holding
/// a timed payoff beat, the shots inside it are the payoff and the last shot after it is "end".
fn shot_roles(
    shots: &[BoardShot],
    names: &HashMap<String, String>,
    spine: Option<&Value>,
) -> Vec<Option<&'static str>> {
    let mut roles: Vec<Option<&'static str>> = vec![None; shots.len()];
    if shots.is_empty() {
        return roles;
    }
    roles[0] = Some("hook");
    let payoffs = payoff_shots(shots, payoff_of(spine));
    for index in &payoffs {
        roles[*index] = Some("payoff");
    }
    let last = shots.len() - 1;
    if shots.len() > 1 && roles[last].is_none() {
        roles[last] = Some(if payoffs.is_empty() { "payoff" } else { "end" });
    }
    // The reveal comes between the hook and the payoff.
    let before = roles
        .iter()
        .position(|role| *role == Some("payoff"))
        .unwrap_or(last);
    let middle: Vec<usize> = (1..before.max(1)).collect();
    let name = |index: usize| names.get(&shots[index].media).map(String::as_str);
    let reveal = middle
        .iter()
        .copied()
        .find(|index| REVEAL_WORDS.is_match(&words_of(&shots[*index])))
        .or_else(|| {
            middle
                .iter()
                .copied()
                .find(|index| names_it(&shots[*index]))
        })
        .or_else(|| {
            middle.iter().copied().find(|index| {
                shows_app(&shots[*index], name(*index))
                    && !(0..*index).any(|before| shows_app(&shots[before], name(before)))
            })
        });
    if let Some(reveal) = reveal {
        roles[reveal] = Some("reveal");
    }
    roles
}

fn kind_text(kind: BoardMoveKind) -> &'static str {
    match kind {
        BoardMoveKind::Type => "type",
        BoardMoveKind::Transition => "transition",
        BoardMoveKind::Camera => "camera",
        BoardMoveKind::Ui => "ui",
        BoardMoveKind::Drawn => "drawn",
    }
}

/// A shot's picks: the word it is named by and up to 3 picks, best first (picksFor).
struct Picks {
    word: &'static str,
    picks: Vec<Pick>,
    role: Option<&'static str>,
}

fn picks_for(
    shot: &BoardShot,
    context: &Context,
    role: Option<&'static str>,
    motif: Option<Pick>,
) -> Picks {
    let (kinds, word) = shot_kinds(shot, context);
    // Taken in turns from each kind (the best of each first), so a shot that is two things is offered both.
    let lists: Vec<Vec<Pick>> = kinds.iter().map(|kind| shot_picks(kind)).collect();
    let rounds = lists.iter().map(Vec::len).max().unwrap_or(0);
    let turns = (0..rounds).flat_map(|round| {
        lists
            .iter()
            .filter_map(move |list| list.get(round).cloned())
    });
    // The first of each name stays, so the motif keeps its "again, as shot N".
    let mut fits: Vec<Pick> = Vec::new();
    for entry in motif.into_iter().chain(turns) {
        if !fits.iter().any(|other| other.name == entry.name) {
            fits.push(entry);
        }
    }
    let mut list = if role.is_some_and(|role| KEY_ROLES.contains(&role)) {
        fits
    } else {
        std::iter::once(cut()).chain(fits).collect()
    };
    list.truncate(3);
    Picks {
        word,
        picks: list,
        role,
    }
}

/// picksFor for every shot of a board: each shot gets its role and, when another shot of the same
/// kind already has a designed move, that move as its motif (the device used most first).
fn board_picks(
    shots: &[BoardShot],
    names: &HashMap<String, String>,
    spine: Option<&Value>,
) -> Vec<Picks> {
    let roles = shot_roles(shots, names, spine);
    let name_of = |shot: Option<&BoardShot>| {
        shot.and_then(|shot| names.get(&shot.media))
            .map(String::as_str)
    };
    let contexts: Vec<Context> = (0..shots.len())
        .map(|index| {
            let prev = index.checked_sub(1).map(|before| &shots[before]);
            let next = shots.get(index + 1);
            Context {
                name: name_of(Some(&shots[index])),
                prev,
                next,
                prev_name: name_of(prev),
                next_name: name_of(next),
                last: shots.len() > 1 && index == shots.len() - 1,
            }
        })
        .collect();
    // Footage after footage (a shot change) is still footage: the same kind of moment.
    let kinds: Vec<Vec<&str>> = shots
        .iter()
        .zip(&contexts)
        .map(|(shot, context)| {
            shot_kinds(shot, context)
                .0
                .into_iter()
                .map(|kind| if kind == "change" { "footage" } else { kind })
                .collect()
        })
        .collect();
    let used: Vec<(usize, BoardMoveKind, &str, &str)> = shots
        .iter()
        .enumerate()
        .filter_map(|(index, shot)| match &shot.move_spec {
            Some(BoardMove::Designed {
                kind,
                name,
                reference,
                ..
            }) if !name.is_empty() => Some((index, *kind, name.as_str(), reference.as_str())),
            _ => None,
        })
        .collect();
    let count = |name: &str| used.iter().filter(|entry| entry.2 == name).count();
    shots
        .iter()
        .enumerate()
        .map(|(index, shot)| {
            let mut same: Vec<&(usize, BoardMoveKind, &str, &str)> = used
                .iter()
                .filter(|entry| entry.0 != index && kinds[index].contains(&kinds[entry.0][0]))
                .collect();
            same.sort_by(|a, b| count(b.2).cmp(&count(a.2)).then(a.0.cmp(&b.0)));
            let motif = same.first().map(|best| {
                pick(
                    kind_text(best.1),
                    best.2,
                    best.3,
                    &format!("again, as shot {}", best.0 + 1),
                )
            });
            picks_for(shot, &contexts[index], roles[index], motif)
        })
        .collect()
}

/// One pick as a board move reads: "ui build-in after split_image (agent-launch@12.0)", or the plain cut.
fn pick_words(entry: &Pick) -> String {
    if entry.kind == "cut" {
        return format!("a plain cut {} (move {{none:\"cut\"}})", entry.note);
    }
    let note = if entry.note.is_empty() {
        String::new()
    } else {
        format!(" {}", entry.note)
    };
    let reference = if entry.reference.is_empty() {
        String::new()
    } else {
        format!(" ({})", entry.reference)
    };
    format!("{} {}{note}{reference}", entry.kind, entry.name)
}

/// Checks whether the board lacks a designed move on its key beats (hook, reveal, payoff):
/// returns `Some` refusal details if none of those key beats names a designed move.
/// payoff) names a designed move. The message names each role once (a run of payoff shots as
/// "shots 3-6") with moves that fit it. `names` maps a shot's media src to its file's name;
/// `spine` is the style spec's beats. Returns the message and the shot numbers to fix.
pub(crate) fn moves_needed(
    shots: &[BoardShot],
    names: &HashMap<String, String>,
    spine: Option<&Value>,
) -> Option<(String, Vec<usize>)> {
    let picks = board_picks(shots, names, spine);
    let keys: Vec<usize> = picks
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.role.is_some_and(|role| KEY_ROLES.contains(&role)))
        .map(|(index, _)| index + 1)
        .collect();
    // A key shot kept plain with a written reason (a quiet or documentary film) is a choice; the
    // bare "cut" is not one.
    let plain = |n: usize| match &shots[n - 1].move_spec {
        None => true,
        Some(BoardMove::Plain { none }) => none.split_whitespace().count() < 3,
        Some(_) => false,
    };
    if keys.is_empty() || keys.iter().any(|n| !plain(*n)) {
        return None;
    }
    // A run of shots in one role (a spine payoff beat cut on the beat) is named once, by its first shot's picks.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for n in &keys {
        match runs.last_mut() {
            Some(last) if last.1 == n - 1 && picks[last.0 - 1].role == picks[n - 1].role => {
                last.1 = *n
            }
            _ => runs.push((*n, *n)),
        }
    }
    let each: Vec<String> = runs
        .iter()
        .map(|(from, to)| {
            let entry = &picks[from - 1];
            let shot = if from == to {
                format!("shot {from}")
            } else {
                format!("shots {from}-{to}")
            };
            let fits: Vec<String> = entry.picks.iter().take(2).map(pick_words).collect();
            format!(
                "{shot} ({}, {}): {}",
                entry.role.unwrap_or(""),
                entry.word,
                fits.join(" or ")
            )
        })
        .collect();
    let numbers: Vec<String> = keys.iter().map(usize::to_string).collect();
    let which = if keys.len() == 1 {
        format!("shot {}", keys[0])
    } else {
        format!("one of shots {}", numbers.join(", "))
    };
    let mut roles: Vec<&str> = Vec::new();
    for n in &keys {
        let role = picks[n - 1].role.unwrap_or("");
        if !roles.contains(&role) {
            roles.push(role);
        }
    }
    let named = match roles.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => roles.first().copied().unwrap_or("").to_string(),
    };
    let s = if keys.len() == 1 { "" } else { "s" };
    Some((
        format!(
            "no designed move on the {named} (shot{s} {}). Give {which} a move of its own {{kind:\"drawn\", own:\"<what happens, made of what>\"}} (built as a GPU program), or a designed one {{kind, name, ref}} (library {{topic:\"moves\"}}), then ask again; every other shot can stay a plain cut (move {{none:\"cut\"}}). A film meant to be plain says why on one of them instead (move {{none:\"<3 words or more>\"}}). Fits: {}.",
            numbers.join(", "),
            each.join("; ")
        ),
        keys,
    ))
}
