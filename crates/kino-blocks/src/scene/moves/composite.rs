//! Two or more pictures on screen at once. split-screen: 2 to 4 clips in panes, each cropped on
//! its subject, arriving one after another. picture-in-picture: one clip as an inset in a corner
//! over the shot under it.
//!
//! Every pane is a copy of its clip (the same file from the moment it is at, muted unless it is
//! the one heard) in a clipped group, so the scene's own layers stay as they are.
use super::crop::{Found, Sighting, cover_box, file_second, number_or, plays, subject_in};
use super::fields::Input;
use super::kit::{Curve, FADE, SETTLE, entering, hide, motion, show, span, with};
use super::runner::{Behavior, Ctx, Finish, Part, Place};
use crate::BlocksError;
use crate::formats::{RectBox, safe_area};
use crate::scene::style::Frame;
use crate::scene::values::{Fields, Object, create_layer, object, round, round_to, whole};
use kino_schema::LayerType;
use serde_json::{Value, json};

/// Each pane slides in by this share of the frame, for this long, this long after the one before.
const PANE_TRAVEL: f64 = 0.1;
const PANE_IN: f64 = 0.5;
const PANE_STAGGER: f64 = 0.12;
/// Each later pane takes this much longer: equal timings read as machine-made.
const PANE_LONGER: f64 = 0.06;
/// The inset pops from this scale, for this long.
const INSET_FROM: f64 = 0.88;
const INSET_IN: f64 = 0.35;
const FADE_IN: f64 = 0.3;
const DIVIDER: &str = "#0B0B0C";

pub const SPLIT_SCREEN: Behavior = Behavior::new(split_screen);
pub const PICTURE_IN_PICTURE: Behavior = Behavior::new(picture_in_picture);

/// Pixels kept free on each side of the frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sides {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
}

/// The safe area's margin on each side of the frame.
fn safe_sides(frame: Frame) -> Sides {
    let safe = safe_area(frame.width, frame.height);
    Sides {
        left: safe.x,
        top: safe.y,
        right: (frame.width - safe.x - safe.width).max(0.0),
        bottom: (frame.height - safe.y - safe.height).max(0.0),
    }
}

/// One pane of a split screen in scene pixels; `points` is its outline when its sides lean.
struct Pane {
    area: RectBox,
    points: Option<[[f64; 2]; 4]>,
}

/// The panes of a split screen, left to right or top to bottom.
fn split_panes(
    frame: Frame,
    count: usize,
    layout: &str,
    gap: f64,
    margin: Sides,
    slant: f64,
) -> Vec<Pane> {
    let inner = RectBox::new(
        margin.left,
        margin.top,
        frame.width - margin.left - margin.right,
        frame.height - margin.top - margin.bottom,
    );
    let many = count as f64;
    let straight = |area| Pane { area, points: None };
    let cut = |value| round_to(value, 1);
    let indexes = (0..count).map(|index| index as f64);
    match layout {
        "stacked" => {
            let height = (inner.height - gap * (many - 1.0)) / many;
            let top = |index| cut(inner.y + index * (height + gap));
            let row = |index| RectBox::new(inner.x, top(index), inner.width, cut(height));
            indexes.map(|index| straight(row(index))).collect()
        }
        "side" => {
            let width = (inner.width - gap * (many - 1.0)) / many;
            let left = |index| cut(inner.x + index * (width + gap));
            let column = |index| RectBox::new(left(index), inner.y, cut(width), inner.height);
            indexes.map(|index| straight(column(index))).collect()
        }
        _ => (0..count)
            .map(|index| leaning_pane(inner, count, index, gap, slant))
            .collect(),
    }
}

