//! `look {mode:"variants", obvious, ideas:[{name, on, ops}]}`: whole ideas side by side before anything is
//! planned. Each idea is a small edit (its words or footage, and the program that moves them)
//! applied to its own copy of the project and drawn at five moments, so a first idea is compared
//! with others while changing it still costs nothing.
//!
//! The sheet is kept with the program sheets, so `edit {op:"pick_variant", variant:"V2"}` builds
//! an idea and `notes {action:"tries", ideas:["V1","V3"]}` shows some to the person as clips.
//! `next:` leads here after the brief, with angles dealt for this project: each idea starts from
//! another cause, view, time and part for the words, so no two start from the same habit.
//!
//! `obvious` is the film most agents would make from the same brief, written down first. Asked for
//! one idea, an agent gives the likeliest one, and so does the next agent; asked for the likeliest
//! one by name, it can leave it. That alone moves every agent to the same second idea, so the
//! first call lists a dozen in words (no `ops`) and chance draws the ones to sketch. The sheet
//! names the rows whose surface and place (`on`) are the obvious film's, or another row's.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kino_render_gpu::GpuCompositor;
use kino_render_gpu::look::{TILE_LONG_EDGE, compose_sheet};
use kino_schema::{Document, Scene};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::explore::{
    COPY, Drawn, KeptTry, NOTHING, Sheet, bad, draw_into, flat, keep_sheet, most_changed,
    most_different_first, read_sheets, sheet_plan, sheets_file, short,
};
use crate::look::cache_picture;
use crate::look_frames::tile;
use crate::look_plan::sec;
use crate::program_prints::{self, apart};
use crate::stage_media::StageMedia;
use crate::try_clips::document_with;
use crate::types::{AgentError, ToolResponse};
use crate::{AgentService, CallerContext};

const IDEAS_MOST: usize = 8;
/// Ideas a draw picks to be sketched.
const IDEAS_ASKED: usize = 4;
/// Ideas `next:` asks to have listed in words, and what a draw accepts.
const IDEAS_LISTED: usize = 12;
const IDEAS_LISTED_FEWEST: usize = 8;
const IDEAS_LISTED_MOST: usize = 24;
/// Where the five moments of an idea sit, as shares of the time it plays.
const MOMENTS: [f64; 5] = [0.06, 0.28, 0.5, 0.72, 0.94];
/// Drawing stops here; ideas not drawn by then are named.
/// Tests get longer: a machine that draws without a graphics card is slow.
const DRAW_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 180 } else { 45 });
/// The long edge of a frame when the sheet holds one or two ideas.
const EDGE_FEW: u32 = 480;
/// How long an idea plays on the sheet when it does not say (`seconds`, or an effect's duration).
const SKETCH_SECONDS: f64 = 4.0;
/// Where the project's agent state keeps the list chance last drew from: one, the newest.
const DRAW_KEPT: &str = "idea_draw";
/// Letters kept of each line of a drawn list.
const LINE_KEPT: usize = 200;
/// The longest stretch an idea shown to the person plays.
const CLIP_SECONDS: f64 = 6.0;

// ---- angles --------------------------------------------------------------------------------

/// What makes it happen.
const CAUSES: [&str; 16] = [
    "its own sound shakes it",
    "heat reaches it",
    "its weight brings it down",
    "a wind or a current carries it",
    "pressure builds until it gives",
    "it grows from one point",
    "something pulls it from outside the frame",
    "years of use wear it away",
    "only light and shadow move",
    "it is torn, folded or cut",
    "a crowd of small things each follows its neighbor",
    "one line is drawn and everything hangs on it",
    "each touch leaves a mark that stays",
    "it freezes, sets or hardens",
    "two of them push against each other",
    "it is taken apart in the order it was made",
];
/// Where the viewer stands.
const VIEWS: [&str; 10] = [
    "seen from inside it",
    "seen from a hand's width away",
    "seen from straight above",
    "seen from behind, through it",
    "seen cut open",
    "seen only by the shadow it throws",
    "seen moving along with it",
    "seen from so far away that it is small in an empty frame",
    "seen edge on, turning until it can be read",
    "seen as the space around it",
];
/// What time does.
const TIMES: [&str; 9] = [
    "time runs backward to how it began",
    "one instant is stretched over the whole shot",
    "a hundred years pass",
    "it stops dead halfway and then goes on",
    "it happens three times, each time further",
    "it is over before the viewer looks, and only what is left moves",
    "nothing happens for a long moment, then all of it at once",
    "two moments of it are there together",
    "it keeps an uneven pulse, like breath or footsteps",
];
/// What the words (or the picture) are in it.
const PARTS: [&str; 9] = [
    "the words are made of the subject's own material",
    "the words are the hole it leaves",
    "the words are what is left when it breaks",
    "the words are in its way, and it goes round them",
    "the words are the tool that does it",
    "the words can be read for one moment only",
    "the words are what the footage is cut from",
    "each letter does it differently",
    "the words and the subject are one solid body that turns from one into the other",
];

