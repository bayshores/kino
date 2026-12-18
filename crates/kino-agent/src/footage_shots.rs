//! A scan's shots narrowed and ordered, as the original's footage finder does (actions.mjs
//! `framingOf`, `SHOT_FILTERS`, `SHOT_SORTS`, `narrowShots`, `unmeasuredOf`, `faceAndPlaceLine`
//! and `scanAll`): library {topic:"footage", scan, filter, sort} lists only the shots asked for,
//! and scan:"all" answers from every saved scan of the project at once (nothing downloaded).

use std::sync::{Arc, LazyLock};

use serde_json::{Value, json};

use crate::footage_finder::{
    box_of, call_text, candidates_of, footage_of, is_scanned, one_line, order_of, place_name,
    scan_call, search_call, short, shot_line, text_of,
};

/// A filter line's count, dropped in scan:"all" (`/: \d+ of \d+ shots?\./`).
static COUNT_TAIL: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r": \d+ of \d+ shots?\.").expect("pattern"));
use crate::{AgentError, AgentService, ToolResponse};

/// A face at least this tall (part of the frame's height) is a close shot (`CLOSE_FACE`).
pub(crate) const CLOSE_FACE: f64 = 0.25;
/// A face at least this tall, or a figure at least FIGURE_MEDIUM tall, is a medium shot.
const MEDIUM_FACE: f64 = 0.08;
const FIGURE_MEDIUM: f64 = 0.6;
/// Shots listed in a scan answer (`FOOTAGE_SHOTS_SHOWN`).
pub(crate) const SHOTS_SHOWN: usize = 12;

const FILTER_KEYS: [&str; 12] = [
    "face", "speech", "brighter", "darker", "longer", "shorter", "bigger", "figure", "scale",
    "height", "room", "moving",
];
const SORT_KEYS: [&str; 9] = [
    "light", "dark", "length", "size", "motion", "time", "wide", "close", "room",
];
/// The scale words of a face-and-figure shot that still shows the place: medium or wider.
const PLACE_SCALES: [&str; 2] = ["medium", "wide"];

/// A shot's framing from its boxes (`framingOf`): the figure (whole-body box) when one was found,
/// else the face box; none with neither.
pub(crate) struct Framing {
    pub by: &'static str,
    pub height: f64,
    pub room: f64,
    pub place: String,
    pub scale: &'static str,
}

/// A finite JSON number (`Number.isFinite` on a number field).
fn num(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// JavaScript truthiness of a field (`Boolean(x)`).
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

pub(crate) fn framing_of(shot: &Value) -> Option<Framing> {
    let face = (shot.pointer("/subject/kind") == Some(&json!("face")))
        .then(|| box_of(&shot["subject"]["box"]))
        .flatten();
    let figure = truthy(shot.get("figure"));
    let b = figure
        .then(|| box_of(&shot["figure"]["box"]))
        .flatten()
        .or(face)?;
    let face_height = face.map_or(0.0, |f| f[3]);
    let scale = if face_height >= CLOSE_FACE {
        "close"
    } else if face_height >= MEDIUM_FACE || (figure && b[3] >= FIGURE_MEDIUM) {
        "medium"
    } else {
        "wide"
    };
    let by = if !figure {
        "face"
    } else if shot["figure"]["by"] == "mask" {
        "figure mask"
    } else {
        "figure"
    };
    Some(Framing {
        by,
        height: b[3],
        room: 1.0 - b[2] * b[3],
        place: place_name(&b),
        scale,
    })
}

/// "wide (figure 19% high, left, room 96%)" (`framingWords`).
pub(crate) fn framing_words(f: &Framing) -> String {
    format!(
        "{} ({} {}% high, {}, room {}%)",
        f.scale,
        f.by,
        (f.height * 100.0).round().max(1.0),
        f.place,
        (f.room * 100.0).round()
    )
}

// ---- the measures each filter and sort reads ----------------------------------------------

fn has_face(shot: &Value) -> bool {
    num(shot.get("face")).is_some_and(|f| f > 0.0)
        || shot.pointer("/subject/kind") == Some(&json!("face"))
}

/// A shot's mean light, 0 to 255 (`lightOf`).
fn light_of(shot: &Value) -> Option<f64> {
    num(shot.get("luma")).map(|l| (l * 255.0).round())
}

fn length_of(shot: &Value) -> Option<f64> {
    Some(num(shot.get("end")).unwrap_or(f64::NAN) - num(shot.get("start")).unwrap_or(f64::NAN))
}

fn size_of(shot: &Value) -> Option<f64> {
    truthy(shot.get("subject"))
        .then(|| num(shot["subject"].get("share")).unwrap_or(f64::NAN) * 100.0)
}

fn height_of(shot: &Value) -> Option<f64> {
    framing_of(shot).map(|f| f.height * 100.0)
}

fn room_of(shot: &Value) -> Option<f64> {
    framing_of(shot).map(|f| f.room * 100.0)
}

fn scale_of(shot: &Value) -> Option<String> {
    framing_of(shot).map(|f| f.scale.to_string())
}

fn moving_of(shot: &Value) -> Option<String> {
    shot.get("moving")
        .filter(|m| !m.is_null())
        .map(|m| text_of(Some(m)))
}

/// `asNumber`: null, "" and true or false are not numbers; a string reads as JavaScript's Number.
fn as_number(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) if s.is_empty() => f64::NAN,
        Value::String(s) if s.trim().is_empty() => 0.0,
        Value::String(s) => s.trim().parse().unwrap_or(f64::NAN),
        Value::Array(list) if list.is_empty() => 0.0,
        Value::Array(list) if list.len() == 1 && !list[0].is_boolean() && !list[0].is_null() => {
            as_number(&list[0])
        }
        _ => f64::NAN,
    }
}