/// A column whose dividers lean `slant` degrees: right at the top, left at the bottom.
fn leaning_pane(inner: RectBox, count: usize, index: usize, gap: f64, slant: f64) -> Pane {
    let lean = (inner.height / 2.0) * ((slant * std::f64::consts::PI) / 180.0).tan();
    let step = inner.width / count as f64;
    let (top, bottom) = (inner.y, inner.y + inner.height);
    let (start, end) = (inner.x, inner.x + inner.width);
    let divider = |number: usize| inner.x + number as f64 * step;
    let left = |lean: f64| match index {
        0 => start,
        _ => divider(index) + lean + gap / 2.0,
    };
    let right = |lean: f64| match index + 1 == count {
        true => end,
        false => divider(index + 1) + lean - gap / 2.0,
    };
    let points = [
        [left(lean), top],
        [right(lean), top],
        [right(-lean), bottom],
        [left(-lean), bottom],
    ]
    .map(|spot| spot.map(|value| round_to(value, 1)));
    let across = points.map(|[x, _]| x);
    let x = across.into_iter().fold(f64::INFINITY, f64::min).max(start);
    let far = across.into_iter().fold(f64::NEG_INFINITY, f64::max);
    let width = far.min(end) - x;
    Pane {
        area: RectBox::new(round_to(x, 1), top, round_to(width, 1), inner.height),
        points: Some(points),
    }
}

/// The inset's box: `size` of the frame's width at the clip's `aspect`, `margin` px from the edges.
fn inset_box(frame: Frame, corner: &str, size: f64, aspect: f64, margin: [f64; 2]) -> RectBox {
    let mut width = frame.width * size;
    let mut height = width / aspect;
    // A tall inset keeps to 60% of the frame's height.
    if height > frame.height * 0.6 {
        height = frame.height * 0.6;
        width = height * aspect;
    }
    let x = match corner.ends_with("right") {
        true => frame.width - margin[0] - width,
        false => margin[0],
    };
    let y = match corner.starts_with("bottom") {
        true => frame.height - margin[1] - height,
        false => margin[1],
    };
    let cut = |value| round_to(value, 1);
    RectBox::new(cut(x), cut(y), cut(width), cut(height))
}

/// The clip or picture a named layer stands for: itself, or the only one in its group.
fn clip_of<'a>(ctx: &Ctx<'a>, field: &str, layer: &'a Object) -> Result<&'a Object, BlocksError> {
    let (id, kind) = (layer.string("id"), layer.string("type"));
    if matches!(kind, "video" | "image") {
        return Ok(layer);
    }
    if kind != "group" {
        return ctx.refuse(format!(
            "{field}: {id} is a {kind} layer; give video or picture layers."
        ));
    }
    let mut inside = ctx.media_of(id);
    inside.retain(|layer| layer.get("isMask") != Some(&json!(true)));
    match inside.as_slice() {
        [only] => Ok(only),
        _ => ctx.refuse(format!(
            "{field}: {id} is a group holding {} clips or pictures; give a video or picture layer, or a group that holds exactly one.",
            inside.len()
        )),
    }
}

/// The size of a clip's or picture's file, else its layer's box.
fn source_of(ctx: &Ctx, layer: &Object) -> Frame {
    if let Some((width, height)) = ctx.facts.sizes.get(layer.string("src")) {
        return Frame {
            width: *width,
            height: *height,
        };
    }
    let side = |key: &str, usual: f64| match layer.number(key) {
        0.0 => usual,
        size => size,
    };
    Frame {
        width: side("width", ctx.frame.width),
        height: side("height", ctx.frame.height),
    }
}

/// A layer the move adds only for how it looks.
fn decor(kind: LayerType, fields: Value) -> Object {
    let layer = create_layer(kind, fields);
    with(with(layer, "role", "decor"), "allowOverlap", true)
}

/// A clip's copy in its pane.
struct PaneCopy {
    part: Part,
    /// What its crop was aimed at; None is the middle of the picture.
    on: Option<Found>,
    /// The crop cuts part of the subject.
    cut: bool,
    ends_early: bool,
}

impl PaneCopy {
    /// A crop with no marked subject and no measured face is a guess.
    fn is_guess(&self) -> bool {
        !matches!(self.on, Some(Found::Mark | Found::Face))
    }