/// `count` angles that share no cause, view, time or part. Another project, or another sheet of
/// this one, is dealt others.
pub(crate) fn angles(project_id: &str, dealt: u64, count: usize) -> Vec<String> {
    let shuffled = |list: &[&'static str], salt: &str| -> Vec<&'static str> {
        let mut order: Vec<_> = (list.iter())
            .map(|one| {
                let digest = Sha256::digest(format!("{project_id} {dealt} {salt} {one}"));
                (digest, *one)
            })
            .collect();
        order.sort();
        order.into_iter().map(|(_, one)| one).collect()
    };
    let (causes, views) = (shuffled(&CAUSES, "cause"), shuffled(&VIEWS, "view"));
    let (times, parts) = (shuffled(&TIMES, "time"), shuffled(&PARTS, "part"));
    (0..count.min(PARTS.len()))
        .map(|i| format!("{}; {}; {}; {}", causes[i], views[i], times[i], parts[i]))
        .collect()
}

/// Words that say how or where, not what a thing is made of.
const PLAIN: [&str; 34] = [
    "about", "above", "across", "against", "around", "behind", "below", "black", "close", "color",
    "comes", "dark", "every", "filling", "fills", "first", "frame", "from", "full", "into",
    "letter", "light", "line", "made", "name", "over", "screen", "second", "seen", "text", "that",
    "them", "with", "word",
];

/// The things a line names, one form each ("notes" and "note" are the same thing), without the
/// words of the brief itself: every idea for a notes app has a note in it.
fn things(line: &str, asked: &BTreeSet<String>) -> BTreeSet<String> {
    line.to_lowercase()
        .split(|c: char| !c.is_alphabetic())
        .map(|word| word.strip_suffix('s').unwrap_or(word))
        .filter(|word| word.chars().count() > 3 && !PLAIN.contains(word) && !asked.contains(*word))
        .map(str::to_string)
        .collect()
}

/// The words of the brief and the project's name.
fn asked_words(state: &kino_store::AgentState, name: &str) -> BTreeSet<String> {
    let asks = crate::brief_save::asks_of(state.brief.as_ref()).join(" ");
    things(&format!("{asks} {name}"), &BTreeSet::new())
}

/// Rows that name the same things as the obvious film, or as each other. Empty when none do or
/// nothing was said.
fn shared(obvious: &str, rows: &[(String, String)], asked: &BTreeSet<String>) -> String {
    let common = |a: &str, b: &str| -> Vec<String> {
        things(a, asked)
            .intersection(&things(b, asked))
            .cloned()
            .collect()
    };
    let mut said = Vec::new();
    for (code, on) in rows {
        let both = common(obvious, on);
        if !both.is_empty() {
            said.push(format!("{code} and the obvious film ({})", both.join(", ")));
        }
    }
    for (i, (code, on)) in rows.iter().enumerate() {
        for (other, there) in &rows[i + 1..] {
            let both = common(on, there);
            if !both.is_empty() {
                said.push(format!("{code} and {other} ({})", both.join(", ")));
            }
        }
    }
    if said.is_empty() {
        return String::new();
    }
    format!(
        " These name the same things: {}. Where that is the same surface or place, it is one idea twice.",
        said.join("; ")
    )
}

/// The words of the product's own name that `line` uses as a thing to look at ("a moth eats it"),
/// not as the name itself ("the logo Moth").
fn name_as_thing(line: &str, name: &str) -> BTreeSet<String> {
    let named = things(name, &BTreeSet::new());
    line.split(|c: char| !c.is_alphabetic())
        .filter(|word| word.chars().all(char::is_lowercase))
        .map(|word| word.strip_suffix('s').unwrap_or(word).to_string())
        .filter(|word| named.contains(word))
        .collect()
}

// ---- the draw ------------------------------------------------------------------------------

/// Which of the listed ideas get sketched: chance decides, passing over rows on the obvious
/// film's ground and rows that share theirs with one already drawn while others are left.
///
/// The agent's own favorite is the likeliest answer to the brief, so every agent has the same
/// favorite. Four agents given one brief each listed different ideas and all built the same one.
fn drawn(obvious: &str, ons: &[&str], asked: &BTreeSet<String>, seed: &str) -> Vec<usize> {
    let mut order: Vec<_> = (0..ons.len())
        .map(|i| (Sha256::digest(format!("{seed} {i}")), i))
        .collect();
    order.sort();
    let mut taken = things(obvious, asked);
    let (mut picked, mut passed) = (Vec::new(), Vec::new());
    for (_, i) in order {
        let own = things(ons[i], asked);
        if picked.len() < IDEAS_ASKED && taken.is_disjoint(&own) {
            taken.extend(own);
            picked.push(i);
        } else {
            passed.push(i);
        }
    }
    let short_of = IDEAS_ASKED.saturating_sub(picked.len());
    picked.extend(passed.into_iter().take(short_of));
    picked
}

/// `look {mode:"variants", obvious, ideas:[{name, on}, ...]}` with no ops yet: a list in words.
/// Answers with the ones to sketch, and the list as the next sheet compares itself with it. The
/// project is not changed.
fn draw_ideas(
    input: &Value,
    list: &[Value],
    asked: &BTreeSet<String>,
) -> Result<(ToolResponse, Value), AgentError> {
    if !(IDEAS_LISTED_FEWEST..=IDEAS_LISTED_MOST).contains(&list.len()) {
        return Err(bad(format!(
            "ideas with no ops are a list to draw from: {IDEAS_LISTED_FEWEST} to {IDEAS_LISTED_MOST} of [{{name:\"<what happens, in one line>\", on:\"<what it is made of and where>\"}}]. To see one on real frames, give it ops."
        )));
    }
    let said = |one: &Value, key: &str| one[key].as_str().unwrap_or_default().trim().to_string();
    let ons: Vec<String> = list
        .iter()
        .map(|one| match said(one, "on") {
            on if on.is_empty() => said(one, "name"),
            on => on,
        })
        .collect();
    let ons: Vec<&str> = ons.iter().map(String::as_str).collect();
    let seed = uuid::Uuid::new_v4().to_string();
    let picked = drawn(&said(input, "obvious"), &ons, asked, &seed);
    let rows: Vec<Value> = picked
        .iter()
        .map(|i| {
            json!({
                "name": said(&list[*i], "name"),
                "on": said(&list[*i], "on"),
                "ops": ["<add_layer: the words or footage>", "<add_animation effect:\"program\" with its code>"],
            })
        })
        .collect();
    let numbers: Vec<String> = picked.iter().map(|i| (i + 1).to_string()).collect();
    let text = format!(
        "Drawn by chance from your {}: {}. Sketch these, not your favorite: the one you like best is the one every agent likes best. Where a row is thin, one of these can open it: {}.",
        list.len(),
        numbers.join(", "),
        angles(&seed, 0, 3).join(" / ")
    );
    let next = json!({ "tool": "look", "input": { "mode": "variants", "obvious": said(input, "obvious"), "ideas": rows } });
    let data = json!({ "drawn": picked.iter().map(|i| i + 1).collect::<Vec<_>>() });
    let line = |text: String| text.chars().take(LINE_KEPT).collect::<String>();
    let draw = json!({
        "obvious": line(said(input, "obvious")),
        "rows": list.iter().map(|one| line(said(one, "name"))).collect::<Vec<_>>(),
        "drawn": data["drawn"],
    });
    let answer = ToolResponse::ok(data, text).with_next(crate::brief_save::call_text(&next));
    Ok((answer, draw))
}

/// The number (from 1) of the row of a drawn list that `name` is, also after it was reworded.
fn row_of(rows: &[Value], name: &str) -> Option<usize> {
    let own = things(name, &BTreeSet::new());
    let near = |row: &Value| {
        let row = things(row.as_str().unwrap_or_default(), &BTreeSet::new());
        let fewer = row.len().min(own.len()).max(1);
        row.intersection(&own).count() as f64 / fewer as f64
    };
    let best = (rows.iter().map(near).enumerate()).max_by(|a, b| a.1.total_cmp(&b.1))?;
    (best.1 >= 0.6).then_some(best.0 + 1)
}

/// The ideas of a sheet (code and name) that chance did not draw, each beside the obvious film.
/// The favorite an agent adds by hand is the likeliest answer to the brief, and reads as its own
/// find until the two stand next to each other. Empty when every idea was drawn.
fn beside_the_obvious(
    draw: &Value,
    obvious: &str,
    ideas: &[(String, String)],
    name: &str,
    asked: &BTreeSet<String>,
) -> String {
    let rows = draw["rows"].as_array().cloned().unwrap_or_default();
    let picked: Vec<usize> = (draw["drawn"].as_array().into_iter().flatten())
        .filter_map(|n| Some(n.as_u64()? as usize))
        .collect();
    if picked.is_empty() || obvious.trim().is_empty() {
        return String::new();
    }
    let mut lines = Vec::new();
    for (code, idea) in ideas {
        let row = row_of(&rows, idea);
        if row.is_some_and(|row| picked.contains(&row)) {
            continue;
        }
        let from = match row {
            Some(row) => format!("idea {row} on your list; chance did not pick it"),
            None => "not on your list of ideas".to_string(),
        };
        let both = things(obvious, asked);
        let both: Vec<String> = both.intersection(&things(idea, asked)).cloned().collect();
        let named = name_as_thing(obvious, name);
        let named: Vec<String> = (named.intersection(&name_as_thing(idea, name)))
            .map(|word| format!("{word}, the product's own name as a picture"))
            .collect();
        let both = [named, both].concat();
        let both = if both.is_empty() {
            String::new()
        } else {
            format!(" Both have: {}.", both.join("; "))
        };
        lines.push(format!("\n  {code} ({from}): {idea}.{both}"));
    }
    if lines.is_empty() {
        return String::new();
    }
    let numbers: Vec<String> = picked.iter().map(usize::to_string).collect();
    format!(
        "\nOf the {1} ideas you listed, chance picked {0}. The ideas here it did not pick, beside the obvious film:\n  obvious: {2}{3}\n",
        numbers.join(", "),
        rows.len(),
        obvious.trim(),
        lines.concat()
    )
}

/// The look call that asks for the list the draw is made from.
pub(crate) fn sketch_call() -> Value {
    let obvious = "<first, the film most agents would make from this brief: its surface, its first second, how the words arrive>";
    let one = json!({
        "name": "<what the subject does here, in one line>",
        "on": "<what it is made of and where it is: nothing the obvious film has>",
    });
    let more = format!(
        "<{IDEAS_LISTED} in all, a line each, no two on the same thing or place; kino draws {IDEAS_ASKED} by chance to sketch>"
    );
    json!({ "tool": "look", "input": { "mode": "variants", "obvious": obvious, "ideas": [one, more] } })
}

/// The step before the plan while no ideas were compared: `None` once a sheet was drawn, or the
/// video has layers or a storyboard.
pub(crate) fn sketch_step(
    state: &kino_store::AgentState,
    doc: Option<&Document>,
) -> Option<(String, Value)> {
    let doc = doc?;
    let begun = doc.board.is_some() || doc.scenes.iter().any(|s| !s.layers.is_empty());
    if begun || state.extra.contains_key("ideas") {
        return None;
    }
    Some((
        format!(
            "list {IDEAS_LISTED} ideas in a line each, then sketch {IDEAS_ASKED} ideas that kino draws from them, before any plan (library {{topic:\"guide\", name:\"ideas\"}})"
        ),
        sketch_call(),
    ))
}

/// The call that shows the newest sheet's ideas to the person as clips.
pub(crate) fn show_call(state: &kino_store::AgentState) -> Option<Value> {
    let kept = state.extra.get("ideas")?["variants"].as_array()?;
    let shown: Vec<&Value> = kept.iter().take(3).collect();
    Some(if shown.len() > 1 {
        json!({ "tool": "notes", "input": { "action": "tries", "kind": "sketch", "ideas": shown } })
    } else {
        json!({ "tool": "edit", "input": { "ops": [{ "op": "pick_variant", "variant": shown.first()? }] } })
    })
}

// ---- the sheet -----------------------------------------------------------------------------

struct Idea {
    name: String,
    /// What it is made of and where, in the agent's words.
    on: String,
    ops: Vec<Value>,
    doc: Arc<Document>,
    times: Vec<f64>,
}

struct Job {
    media: StageMedia,
    data_dir: std::path::PathBuf,
    project_id: String,
    rev: u64,
    now: Arc<Document>,
    scene_id: String,
    ideas: Vec<Idea>,
    refused: Vec<(String, String)>,
    past: Vec<program_prints::Past>,
    asked_edge: Option<u32>,
    obvious: String,
    /// The words of the brief: no sign that two ideas are one.
    asked: BTreeSet<String>,
    /// The list chance last drew from; `null` when there was none.
    draw: Value,
}

fn scene_of<'a>(doc: &'a Document, id: &str) -> Option<&'a Scene> {
    doc.scenes.iter().find(|s| s.id == id)
}