/// How JavaScript writes a value with `${value}` (numbers without a trailing ".0").
fn js_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => n.to_string(),
        },
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".into(),
        other => other.to_string(),
    }
}

type Test = Box<dyn Fn(&Value) -> bool>;

/// `yesNo`: true or false ("true" and "false" read the same).
fn yes_no(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(b) => Some(*b),
        Value::String(s) if s == "true" => Some(true),
        Value::String(s) if s == "false" => Some(false),
        _ => None,
    }
}

fn over(measure: fn(&Value) -> Option<f64>, above: bool, value: &Value) -> Option<Test> {
    let limit = as_number(value);
    if !limit.is_finite() {
        return None;
    }
    Some(Box::new(move |shot| {
        measure(shot).is_some_and(|known| if above { known > limit } else { known < limit })
    }))
}

fn one_of(measure: fn(&Value) -> Option<String>, words: &[&str], value: &Value) -> Option<Test> {
    let asked: Vec<String> = match value {
        Value::Array(list) => list.iter().map(|w| js_text(w).to_lowercase()).collect(),
        other => vec![js_text(other).to_lowercase()],
    };
    if asked.is_empty() || !asked.iter().all(|w| words.contains(&w.as_str())) {
        return None;
    }
    Some(Box::new(move |shot| {
        measure(shot).is_some_and(|m| asked.contains(&m))
    }))
}

/// height: N (taller than N percent of the frame) or [low, high] (between them).
fn height_between(value: &Value) -> Option<Test> {
    let (low, high) = match value {
        Value::Array(list) => {
            let low = list.first().map_or(f64::NAN, as_number);
            let high = list.get(1).map_or(f64::NAN, as_number);
            if list.len() != 2 {
                return None;
            }
            (low, high)
        }
        other => (as_number(other), f64::INFINITY),
    };
    if !low.is_finite() || high.is_nan() {
        return None;
    }
    Some(Box::new(move |shot| {
        height_of(shot).is_some_and(|known| known >= low && known <= high)
    }))
}

/// `SHOT_FILTERS[key](value)`: the test, or none for a value it cannot read.
fn filter_test(key: &str, value: &Value) -> Option<Test> {
    let flag = |test: fn(&Value) -> bool| -> Option<Test> {
        let asked = yes_no(value)?;
        Some(Box::new(move |shot| test(shot) == asked))
    };
    match key {
        "face" => flag(has_face),
        "speech" => flag(|shot| truthy(shot.get("says"))),
        "brighter" => over(light_of, true, value),
        "darker" => over(light_of, false, value),
        "longer" => over(length_of, true, value),
        "shorter" => over(length_of, false, value),
        "bigger" => over(size_of, true, value),
        // A shot that never read figures (no figure key) is left out, never read as "no figure".
        "figure" => {
            let asked = yes_no(value)?;
            Some(Box::new(move |shot| {
                shot.get("figure").is_some() && truthy(shot.get("figure")) == asked
            }))
        }
        "scale" => one_of(scale_of, &["wide", "medium", "close"], value),
        "height" => height_between(value),
        "room" => over(room_of, true, value),
        "moving" => one_of(moving_of, &["still", "subject", "camera"], value),
        _ => None,
    }
}