    fn what_is_cut(&self) -> &'static str {
        match self.on {
            Some(Found::Face) => "face",
            _ => "subject",
        }
    }
}

/// Whether a crop cuts a subject; a salient area is a wide guess, so it cannot be cut.
fn cuts_subject(subject: Option<Sighting>, crop: RectBox, area: RectBox) -> bool {
    let Some(seen) = subject.filter(|seen| seen.found != Found::Salient) else {
        return false;
    };
    let left = crop.x + seen.area.x * crop.width;
    let top = crop.y + seen.area.y * crop.height;
    let right = left + seen.area.width * crop.width;
    let bottom = top + seen.area.height * crop.height;
    left < -1.0 || top < -1.0 || right > area.width + 1.0 || bottom > area.height + 1.0
}

/// Adds a copy of `from` in the group `holder`, cropped to cover `area` on its subject, playing
/// its file from the move's start.
fn copy_clip(
    ctx: &mut Ctx,
    part: &str,
    from: &Object,
    area: RectBox,
    holder: Part,
    place: Place,
    heard: bool,
) -> PaneCopy {
    let video = from.string("type") == "video";
    let (start, length) = (ctx.start, ctx.duration);
    let speed = number_or(from, "mediaSpeed", 1.0);
    let playing = plays(from, start);
    let second = match (video, playing) {
        (false, _) => 0.0,
        (true, true) => round(file_second(from, start)),
        (true, false) => round(from.number("mediaOffset")),
    };
    let samples = ctx.facts.subjects.get(from.string("id"));
    let subject = video
        .then(|| {
            let samples = samples.map(Vec::as_slice).unwrap_or_default();
            subject_in(from, samples, second, second + length * speed)
        })
        .flatten();
    let pane = Frame {
        width: area.width,
        height: area.height,
    };
    let crop = cover_box(
        source_of(ctx, from),
        pane,
        subject.map(|seen| seen.center),
        1.0,
    );
    // The copy never plays past the end of its file: it holds the last frame instead.
    let file_length = from.number("mediaSourceDuration");
    let room = match video && file_length > 0.0 {
        true => (file_length - second) / speed,
        false => f64::INFINITY,
    };
    let mut copy = from.clone();
    for key in [
        "id",
        "name",
        "animations",
        "move",
        "recipe",
        "parentId",
        "isMask",
    ] {
        copy.remove(key);
    }
    copy.extend(object(json!({
        "x": crop.x, "y": crop.y, "width": crop.width, "height": crop.height,
        "opacity": 1.0, "rotation": 0.0, "scaleX": 1.0, "scaleY": 1.0,
    })));
    if video {
        let volume = match heard && !playing {
            true => number_or(from, "volume", 1.0),
            false => 0.0,
        };
        copy.put("mediaStart", start);
        copy.put("mediaOffset", second);
        copy.put("mediaDuration", round((length + 0.04).min(room.max(0.04))));
        copy.put("volume", volume);
        if room < length {
            copy.put("mediaFreeze", "last");
        }
    }
    let kind = if video {
        LayerType::Video
    } else {
        LayerType::Image
    };
    PaneCopy {
        part: ctx.add_at(part, decor(kind, Value::Object(copy)), place, Some(holder)),
        on: subject.map(|seen| seen.found),
        cut: cuts_subject(subject, crop, area),
        ends_early: room < length,
    }
}

/// Mutes a clip that starts playing during the move: its copy began at the move's start, so its
/// own sound would run out of step. Says when the mute begins.
fn mute_under(ctx: &mut Ctx, clip: &Object) -> Option<f64> {
    let begins = clip.number("mediaStart");
    let level = number_or(clip, "volume", 1.0);
    let silent = clip.string("type") != "video" || level == 0.0;
    if silent || plays(clip, ctx.start) || begins <= ctx.start || begins >= ctx.end {
        return None;
    }
    let muted = motion(
        "Mute under panes",
        span(begins, ctx.end - begins),
        FADE,
        json!({ "volume": 0.0 }),
        json!({ "volume": 0.0 }),
    );
    let back = motion(
        "Sound back",
        span(ctx.end, 0.05),
        FADE,
        json!({ "volume": 0.0 }),
        json!({ "volume": level }),
    );
    ctx.animate_layer(clip, "composite", "mute", muted);
    ctx.animate_layer(clip, "composite", "unmute", back);
    Some(begins)
}