/// Five moments over the time the idea plays: `seconds` when it says so, else from its first new
/// effect to the end of its last. A program that says no length runs to the end of the scene, so
/// it is seen over its first seconds, unless its code spreads itself over that time (`progress`).
fn moments(doc: &Document, scene: &Scene, before: &Document, seconds: Option<f64>) -> Vec<f64> {
    let known: Vec<String> = program_prints::used_in(before)
        .iter()
        .map(|used| used.effect.id.clone())
        .collect();
    let spans = program_prints::used_in(doc)
        .into_iter()
        .filter(|used| used.scene == scene.id && !known.contains(&used.effect.id))
        .map(|used| {
            let (from, to) = (used.effect.start, used.effect.start + used.effect.duration);
            let spread = (used.effect.code.as_deref()).is_some_and(|c| c.contains("progress"));
            let open = to >= scene.duration - 0.05 && !spread;
            (
                from,
                if open {
                    to.min(from + SKETCH_SECONDS)
                } else {
                    to
                },
            )
        });
    let (from, to) = spans.fold((f64::MAX, 0.0_f64), |(a, b), (from, to)| {
        (a.min(from), b.max(to))
    });
    let (from, to) = if from < to {
        (from, to)
    } else {
        (0.0, SKETCH_SECONDS)
    };
    let to = seconds
        .map_or(to, |seconds| from + seconds)
        .min(scene.duration);
    MOMENTS
        .iter()
        .map(|share| sec(from + (to - from) * share))
        .collect()
}