/// `SHOT_SORTS[sort](shot)`: smaller first.
fn sort_key(sort: &str, shot: &Value) -> f64 {
    match sort {
        "light" => -light_of(shot).unwrap_or(-1.0),
        "dark" => light_of(shot).unwrap_or(256.0),
        "length" => -length_of(shot).unwrap_or(f64::NAN),
        "size" => -size_of(shot).unwrap_or(-1.0),
        "motion" => -num(shot.get("motion")).unwrap_or(0.0),
        "time" => num(shot.get("start")).unwrap_or(f64::NAN),
        "wide" => height_of(shot).unwrap_or(101.0),
        "close" => -height_of(shot).unwrap_or(-1.0),
        "room" => -room_of(shot).unwrap_or(-1.0),
        _ => 0.0,
    }
}

/// The asked sort when it is one kino knows.
fn known_sort(sort: Option<&Value>) -> Option<&str> {
    sort.and_then(Value::as_str)
        .filter(|s| SORT_KEYS.contains(s))
}

/// Shots in the order of `sort` (ties keep the given order).
fn sorted(shots: Vec<Value>, sort: &str) -> Vec<Value> {
    let mut keyed: Vec<(f64, usize, Value)> = shots
        .into_iter()
        .enumerate()
        .map(|(index, shot)| (sort_key(sort, &shot), index, shot))
        .collect();
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    keyed.into_iter().map(|(_, _, shot)| shot).collect()
}

/// What a scan never measured, by filter key, in the original's order.
pub(crate) type Unmeasured = Vec<(&'static str, &'static str)>;

fn faces_unread(shots: &[Value]) -> bool {
    !shots.is_empty()
        && shots.iter().all(|s| {
            num(s.get("face")).is_none() && s.pointer("/subject/kind") != Some(&json!("face"))
        })
}

/// `unmeasuredOf`: speech without heard lines, faces on drawn footage or never read, figures
/// without Vision's people (or, on drawn footage, foreground) pass, movement without flow.
pub(crate) fn unmeasured_of(scan: &Value, heard: bool) -> Unmeasured {
    let shots = scan["shots"].as_array().map_or(&[][..], Vec::as_slice);
    let drawn = truthy(scan.get("drawn"));
    let mut out = Vec::new();
    if !heard {
        out.push(("speech", "no captions or listening in this scan"));
    }
    if drawn {
        out.push(("face", "drawn footage: faces not read"));
    } else if faces_unread(shots) {
        out.push(("face", "faces not read in this scan"));
    }
    let vision = &scan["vision"];
    if !(vision["people"] == Value::Bool(true)
        || (drawn && vision["foreground"] == Value::Bool(true)))
    {
        out.push(("figure", "figures not read in this scan"));
    }
    if vision["flow"] != Value::Bool(true) {
        out.push(("moving", "no optical flow in this scan"));
    }
    out
}

/// `narrowShots`' answer: the shots to list and the line that says what was asked.
pub(crate) struct View {
    pub shots: Vec<Value>,
    pub line: String,
}