/// Just above the highest clip, picture or group (and that group's parts), so under any text.
fn above_footage(ctx: &Ctx, named: &[&Object]) -> Place {
    let mut footage = ctx.top_layers();
    footage.retain(|layer| matches!(layer.string("type"), "video" | "image" | "group"));
    footage.extend(named);
    let Some(highest) = footage
        .into_iter()
        .max_by_key(|layer| ctx.order(layer.string("id")))
    else {
        return Place::Top;
    };
    let top = highest.string("id");
    let within = |layer: &&Object| {
        let groups = ctx.parents(layer.string("id"));
        groups.iter().any(|group| group.string("id") == top)
    };
    Place::above(ctx.scene_layers().iter().rfind(within).unwrap_or(highest))
}

/// Shows a layer from the move's start and hides it at its end.
fn during(ctx: &mut Ctx, part: Part) {
    if ctx.start > 0.0 {
        ctx.animate(part, "show", show(ctx.start));
    }
    ctx.animate(part, "hide", hide(ctx.end));
}

/// The ready call that aims a crop: look at the clip, then mark where its subject is.
fn mark_call(ctx: &Ctx, clip: &Object) -> String {
    let (id, time) = (clip.string("id"), round(ctx.start));
    format!(
        "look {{mode:\"source\", layer:\"{id}\"}} then mark_subject {{layer:\"{id}\", t:{time}, box:[x,y,w,h]}}"
    )
}

/// The entrance that fits: no travel with reduced motion.
fn entrance_of<'i>(ctx: &Ctx, input: &'i Object, usual: &'static str) -> &'i str {
    match input.text("entrance") {
        Some("cut") => "cut",
        _ if ctx.reduced => "fade",
        asked => asked.unwrap_or(usual),
    }
}

// ---- split-screen ----

fn split_screen(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let named = ctx.all_named("layers")?;
    let ids: Vec<&str> = named.iter().map(|layer| layer.string("id")).collect();
    if (1..ids.len()).any(|index| ids[..index].contains(&ids[index])) {
        return ctx.refuse("layers: give each clip once (one per pane).");
    }
    let mut clips = Vec::new();
    for layer in &named {
        clips.push(clip_of(ctx, "layers", layer)?);
    }
    let heard = input.amount("sound").unwrap_or(1.0);
    if heard > clips.len() as f64 {
        let count = clips.len();
        return ctx.refuse(format!(
            "sound: {heard} is past the {count} panes; give sound 1 to {count}, or 0 for none."
        ));
    }
    let frame = ctx.frame;
    let layout = input.text("layout").unwrap_or(match frame.portrait() {
        true => "stacked",
        false => "side",
    });
    let gap = input
        .amount("gap")
        .unwrap_or_else(|| whole(frame.width.min(frame.height) * 0.01));
    let (margin, raised) = pane_margin(frame, input.amount("margin").unwrap_or(0.0));
    let slant = input.amount("slant").unwrap_or(12.0);
    let panes = split_panes(frame, clips.len(), layout, gap, margin, slant);
    note_narrow_panes(ctx, &panes, layout);
    if let Some(asked) = raised {
        ctx.note(format!("margin {asked}px raised to the safe area on each side it was under ({}px left, {}px top): a pane closer would read as cut off", margin.left, margin.top));
    }
    let color = ctx.color("color", DIVIDER);
    let plate = decor(
        LayerType::Rectangle,
        json!({ "x": 0.0, "y": 0.0, "width": frame.width, "height": frame.height, "fill": color }),
    );
    let plate = ctx.add_at("plate", plate, above_footage(ctx, &named), None);
    during(ctx, plate);
    let mut arrival = Arrival::of(ctx, input, layout);
    let mut below = plate;
    let mut report = Vec::new();
    let mut guesses: Vec<(usize, &Object, bool)> = Vec::new();
    for (index, pane) in panes.iter().enumerate() {
        let (number, clip) = (index + 1, clips[index]);
        let radius = input.amount("radius").unwrap_or(0.0);
        let place = Place::Above(ctx.id_of(below));
        let (holder, inside) = add_pane(ctx, number, pane, radius, place);
        let made = copy_clip(
            ctx,
            &format!("clip-{number}"),
            clip,
            pane.area,
            holder,
            inside,
            number as f64 == heard,
        );
        below = made.part;
        if clip.string("type") == "video" && made.is_guess() {
            guesses.push((number, clip, made.on.is_some()));
        }
        report.push(pane_report(number, ids[index], &made));
        arrival.bring_in(ctx, holder, pane.area, index);
    }
    let sound = sound_report(ctx, &clips, heard);
    let guess = guess_report(ctx, &guesses);
    ctx.note(format!(
        "{guess}split-screen {layout}, {} panes, gap {gap}px: {}; {sound}",
        clips.len(),
        report.join("; ")
    ));
    Ok(Finish::at(ctx.end))
}