/// `look {mode:"variants", obvious?, ideas:[{name, on?, seconds?, ops}], scene?, width?}`.
pub(crate) async fn look_ideas(
    svc: &AgentService,
    caller: &CallerContext,
    (project_id, rev, doc): (&str, u64, Arc<Document>),
    scene: &Scene,
    state: &kino_store::AgentState,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let asked = asked_words(state, &doc.name);
    let listed = input["ideas"].as_array().filter(|l| l.len() > 1);
    if let Some(list) = listed.filter(|l| l.iter().all(|one| one["ops"].is_null())) {
        let (answer, draw) = draw_ideas(input, list, &asked)?;
        (svc.agent_state())
            .update(project_id, |state| {
                state.extra.insert(DRAW_KEPT.to_string(), draw);
            })
            .await?;
        return Ok(answer);
    }
    let given = input["ideas"]
        .as_array()
        .filter(|list| (1..=IDEAS_MOST).contains(&list.len()))
        .ok_or_else(|| {
            bad(format!(
                "ideas is a list of 1 to {IDEAS_MOST}: [{{name:\"<what happens>\", ops:[<edit ops>]}}]."
            ))
        })?;
    let (mut ideas, mut refused) = (Vec::new(), Vec::new());
    for (index, one) in given.iter().enumerate() {
        let name = one["name"].as_str().map(str::trim).unwrap_or_default();
        let name = if name.is_empty() {
            format!("idea {}", index + 1)
        } else {
            short(name)
        };
        let Some(ops) = one["ops"].as_array().filter(|ops| !ops.is_empty()) else {
            refused.push((name, "has no ops: a list of edit ops".to_string()));
            continue;
        };
        match Box::pin(document_with(svc, &doc, state, &scene.id, ops)).await {
            Ok(made) => {
                let Some(drawn) = scene_of(&made, &scene.id) else {
                    refused.push((name, "deletes the scene".to_string()));
                    continue;
                };
                let seconds = [one, input]
                    .iter()
                    .find_map(|from| from["seconds"].as_f64().filter(|s| *s > 0.0));
                let times = moments(&made, drawn, &doc, seconds);
                ideas.push(Idea {
                    name,
                    on: one["on"].as_str().unwrap_or_default().trim().to_string(),
                    ops: ops.clone(),
                    doc: Arc::new(made),
                    times,
                });
            }
            Err(why) => refused.push((name, why)),
        }
    }
    let sketches = ideas.iter().map(|idea| &*idea.doc);
    let missing_fonts = crate::face_at_call::missing_line(svc, &doc, sketches);
    let house = svc.house().others(&doc.id, Some(&doc.name));
    let job = Job {
        media: StageMedia::new(svc.media()),
        data_dir: svc.config().data_dir.clone(),
        project_id: project_id.to_string(),
        rev,
        now: Arc::clone(&doc),
        scene_id: scene.id.clone(),
        ideas,
        refused,
        past: program_prints::past(&house),
        asked_edge: (input["width"].as_f64()).map(|w| w.clamp(120.0, 480.0) as u32),
        obvious: (input["obvious"].as_str())
            .or_else(|| state.extra.get("ideas")?["obvious"].as_str())
            .filter(|said| !said.trim().is_empty())
            .or_else(|| state.extra.get(DRAW_KEPT)?["obvious"].as_str())
            .unwrap_or_default()
            .to_string(),
        asked,
        draw: state.extra.get(DRAW_KEPT).cloned().unwrap_or_default(),
    };
    let obvious = job.obvious.clone();
    let mut answer = tokio::task::spawn_blocking(move || job.run())
        .await
        .map_err(|e| AgentError::Internal(format!("look worker failed: {e}")))??;
    if let Some(line) = missing_fonts {
        answer.text.push_str(&format!(" {line}"));
    }
    let kept = json!({
        "sheet": answer.data["sheet"],
        "variants": answer.data["variants"].as_array().into_iter().flatten()
            .map(|v| v["variant"].clone()).collect::<Vec<_>>(),
        "obvious": obvious,
    });
    let after = (svc.agent_state())
        .update(project_id, |state| {
            state.extra.insert("ideas".to_string(), kept);
            state.clone()
        })
        .await?;
    // A briefed video goes on with its own order (the stories, the storyboard, the person's
    // pick); any other builds the idea now.
    if !crate::order::by_person(caller) && crate::order::brief_saved(&after) {
        let call = crate::inspire_verbs::build_next(svc, caller, project_id, &after).await?;
        answer.text.push_str(
            " Where the storyboard comes first, write the chosen idea into its shot (move:{kind:\"drawn\", own}) and build it with edit pick_variant once the board is approved.",
        );
        answer = answer.with_next(crate::brief_save::call_text(&call));
    }
    Ok(answer)
}