/// `narrowShots`: a scan's shots narrowed by `filter` and ordered by `sort`. A key it cannot read
/// is said and left out, never refused; a fact the scan never measured is said, never read as no.
pub(crate) fn narrow_shots(
    shots: &[Value],
    filter: Option<&Value>,
    sort: Option<&Value>,
    unmeasured: &Unmeasured,
) -> View {
    if filter.is_none() && sort.is_none() {
        return View {
            shots: shots.to_vec(),
            line: String::new(),
        };
    }
    let mut why: Vec<(&str, &str)> = Vec::new();
    if faces_unread(shots) {
        why.push(("face", "faces not read in this scan"));
    }
    for (key, reason) in unmeasured {
        why.retain(|(k, _)| k != key);
        why.push((key, reason));
    }
    let reason_of = |key: &str| why.iter().find(|(k, _)| *k == key).map(|(_, r)| *r);
    let (mut used, mut used_keys, mut ignored, mut unknown, mut tests) = (
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::<Test>::new(),
    );
    if let Some(Value::Object(asked)) = filter {
        for (key, value) in asked {
            let known = FILTER_KEYS.contains(&key.as_str());
            if known && let Some(reason) = reason_of(key) {
                unknown.push(format!("{key} ({reason})"));
                continue;
            }
            match known.then(|| filter_test(key, value)).flatten() {
                Some(test) => {
                    tests.push(test);
                    used_keys.push(key.clone());
                    let shown = if value.is_object() || value.is_array() {
                        value.to_string()
                    } else {
                        js_text(value)
                    };
                    used.push(format!("{key}:{shown}"));
                }
                None => ignored.push(format!(
                    "{key}:{}",
                    short(&one_line(&value.to_string()), 20)
                )),
            }
        }
    }
    if let Some(given) = filter
        && !given.is_object()
    {
        ignored.push(format!(
            "filter {}",
            short(&one_line(&given.to_string()), 30)
        ));
    }
    let mut out: Vec<Value> = shots
        .iter()
        .filter(|shot| tests.iter().all(|test| test(shot)))
        .cloned()
        .collect();
    let order = known_sort(sort);
    if let Some(given) = sort
        && order.is_none()
    {
        ignored.push(format!("sort:{}", short(&one_line(&given.to_string()), 20)));
    }
    if let Some(order) = order {
        out = sorted(out, order);
    }
    let uses = |keys: &[&str]| used_keys.iter().any(|k| keys.contains(&k.as_str()));
    let count = |test: &dyn Fn(&Value) -> bool| shots.iter().filter(|s| test(s)).count();
    let lightless = if uses(&["brighter", "darker"]) {
        count(&|s| light_of(s).is_none())
    } else {
        0
    };
    let boxless = if uses(&["bigger"]) {
        count(&|s| size_of(s).is_none())
    } else {
        0
    };
    let unframed = if uses(&["scale", "height", "room"]) {
        count(&|s| framing_of(s).is_none())
    } else {
        0
    };
    let unmoved = if uses(&["moving"]) {
        count(&|s| !truthy(s.get("moving")))
    } else {
        0
    };
    let unread = if uses(&["figure"]) {
        count(&|s| s.get("figure").is_none())
    } else {
        0
    };
    let mut parts = vec![format!(
        "{}{}: {} of {} shot{}.",
        if used.is_empty() {
            "No filter".to_string()
        } else {
            format!("Filter {}", used.join(" "))
        },
        order
            .map(|o| format!(", sorted by {o}"))
            .unwrap_or_default(),
        out.len(),
        shots.len(),
        if shots.len() == 1 { "" } else { "s" }
    )];
    let said = |n: usize, text: &str| (n > 0).then(|| format!("{n} {text}"));
    parts.extend(said(
        lightless,
        "kept no light (an older scan) and are left out.",
    ));
    parts.extend(said(
        boxless,
        "have no face or salient box and are left out.",
    ));
    parts.extend(said(
        unframed,
        "have no figure or face box and are left out.",
    ));
    parts.extend(said(unmoved, "kept no movement measure and are left out."));
    parts.extend(said(
        unread,
        "have no figure measure (kept from an older scan, or no frame of the shot read figures) and are left out.",
    ));
    if !unknown.is_empty() {
        parts.push(format!("Not measured, left out: {}.", unknown.join(", ")));
    }
    if !ignored.is_empty() {
        parts.push(format!(
            "Not known, left out: {} (filter: {}; sort: {}).",
            ignored.join(", "),
            FILTER_KEYS.join(", "),
            SORT_KEYS.join(", ")
        ));
    }
    View {
        shots: out,
        line: parts.join(" "),
    }
}

/// One saved scan and the found video it belongs to.
pub(crate) struct SavedScan {
    pub candidate: Value,
    pub scan: Arc<Value>,
}

/// `savedScans`: every scanned video of the project, in the list's order (nothing downloaded).
pub(crate) fn saved_scans(svc: &AgentService, footage: &Value) -> Vec<SavedScan> {
    let list = candidates_of(footage);
    let ordered = order_of(footage)
        .into_iter()
        .filter_map(|code| list.iter().find(|e| text_of(e.get("code")) == code));
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for candidate in ordered.chain(list.iter()) {
        let id = text_of(candidate.get("id"));
        if !is_scanned(candidate) || seen.contains(&id) {
            continue;
        }
        seen.push(id.clone());
        let scan_id = crate::footage_scans::scan_id_of(&id);
        if let Some(scan) = crate::footage_scans::read_scan(&svc.config().data_dir, scan_id)
            .filter(|s| s["shots"].is_array())
        {
            out.push(SavedScan {
                candidate: candidate.clone(),
                scan,
            });
        }
    }
    out
}