/// The margin on each side, and the one asked for when it had to grow: a pane nearer to the
/// frame's edge than the safe area reads as cut off.
fn pane_margin(frame: Frame, asked: f64) -> (Sides, Option<f64>) {
    if asked <= 0.0 {
        return (Sides::default(), None);
    }
    let safe = safe_sides(frame);
    let margin = Sides {
        left: safe.left.max(asked),
        right: safe.right.max(asked),
        top: safe.top.max(asked),
        bottom: safe.bottom.max(asked),
    };
    let sides = [margin.left, margin.right, margin.top, margin.bottom];
    let grew = sides.iter().any(|side| *side > asked);
    (margin, grew.then_some(asked))
}

fn note_narrow_panes(ctx: &mut Ctx, panes: &[Pane], layout: &str) {
    let stacked = layout == "stacked";
    let share = |pane: &Pane| match stacked {
        true => pane.area.height / ctx.frame.height,
        false => pane.area.width / ctx.frame.width,
    };
    let narrow = panes.iter().map(share).fold(f64::INFINITY, f64::min);
    if narrow < 0.2 {
        let (side, other) = match stacked {
            true => ("tall", "side"),
            false => ("wide", "stacked"),
        };
        let percent = whole(narrow * 100.0);
        ctx.note(format!("each pane is {percent}% of the frame {side}: fewer layers, or layout:\"{other}\", keeps more of each shot"));
    }
}

/// Adds a pane's group and, for a leaning one, the mask with its outline. Returns the group and
/// where its clip goes.
fn add_pane(ctx: &mut Ctx, number: usize, pane: &Pane, radius: f64, place: Place) -> (Part, Place) {
    let RectBox {
        x,
        y,
        width,
        height,
    } = pane.area;
    let leaning = pane.points.is_some();
    let radius = if leaning { 0.0 } else { radius };
    let group = decor(
        LayerType::Group,
        json!({ "x": x, "y": y, "width": width, "height": height,
            "clipContent": !leaning, "isMaskGroup": leaning, "radius": radius }),
    );
    let holder = ctx.add_at(&format!("pane-{number}"), group, place, None);
    let Some(points) = pane.points else {
        return (holder, Place::Above(ctx.id_of(holder)));
    };
    let corner = |(index, [across, down]): (usize, &[f64; 2])| {
        let step = if index == 0 { "M" } else { "L" };
        let (across, down) = (round_to(across - x, 1), round_to(down - y, 1));
        format!("{step}{across} {down} ")
    };
    let outline: String = points.iter().enumerate().map(corner).collect();
    let mask = decor(
        LayerType::Path,
        json!({ "x": 0.0, "y": 0.0, "width": width, "height": height,
            "path": outline + "Z", "fill": "#FFFFFF", "isMask": true }),
    );
    let place = Place::Above(ctx.id_of(holder));
    let mask = ctx.add_at(&format!("mask-{number}"), mask, place, Some(holder));
    (holder, Place::Above(ctx.id_of(mask)))
}