impl Job {
    fn run(mut self) -> Result<ToolResponse, AgentError> {
        let started = Instant::now();
        let mut compositor = self.media.compositor(&self.now)?;
        let mut kept: Vec<(Idea, Drawn, bool)> = Vec::new();
        for idea in std::mem::take(&mut self.ideas) {
            if started.elapsed() >= DRAW_LIMIT {
                let why = format!(
                    "not drawn: the sheet stops after {} s",
                    DRAW_LIMIT.as_secs()
                );
                self.refused.push((idea.name, why));
                continue;
            }
            match self.draw(&mut compositor, &idea, &kept) {
                Ok((drawn, moves)) => kept.push((idea, drawn, moves)),
                Err(why) => self.refused.push((idea.name, why)),
            }
        }
        if kept.is_empty() {
            return Err(bad(format!(
                "None of the ideas can be shown. {}",
                self.refused_words()
            )));
        }
        let seen: Vec<Option<String>> = kept
            .iter()
            .map(|(idea, ..)| self.seen(&mut compositor, &idea.doc))
            .collect();
        let all: Vec<&[f32]> = kept.iter().map(|(_, one, _)| &one.features[..]).collect();
        let bare = vec![0.0; all[0].len()];
        let mut order = most_different_first(&bare, &all);
        order.sort_by_key(|i| (seen[*i].is_some(), !kept[*i].2));

        let scene = scene_of(&self.now, &self.scene_id)
            .ok_or_else(|| AgentError::Internal("the scene is gone".to_string()))?;
        let aspect = scene.width / scene.height;
        // One or two ideas are one being taken further: there is room to see what it is made of.
        let few = kept.len() < 3;
        let edge = (self.asked_edge).unwrap_or(if few { EDGE_FEW } else { TILE_LONG_EDGE });
        let (columns, w, h) = sheet_plan(kept.len(), MOMENTS.len(), aspect, edge);
        let mut tiles = Vec::new();
        let (mut listed, mut words) = (Vec::new(), Vec::new());
        let (mut tries, mut grounds) = (Vec::new(), Vec::new());
        for (n, i) in order.iter().enumerate() {
            let (idea, drawn, moves) = &kept[*i];
            let code = format!("V{}", n + 1);
            for (frame, time) in drawn.frames.iter().zip(&idea.times) {
                tiles.push(tile(frame.clone(), format!("{code} {time}s"), (w, h))?);
            }
            let mut line = format!("{code} {}", idea.name);
            if !moves {
                line.push_str(" (nearly still over these moments)");
            }
            if let Some(past) = &seen[*i] {
                line.push_str(&format!(" ({past})"));
            }
            words.push(line);
            grounds.push((code.clone(), idea.on.clone()));
            listed.push(json!({ "variant": code, "label": idea.name, "times": idea.times, "moves": moves, "seen": seen[*i] }));
            tries.push(KeptTry {
                variant: code,
                label: idea.name.clone(),
                op: Value::Null,
                ops: idea.ops.clone(),
            });
        }
        let page = compose_sheet(&tiles, columns, w, h)?;
        let path = cache_picture(
            &self.data_dir,
            &self.project_id,
            "variants",
            self.rev,
            &page,
        )?;
        let sheet = keep_sheet(
            &self.data_dir,
            &self.project_id,
            Sheet {
                sheet: 0,
                rev: self.rev,
                scene: self.scene_id.clone(),
                layer: String::new(),
                variants: tries,
            },
            crate::explore::SHEETS_KEPT,
        )?;
        let mut text = format!(
            "ideas sheet {sheet}: {}, five moments each, the most different first (nothing saved): {}.",
            crate::viewer::plural(kept.len(), "idea"),
            words.join("; ")
        );
        if !self.refused.is_empty() {
            text.push_str(&format!(" {}", self.refused_words()));
        }
        let ideas: Vec<(String, String)> = (listed.iter())
            .filter_map(|v| Some((v["variant"].as_str()?.into(), v["label"].as_str()?.into())))
            .collect();
        text.push_str(&beside_the_obvious(
            &self.draw,
            &self.obvious,
            &ideas,
            &self.now.name,
            &self.asked,
        ));
        if !few {
            text.push_str(&shared(&self.obvious, &grounds, &self.asked));
        }
        if self.obvious.trim().is_empty() {
            text.push_str(" Not said: obvious, the film most agents would make from this brief. Write it down and see which rows are that film.");
        }
        text.push_str(
            " Look at each row and say what a viewer would tell a friend about it; drop the rows with no answer, and those that could belong to any video. Sketch again (this shows new angles) or take one further before you plan.",
        );
        let next: Vec<String> = angles(&self.project_id, sheet, 2)
            .into_iter()
            .map(|angle| format!("\"{angle}\""))
            .collect();
        text.push_str(&format!(" Two new angles: {}.", next.join(", ")));
        let first = json!({ "ops": [{ "op": "pick_variant", "variant": "<the one to build, such as V1>" }] });
        let data = json!({
            "mode": "variants",
            "rev": self.rev,
            "sheet": sheet,
            "variants": listed,
            "dropped": self.refused.iter().map(|(name, why)| json!({ "label": name, "why": why })).collect::<Vec<_>>(),
            "path": path,
            "width": page.width,
            "height": page.height,
        });
        Ok(ToolResponse::ok(data, text).with_next(format!("edit {first}")))
    }