fn has_face_and_place(shot: &Value) -> bool {
    has_face(shot)
        && truthy(shot.get("figure"))
        && framing_of(shot).is_some_and(|f| PLACE_SCALES.contains(&f.scale))
}

/// The filter that finds a face and a figure in one frame, medium or wider (`FACE_AND_PLACE`).
fn face_and_place() -> Value {
    json!({ "face": true, "figure": true, "scale": PLACE_SCALES })
}

/// `faceAndPlaceLine`: how many scanned shots show a face and a figure together at medium or
/// wider, per video, and the videos where faces or figures were not read. "" with no saved scan
/// (or, with `measured_only`, when no video read both).
pub(crate) fn face_and_place_line(scans: &[SavedScan], want: &str, measured_only: bool) -> String {
    if scans.is_empty() {
        return String::new();
    }
    let (mut found, mut unread) = (Vec::new(), Vec::new());
    let (mut total, mut read) = (0, 0);
    for saved in scans {
        let code = text_of(saved.candidate.get("code"));
        let mut missing: Vec<&str> = Vec::new();
        for (key, why) in unmeasured_of(&saved.scan, false) {
            if (key == "face" || key == "figure") && !missing.contains(&why) {
                missing.push(why);
            }
        }
        if !missing.is_empty() {
            unread.push(format!("{code} {}", missing.join(", ")));
            continue;
        }
        read += 1;
        let shots = saved.scan["shots"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        total += shots.len();
        for shot in shots.iter().filter(|s| has_face_and_place(s)) {
            found.push(format!("{code}.{}", text_of(shot.get("n"))));
        }
    }
    let asked = if want.is_empty() {
        String::new()
    } else {
        format!("want \"{}\": ", short(&one_line(want), 80))
    };
    let what = format!(
        "a face and a figure in one frame at medium or wider (a face under {}% of the frame's height, a starting guess; the place itself is not measured)",
        (CLOSE_FACE * 100.0).round()
    );
    let not_read = if unread.is_empty() {
        String::new()
    } else {
        format!(" Not read: {}.", unread.join("; "))
    };
    if read == 0 {
        if measured_only {
            return String::new();
        }
        return format!(
            "{asked}{what}: not measured in the {} scanned video{}.{not_read}",
            scans.len(),
            if scans.len() == 1 { "" } else { "s" }
        );
    }
    let head = format!(
        "{asked}{what}: {} of {total} shots in {read} scanned video{}",
        found.len(),
        if read == 1 { "" } else { "s" }
    );
    if found.is_empty() {
        return format!(
            "{head}: no shot shows both.{not_read} More footage: {}",
            search_call()
        );
    }
    let all = call_text(
        "library",
        &[
            ("topic", json!("footage")),
            ("scan", json!("all")),
            ("filter", face_and_place()),
        ],
    );
    format!(
        "{head} ({}{}).{not_read} All of them: {all}",
        found.iter().take(6).cloned().collect::<Vec<_>>().join(", "),
        if found.len() > 6 { ", \u{2026}" } else { "" }
    )
}

/// The project's imported found shots: (candidate id, shot, file name).
fn imported_shots(svc: &AgentService, project_id: &str) -> Vec<(String, Value, String)> {
    svc.media()
        .read_all_records()
        .unwrap_or_default()
        .into_iter()
        .filter(|item| kino_store::media_allowed_in(item, project_id))
        .filter_map(|item| {
            let footage = item.extra.get("footage").filter(|f| truthy(Some(f)))?;
            Some((
                text_of(footage.get("candidate")),
                footage.get("shot").cloned().unwrap_or(Value::Null),
                item.name.clone().unwrap_or_default(),
            ))
        })
        .collect()
}

/// scan:"all" (`scanAll`): every scanned video at once, narrowed by filter and sort, from saved
/// scans only. Per video: how many shots match, or the asked keys it never measured (that video's
/// shots are then left out). The matches follow, best first, up to 12.
pub(crate) async fn scan_all(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let footage = footage_of(&svc.agent_state().read(project_id).await?);
    let scans = saved_scans(svc, &footage);
    if scans.is_empty() {
        let next = if candidates_of(&footage).is_empty() {
            search_call()
        } else {
            scan_call("top")
        };
        return Ok(ToolResponse::ok(
            json!({ "videos": 0, "matches": 0, "shots": [] }),
            format!("No scanned video in this project yet, so no shot to filter: {next}"),
        )
        .with_next(next));
    }
    let filter = input.get("filter");
    let sort = input.get("sort");
    let asked: Vec<&String> = match filter {
        Some(Value::Object(map)) => map.keys().collect(),
        _ => Vec::new(),
    };
    let (mut per_video, mut matched) = (Vec::new(), Vec::new());
    let mut line = String::new();
    for saved in &scans {
        let code = text_of(saved.candidate.get("code"));
        let missing = unmeasured_of(&saved.scan, false);
        let mut unread: Vec<&str> = Vec::new();
        for key in &asked {
            if let Some((_, why)) = missing.iter().find(|(k, _)| k == key)
                && !unread.contains(why)
            {
                unread.push(why);
            }
        }
        if !unread.is_empty() {
            per_video.push(format!(
                "{code}: not measured ({}), left out",
                unread.join(", ")
            ));
            continue;
        }
        let shots = saved.scan["shots"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let view = narrow_shots(shots, filter, sort, &missing);
        if line.is_empty() {
            line = COUNT_TAIL.replace(&view.line, ".").into_owned();
        }
        per_video.push(format!("{code}: {} of {}", view.shots.len(), shots.len()));
        for (index, shot) in view.shots.into_iter().enumerate() {
            matched.push((
                code.clone(),
                text_of(saved.candidate.get("id")),
                shot,
                index,
            ));
        }
    }
    let order = known_sort(sort);
    matched.sort_by(|a, b| {
        let by = match order {
            Some(order) => sort_key(order, &a.2).total_cmp(&sort_key(order, &b.2)),
            None => num(b.2.get("score"))
                .unwrap_or(0.0)
                .total_cmp(&num(a.2.get("score")).unwrap_or(0.0)),
        };
        by.then(a.3.cmp(&b.3))
    });
    let imported = imported_shots(svc, project_id);
    let name_of = |id: &str, shot: &Value| {
        imported
            .iter()
            .find(|(c, n, _)| c == id && *n == shot["n"])
            .map(|(_, _, name)| name.clone())
    };
    let shown = &matched[..matched.len().min(SHOTS_SHOWN)];
    let mut lines = vec![
        format!(
            "{} scanned video{}, saved scans (nothing downloaded). {} {} match{}{}.",
            scans.len(),
            if scans.len() == 1 { "" } else { "s" },
            if line.is_empty() { "No filter." } else { &line },
            matched.len(),
            if matched.len() == 1 { "" } else { "es" },
            if matched.len() > shown.len() {
                format!(", best {}", shown.len())
            } else {
                String::new()
            }
        ),
        format!("Per video: {}", per_video.join(" \u{b7} ")),
    ];
    let mut rows = Vec::new();
    for (code, id, shot, _) in shown {
        let name = name_of(id, shot);
        lines.push(format!(
            "{}{}",
            shot_line(code, shot),
            name.as_ref()
                .map(|n| format!(" \u{b7} imported as \"{}\"", short(n, 40)))
                .unwrap_or_default()
        ));
        let mut row = json!({ "code": format!("{code}.{}", text_of(shot.get("n"))),
            "start": shot["start"], "end": shot["end"] });
        if let Some(framing) = framing_of(shot) {
            row["scale"] = json!(framing.scale);
        }
        if let Some(name) = name {
            row["imported"] = json!(name);
        }
        rows.push(row);
    }
    lines.push(face_and_place_line(
        &scans,
        &text_of(footage.get("want")),
        false,
    ));
    let next = shown
        .iter()
        .find(|(_, id, shot, _)| name_of(id, shot).is_none())
        .map_or_else(search_call, |(code, _, shot, _)| {
            crate::footage_take::import_call(code, std::slice::from_ref(&shot["n"]))
        });
    let text = lines
        .into_iter()
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    Ok(ToolResponse::ok(
        json!({ "videos": scans.len(), "matches": matched.len(), "shots": rows }),
        text,
    )
    .with_next(next))
}