/// How the panes arrive: sliding in from alternate sides (down and up for columns, right and left
/// for rows), fading in, or all at once.
struct Arrival {
    entrance: String,
    rows: bool,
    stagger: f64,
    settle: Curve,
}

impl Arrival {
    fn of(ctx: &Ctx, input: &Object, layout: &str) -> Self {
        let entrance = entrance_of(ctx, input, "slide").to_string();
        Self {
            stagger: match entrance.as_str() {
                "cut" => 0.0,
                _ => input.amount("stagger").unwrap_or(PANE_STAGGER),
            },
            entrance,
            rows: layout == "stacked",
            settle: ctx.ease(SETTLE),
        }
    }

    fn bring_in(&mut self, ctx: &mut Ctx, pane: Part, area: RectBox, index: usize) {
        let at = round(ctx.start + index as f64 * self.stagger);
        if at > 0.0 {
            ctx.animate(pane, "show", show(at));
        }
        ctx.animate(pane, "hide", hide(ctx.end));
        if self.entrance == "cut" {
            return;
        }
        let (mut from, mut to) = (json!({ "opacity": 0.0 }), json!({ "opacity": 1.0 }));
        let longer = index as f64 * PANE_LONGER;
        let (mut length, mut easing) = (FADE_IN, FADE);
        if self.entrance == "slide" {
            let sign = if index % 2 == 1 { 1.0 } else { -1.0 };
            let (key, rest, size) = match self.rows {
                true => ("x", area.x, ctx.frame.width),
                false => ("y", area.y, ctx.frame.height),
            };
            from[key] = round_to(rest + sign * size * PANE_TRAVEL, 1).into();
            to[key] = rest.into();
            (length, easing) = (PANE_IN, self.settle);
        }
        let arrives = entering("Pane in", span(at, length + longer), easing, from, to);
        ctx.animate(pane, "in", arrives);
    }
}

fn pane_report(number: usize, id: &str, made: &PaneCopy) -> String {
    let mut text = format!("{number} {id}");
    if let Some(on) = made.on {
        text += &format!(" on its {}", on.phrase());
    }
    if made.cut {
        let what = made.what_is_cut();
        text += &format!(" ({what} cut: mark a tighter subject or use fewer panes)");
    }
    if made.ends_early {
        text += " (its file ends early: holds the last frame)";
    }
    text
}

/// Mutes the clips that would run out of step, and says which sound is heard.
fn sound_report(ctx: &mut Ctx, clips: &[&Object], heard: f64) -> String {
    let mut muted = Vec::new();
    for clip in clips {
        if let Some(from) = mute_under(ctx, clip) {
            muted.push(format!(
                "{} muted from {} s",
                clip.string("id"),
                round(from)
            ));
        }
    }
    let heard_clip = (heard >= 1.0).then(|| clips[heard as usize - 1]);
    let mut text = match heard_clip.filter(|clip| clip.string("type") == "video") {
        None => "panes silent".to_string(),
        Some(clip) if plays(clip, ctx.start) => {
            let length = clip.number("mediaDuration");
            let stops = clip.number("mediaStart") + length;
            let early = length > 0.0 && stops < ctx.end - 0.05;
            let until = match early {
                true => format!(" until {} s, then silence", round(stops)),
                false => String::new(),
            };
            let id = clip.string("id");
            format!("sound: {id} plays under the panes with its own sound{until}")
        }
        Some(_) => format!("sound: pane {heard}"),
    };
    if !muted.is_empty() {
        text += &format!(
            "; {} (its own sound would run out of step with its pane)",
            muted.join(", ")
        );
    }
    text
}