    /// The idea's frames and whether it changes over them. `Err`: why it is left out.
    fn draw(
        &self,
        compositor: &mut GpuCompositor,
        idea: &Idea,
        kept: &[(Idea, Drawn, bool)],
    ) -> Result<(Drawn, bool), String> {
        let scene = scene_of(&idea.doc, &self.scene_id).ok_or("deletes the scene")?;
        // An idea brings fonts, footage, scripts and music of its own.
        self.media.prepare(compositor, &idea.doc);
        let codes: Vec<String> = program_prints::used_in(&idea.doc)
            .into_iter()
            .filter_map(|used| used.effect.code.clone())
            .collect();
        compositor.build_programs(codes.iter().map(String::as_str), scene.color_space);
        let mut one = Drawn::default();
        for time in &idea.times {
            draw_into(
                &mut one,
                compositor,
                &self.media,
                &idea.doc,
                scene,
                *time,
                &[],
            );
            if let Some(problem) = &one.problem {
                return Err(short(problem));
            }
        }
        if flat(&one) {
            return Err("blank: every moment is one color".to_string());
        }
        let twin = kept.iter().find(|(other, drawn, _)| {
            other.times.len() == idea.times.len()
                && apart(&one.features, &drawn.features) < NOTHING * COPY
        });
        if let Some((other, ..)) = twin {
            return Err(format!("the same picture as {}", other.name));
        }
        let first = Drawn {
            frames: one.frames[..one.frames.len() - 1].to_vec(),
            ..Drawn::default()
        };
        let later = Drawn {
            frames: one.frames[1..].to_vec(),
            ..Drawn::default()
        };
        let moves = most_changed(&first, &later) >= NOTHING * 4.0;
        Ok((one, moves))
    }