/// What to call first when a crop is a guess: (pane number, clip, whether the eye's place is known).
fn guess_report(ctx: &Ctx, guesses: &[(usize, &Object, bool)]) -> String {
    let Some(((number, clip, seen), others)) = guesses.split_first() else {
        return String::new();
    };
    let aimed = if *seen {
        "where the eye goes"
    } else {
        "its center"
    };
    let others: Vec<&str> = others
        .iter()
        .map(|(_, clip, _)| clip.string("id"))
        .collect();
    let same = match others.is_empty() {
        true => String::new(),
        false => format!("; the same for {}", others.join(", ")),
    };
    let call = mark_call(ctx, clip);
    format!("{call}: pane {number} is cropped on {aimed}{same}. ")
}

// ---- picture-in-picture ----

fn picture_in_picture(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let from = ctx.named("layer")?;
    let clip = clip_of(ctx, "layer", from)?;
    let frame = ctx.frame;
    let short = frame.width.min(frame.height);
    let source = source_of(ctx, clip);
    let aspect = match input.text("shape") {
        Some("wide") => 16.0 / 9.0,
        Some("square") => 1.0,
        Some("tall") => 9.0 / 16.0,
        _ => source.width / source.height,
    };
    let corner = input.text("corner").unwrap_or("top-right");
    let right = corner.ends_with("right");
    let border = input
        .amount("border")
        .unwrap_or_else(|| whole(short * 0.005).max(2.0));
    // To the border's outer edge; by default the safe area's edge on that side.
    let safe = safe_sides(frame);
    let usual = [
        if right { safe.right } else { safe.left },
        match corner.starts_with("bottom") {
            true => safe.bottom,
            false => safe.top,
        },
    ];
    let margin = input
        .amount("margin")
        .map_or(usual, |margin| [margin, margin]);
    let size = input
        .amount("size")
        .unwrap_or(if frame.portrait() { 0.45 } else { 0.3 });
    let area = inset_box(
        frame,
        corner,
        size,
        aspect,
        margin.map(|side| side + border),
    );
    let radius = match input.flag("rounded") {
        Some(false) => 0.0,
        _ => whole(area.width.min(area.height) * 0.06),
    };
    note_what_is_under(ctx, from)?;

    // One holder carries the border and the inset together, so a move or a fix keeps them as one.
    let cut = |value| round_to(value, 1);
    let outer = RectBox::new(
        cut(area.x - border),
        cut(area.y - border),
        cut(area.width + 2.0 * border),
        cut(area.height + 2.0 * border),
    );
    let pip = decor(
        LayerType::Group,
        json!({ "x": outer.x, "y": outer.y, "width": outer.width, "height": outer.height }),
    );
    let pip = ctx.add_at("pip", pip, above_footage(ctx, &[from]), None);
    let color = ctx.color("color", "#FFFFFF");
    let plate = decor(
        LayerType::Rectangle,
        json!({ "x": 0.0, "y": 0.0, "width": outer.width, "height": outer.height,
            "radius": if radius > 0.0 { radius + border } else { 0.0 }, "fill": color,
            "shadow": { "color": "#00000080", "x": 0.0, "y": whole(short * 0.008), "blur": whole(short * 0.03) } }),
    );
    let place = Place::Above(ctx.id_of(pip));
    let plate = ctx.add_at("border", plate, place, Some(pip));
    let holder = decor(
        LayerType::Group,
        json!({ "x": border, "y": border, "width": area.width, "height": area.height,
            "clipContent": true, "radius": radius }),
    );
    let place = Place::Above(ctx.id_of(plate));
    let holder = ctx.add_at("inset", holder, place, Some(pip));
    let place = Place::Above(ctx.id_of(holder));
    let heard = input.flag("sound") == Some(true);
    let made = copy_clip(ctx, "clip", clip, area, holder, place, heard);
    let muted = mute_under(ctx, clip);
    during(ctx, pip);
    let travel = outer.width + margin[0];
    let away = if right { travel } else { -travel };
    inset_in(ctx, pip, entrance_of(ctx, input, "pop"), outer.x, away);
    note_inset(ctx, corner, clip, area, border, &made, muted);
    Ok(Finish::at(ctx.end))
}

/// The inset's entrance; `away` is how far a slide comes from.
fn inset_in(ctx: &mut Ctx, pip: Part, entrance: &str, x: f64, away: f64) {
    let settle = ctx.ease(SETTLE);
    let (length, easing, from, to) = match entrance {
        "cut" => return,
        "pop" => (
            INSET_IN,
            settle,
            json!({ "scaleX": INSET_FROM, "scaleY": INSET_FROM, "opacity": 0.0 }),
            json!({ "scaleX": 1.0, "scaleY": 1.0, "opacity": 1.0 }),
        ),
        "slide" => (
            INSET_IN,
            settle,
            json!({ "x": round_to(x + away, 1), "opacity": 1.0 }),
            json!({ "x": x, "opacity": 1.0 }),
        ),
        _ => (
            FADE_IN,
            FADE,
            json!({ "opacity": 0.0 }),
            json!({ "opacity": 1.0 }),
        ),
    };
    let arrives = entering("Inset in", span(ctx.start, length), easing, from, to);
    ctx.animate(pip, "in", arrives);
}

/// Says so when no other shot fills the frame under the inset, or the clip itself hides it.
fn note_what_is_under(ctx: &mut Ctx, from: &Object) -> Result<(), BlocksError> {
    let (id, frame, start) = (from.string("id"), ctx.frame, ctx.start);
    let fills = |ctx: &Ctx, id: &str| -> Result<bool, BlocksError> {
        let area = ctx.box_at(id, start)?;
        let covers = area.width >= frame.width * 0.9 && area.height >= frame.height * 0.9;
        Ok(covers && ctx.shown_at(id, start))
    };
    let mut under = Vec::new();
    for layer in ctx.top_layers() {
        let other = layer.string("id");
        let shot = matches!(layer.string("type"), "video" | "image" | "group");
        if other != id && shot && fills(ctx, other)? {
            under.push(ctx.order(other));
        }
    }
    if under.is_empty() {
        ctx.note("nothing fills the frame under the inset at its start: put the main shot full frame (frame_shot) so the inset sits over it");
    } else if fills(ctx, id)? && !under.iter().any(|order| *order > ctx.order(id)) {
        ctx.note(format!("move_layers {{layers:[\"{id}\"], position:\"bottom\"}}: {id} fills the frame above the main shot, so its inset would show the same picture twice (the main shot then shows under the inset)"));
    }
    Ok(())
}

fn note_inset(
    ctx: &mut Ctx,
    corner: &str,
    clip: &Object,
    area: RectBox,
    border: f64,
    made: &PaneCopy,
    muted: Option<f64>,
) {
    let mut text = String::new();
    if clip.string("type") == "video" && made.is_guess() {
        let aimed = match made.on {
            Some(_) => "where the eye goes",
            None => "its center",
        };
        let call = mark_call(ctx, clip);
        text += &format!("{call}: the inset is cropped on {aimed}. ");
    }
    let [width, height, x, y] = [area.width, area.height, area.x, area.y].map(whole);
    text +=
        &format!("picture-in-picture {corner}: {width}x{height} at {x}, {y}, border {border}px");
    if let Some(on) = made.on {
        text += &format!(", cropped on its {}", on.phrase());
    }
    if made.cut {
        let what = made.what_is_cut();
        text += &format!(" ({what} cut: a bigger size or shape:\"clip\" keeps it whole)");
    }
    if made.ends_early {
        text += " (its file ends early: holds the last frame)";
    }
    if let Some(from) = muted {
        let (id, from) = (clip.string("id"), round(from));
        text += &format!(
            "; {id} muted from {from} s (its own sound would run out of step with its inset)"
        );
    }
    ctx.note(text);
}