    /// The recent video a program of this idea repeats.
    fn seen(&self, compositor: &mut GpuCompositor, doc: &Document) -> Option<String> {
        if self.past.is_empty() {
            return None;
        }
        program_prints::used_in(doc).into_iter().find_map(|used| {
            let look = program_prints::any_look(&self.past)
                .then(|| program_prints::looks(compositor, &[used.effect]).ok())
                .flatten()
                .and_then(|mut looks| looks.pop().flatten());
            let (how, name, project) =
                program_prints::seen(&self.past, used.effect, look.as_deref())?;
            Some(format!("{} \"{name}\" in \"{project}\"", how.words()))
        })
    }

    fn refused_words(&self) -> String {
        let lines: Vec<String> = self
            .refused
            .iter()
            .map(|(name, why)| format!("{name}: {}", why.trim_end_matches('.')))
            .collect();
        format!("Left out: {}.", lines.join("; "))
    }
}

// ---- building and showing a kept idea --------------------------------------------------------

/// A kept idea by its code: its name and its edit ops. `None` when that sheet holds programs
/// tried on one layer, or there is no such code (the caller then says what it has).
fn kept_idea(
    data_dir: &Path,
    project_id: &str,
    code: &str,
    sheet: Option<u64>,
) -> Option<(String, Vec<Value>)> {
    let sheets = read_sheets(&sheets_file(data_dir, project_id));
    let sheet = match sheet {
        Some(n) => sheets.into_iter().find(|s| s.sheet == n),
        None => sheets.into_iter().next_back(),
    }?;
    let wanted = code.trim();
    let mut tries = sheet.variants.into_iter();
    let kept = tries.find(|v| v.variant.eq_ignore_ascii_case(wanted))?;
    (!kept.ops.is_empty()).then_some((kept.label, kept.ops))
}

/// The edit's input with each `pick_variant` of an idea replaced by the idea's own ops, so they
/// are checked, saved and corrected like ops the agent sent.
pub(crate) fn with_picked_ops(data_dir: &Path, project_id: &str, mut input: Value) -> Value {
    let picks = |op: &Value| op["op"] == "pick_variant" || op["type"] == "pick_variant";
    let of = |op: &Value| -> Option<Vec<Value>> {
        let code = op["variant"].as_str().filter(|_| picks(op))?;
        Some(kept_idea(data_dir, project_id, code, op["sheet"].as_u64())?.1)
    };
    if let Some(ops) = of(&input).or_else(|| of(&input["op"])) {
        let map = input.as_object_mut().expect("an op was read from it");
        for key in ["op", "type", "variant", "sheet"] {
            map.remove(key);
        }
        map.insert("ops".to_string(), Value::Array(ops));
        return input;
    }
    for key in ["ops", "operations"] {
        if let Some(list) = input.get_mut(key).and_then(Value::as_array_mut)
            && list.iter().any(picks)
        {
            *list = list
                .drain(..)
                .flat_map(|op| of(&op).unwrap_or_else(|| vec![op]))
                .collect();
        }
    }
    input
}

/// `notes {action:"tries", ideas:["V1","V3"]}` as the sketch round it asks for: each idea's ops
/// as one option, over the time they all play.
pub(crate) fn as_sketches(
    data_dir: &Path,
    project_id: &str,
    seconds: f64,
    input: &Value,
) -> Result<Value, AgentError> {
    let sheet = input["sheet"].as_u64();
    let codes = input["ideas"].as_array().cloned().unwrap_or_default();
    let mut options = Vec::new();
    for code in codes.iter().filter_map(Value::as_str) {
        let (name, ops) = kept_idea(data_dir, project_id, code, sheet).ok_or_else(|| {
            bad(format!(
                "No idea {code} is kept: look {{mode:\"variants\", ideas:[...]}} makes a sheet of them."
            ))
        })?;
        let letters = name.chars().count();
        let name: String = name.chars().take(60).collect();
        let name = if letters > 60 {
            // Cut at a word.
            name.rsplit_once(' ')
                .map_or(name.clone(), |(a, _)| a.to_string())
        } else {
            name
        };
        options.push(json!({ "name": name, "ops": ops }));
    }
    let mut round = input.clone();
    let map = round
        .as_object_mut()
        .ok_or_else(|| bad("tries takes an object."))?;
    map.remove("ideas");
    map.remove("sheet");
    map.insert("kind".to_string(), json!("sketch"));
    map.insert("options".to_string(), Value::Array(options));
    for (key, value) in [
        (
            "question",
            json!("Which idea should the video be built on?"),
        ),
        ("from", json!(0.0)),
        ("to", json!(seconds.min(CLIP_SECONDS))),
    ] {
        map.entry(key).or_insert(value);
    }
    Ok(round)
}

#[cfg(test)]
#[path = "idea_sheet_tests.rs"]
mod tests;
