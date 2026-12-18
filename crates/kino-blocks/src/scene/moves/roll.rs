//! roll: a run of words, pictures or clips that speeds up and lands on the one that matters
//! (feature names cut faster and faster beside "NEW", a wheel of app names that slows on the last).
//!
//! The time each item shows goes from `first` to `last` along `ramp`; the land then holds. Each
//! item writes a cue (`<id>.1`, `<id>.2`, ..., `<id>.land`) so a tick or a hit can sit on it.
use super::fields::Input;
use super::kit::{FADE, FLY, SETTLE, entering, hide, leaving, motion, show, span};
use super::runner::{Behavior, Ctx, Finish, Part, refuse};
use super::text::lay_out_made;
use crate::BlocksError;
use crate::formats::{RectBox, safe_area};
use crate::scene::build::{Media, TextSpec, text_layer};
use crate::scene::style::Frame;
use crate::scene::values::{Fields, Object, create_layer, object, round, round_to, whole};
use kino_schema::LayerType;
use kino_text::FontRegistry;
use serde_json::{Value, json};

pub const ROLL: Behavior = Behavior::new(roll);

/// How the time per item goes from the first to the last.
pub const RAMPS: [&str; 3] = ["expo", "linear", "none"];

/// Seconds each of `count` items shows, from `first` to `last`: expo shrinks by the same ratio
/// each step (a long first look, then a run of quick ones), linear by the same amount, none keeps
/// every one at `first`.
pub fn ramp_times(count: usize, first: f64, last: f64, ramp: &str) -> Vec<f64> {
    if count == 0 {
        return Vec::new();
    }
    if count == 1 || ramp == "none" {
        return vec![round(first); count];
    }
    (0..count)
        .map(|index| {
            let share = index as f64 / (count - 1) as f64;
            round(if ramp == "linear" {
                first + (last - first) * share
            } else {
                first * (last / first).powf(share)
            })
        })
        .collect()
}

const LAND_HOLD: f64 = 2.0;
/// The wheel: the middle item at full size; its neighbors smaller and dim; two away, gone.
const NEIGHBOR_SCALE: f64 = 0.68;
const NEIGHBOR_OPACITY: f64 = 0.32;
/// The wheel slows into the land: its last step takes about four times a fast one.
const WHEEL_LAND: f64 = 0.55;

/// One thing that rolls.
enum Item<'a> {
    /// One of the scene's own layers.
    Layer(&'a Object),
    /// An uploaded picture, named by its text.
    Picture(String, Media),
    Word(String),
}

impl Item<'_> {
    /// What names it, to tell whether it is the land too.
    fn key(&self) -> &str {
        match self {
            Item::Layer(layer) => layer.string("id"),
            Item::Picture(text, _) | Item::Word(text) => text,
        }
    }

    fn is_word(&self) -> bool {
        matches!(self, Item::Word(_))
    }
}

/// A word, or an uploaded picture when one has that name.
fn item_of(ctx: &Ctx, text: &str) -> Item<'static> {
    match ctx.picture(text) {
        Ok(media) => Item::Picture(text.to_string(), media),
        Err(_) => Item::Word(text.to_string()),
    }
}

/// Every item in order, the land last.
fn items_of<'a>(ctx: &mut Ctx<'a>, input: &Object) -> Result<Vec<Item<'a>>, BlocksError> {
    let mut items = Vec::new();
    if input.has("layers") {
        for id in input.texts("layers") {
            items.push(Item::Layer(ctx.layer(id, "layers")?));
        }
    } else {
        for text in input.texts("items") {
            items.push(item_of(ctx, text));
        }
    }
    if let Some(land) = input.text("land") {
        let land = if input.has("layers") {
            Item::Layer(ctx.layer(land, "land")?)
        } else {
            item_of(ctx, land)
        };
        items.retain(|item| item.key() != land.key());
        items.push(land);
    }
    if items.len() < 2 {
        return refuse("roll needs at least two items besides the land.".into());
    }
    if input.has("lead") && items.iter().any(|item| !item.is_word()) {
        return refuse("roll: lead goes with words only.".into());
    }
    Ok(items)
}

/// When each item shows.
struct Plan {
    /// Seconds each item before the land shows.
    runs: Vec<f64>,
    /// When each item starts, the land's last.
    starts: Vec<f64>,
    land_at: f64,
    hold: f64,
}

impl Plan {
    fn last_run(&self) -> f64 {
        self.runs.last().copied().unwrap_or(0.0)
    }
}

/// The ramp for every item before the land, then the land holds. With dur, the roll lands at dur
/// minus hold: the ramp keeps its shape, scaled to fit.
fn plan_of(ctx: &Ctx, input: &Object, count: usize) -> Result<Plan, BlocksError> {
    let hold = input.amount("hold").unwrap_or(LAND_HOLD);
    let first = input.amount("first").unwrap_or(1.4);
    let last = input.amount("last").unwrap_or(0.1);
    let mut runs = ramp_times(count - 1, first, last, input.text("ramp").unwrap_or("expo"));
    if let Some(dur) = ctx.dur {
        let room = dur - hold;
        if room < 0.05 * runs.len() as f64 {
            return refuse(format!(
                "roll: dur {dur} s leaves {} s before the {hold} s hold for {} items; give a longer dur or a shorter hold.",
                round(room),
                runs.len()
            ));
        }
        let total: f64 = runs.iter().sum();
        runs = runs.iter().map(|seconds| seconds * room / total).collect();
    }
    let mut time = ctx.start;
    let mut starts = Vec::new();
    for seconds in &runs {
        starts.push(round(time));
        time += seconds;
    }
    let land_at = round(time);
    starts.push(land_at);
    Ok(Plan {
        runs,
        starts,
        land_at,
        hold,
    })
}

/// The cue of each item, so a tick or a hit can sit on it.
fn cues_of(ctx: &Ctx, plan: &Plan) -> Vec<Value> {
    let last = plan.starts.len() - 1;
    (0..=last)
        .map(|index| {
            let name = if index == last {
                "land".to_string()
            } else {
                (index + 1).to_string()
            };
            json!({ "name": format!("{}.{name}", ctx.id), "time": plan.starts[index] })
        })
        .collect()
}

/// The widest line of a text layer, in pixels.
fn widest_line(layer: &Object, fonts: &FontRegistry) -> Result<f64, BlocksError> {
    let layout = lay_out_made(layer, fonts)?;
    Ok(layout
        .lines
        .iter()
        .fold(0.0, |most, line| line.width.max(most)))
}

/// What the words and pictures of a roll are drawn with.
struct Look {
    /// The one size every word shares: the look's second heading, small and quiet.
    size: f64,
    /// The platform's safe zone across the frame, so a phone app's buttons never cover a word.
    wide: RectBox,
    frame: Frame,
    /// The index of the land.
    last: usize,
}

impl Look {
    fn word(
        &self,
        ctx: &Ctx,
        text: &str,
        index: usize,
        area: RectBox,
        align: &str,
    ) -> Result<Object, BlocksError> {
        let role = if index == self.last { "label" } else { "ui" };
        let part = format!("item{}", index + 1);
        let mut spec = TextSpec::new(&part, text, role, "h2", area);
        spec.size = Some(self.size);
        spec.align = align;
        spec.valign = "middle";
        spec.max_lines = 1;
        spec.name = Some(text);
        text_layer(ctx, spec)
    }

    fn picture(&self, name: &str, media: &Media, index: usize, center_y: f64) -> Object {
        let frame = self.frame;
        let tall = whole(frame.height * if frame.portrait() { 0.24 } else { 0.36 });
        let height = tall.min(whole((frame.width * 0.7 * media.height) / media.width));
        let width = whole((height * media.width) / media.height);
        create_layer(
            LayerType::Image,
            json!({
                "name": name, "src": media.src,
                "x": whole((frame.width - width) / 2.0), "y": whole(center_y - height / 2.0),
                "width": width, "height": height,
                "role": if index == self.last { "logo" } else { "decor" },
            }),
        )
    }

    /// An item of the wheel, drawn in the middle of the frame.
    fn made(&self, ctx: &Ctx, item: &Item, index: usize) -> Result<Object, BlocksError> {
        match item {
            Item::Picture(text, media) => {
                Ok(self.picture(text, media, index, self.frame.height / 2.0))
            }
            Item::Word(text) => self.word(ctx, text, index, self.wide, "center"),
            Item::Layer(layer) => Ok((*layer).clone()),
        }
    }
}

/// Where an item's show and hide go: on a layer the move made, or on one of the scene's.
enum Target<'a> {
    Added(Part),
    Own(&'a Object, String),
}

fn put(ctx: &mut Ctx, target: &Target, name: &str, animation: Object) {
    match target {
        Target::Added(part) => ctx.animate(*part, name, animation),
        Target::Own(layer, role) => ctx.animate_layer(layer, role, name, animation),
    }
}

fn roll(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let asked = input.text("layout");
    if input.has("layers") && asked == Some("wheel") {
        return refuse(
            "roll: wheel takes items (words or pictures); give layers with layout swap.".into(),
        );
    }
    let wheel = !ctx.reduced && asked == Some("wheel");
    let items = items_of(ctx, input)?;
    let plan = plan_of(ctx, input, items.len())?;
    let cues = cues_of(ctx, &plan);

    let frame = ctx.frame;
    let safe = safe_area(frame.width, frame.height);
    let wide = RectBox::new(safe.x, 0.0, safe.width, frame.height);
    let start = ctx.style.size(if wheel { "h1" } else { "h2" });
    let mut look = Look {
        size: start,
        wide,
        frame,
        last: items.len() - 1,
    };
    for (index, item) in items.iter().enumerate() {
        if let Item::Word(text) = item {
            let probe = look.word(ctx, text, index, wide, "center")?;
            look.size = look.size.min(probe.number("fontSize"));
        }
    }
    let after = if wheel {
        spin(ctx, &items, &plan, &look)?
    } else {
        swap(ctx, input, &items, &plan, &mut look)?
    };
    Ok(Finish {
        end: Some(round(ctx.end.max(after))),
        cues,
        ..Finish::default()
    })
}

// ---- swap ----------------------------------------------------------------------------------

/// Each item cuts to the next in one place. With a lead word, the rolling words sit right-aligned
/// in a column right of it. Returns when it is over.
fn swap(
    ctx: &mut Ctx,
    input: &Object,
    items: &[Item],
    plan: &Plan,
    look: &mut Look,
) -> Result<f64, BlocksError> {
    let words: Vec<&str> = items
        .iter()
        .filter_map(|item| match item {
            Item::Word(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let mut lead = None;
    let mut column = look.wide;
    if let Some(text) = input.text("lead").filter(|_| !words.is_empty()) {
        let (part, area) = add_lead(ctx, text, &words, look)?;
        lead = Some(part);
        column = area;
    }
    let mut end = plan.land_at + plan.hold;
    let last = items.len() - 1;
    for (index, item) in items.iter().enumerate() {
        let number = index + 1;
        let target = match item {
            Item::Layer(layer) => {
                retime_clips(ctx, layer.string("id"), plan.starts[index]);
                Target::Own(layer, format!("item{number}"))
            }
            Item::Word(text) => {
                let (area, align) = match lead {
                    Some(_) => (column, "right"),
                    None => (look.wide, "center"),
                };
                let layer = look.word(ctx, text, index, area, align)?;
                Target::Added(ctx.add(&format!("item{number}"), layer))
            }
            Item::Picture(text, media) => {
                let layer = look.picture(text, media, index, look.frame.height / 2.0);
                Target::Added(ctx.add(&format!("item{number}"), layer))
            }
        };
        // A hard cut on: the first item since the move's start, the rest each on its own time.
        put(ctx, &target, "show", show(plan.starts[index]));
        if index != last {
            put(ctx, &target, "hide", hide(plan.starts[index + 1]));
        }
        if let (Some(lead), Target::Added(land), true) = (lead, &target, index == last)
            && item.is_word()
            && !ctx.reduced
        {
            end = end.max(slide_together(ctx, lead, *land, look, plan)?);
        }
    }
    Ok(end)
}

/// A clip plays from its own show time, so it shows the part of the file it was given, not a part
/// that ran while it was hidden. Clips in a group too.
fn retime_clips(ctx: &mut Ctx, layer: &str, time: f64) {
    for clip in ctx.clips_of(layer) {
        if (clip.number("mediaStart") - time).abs() > 1e-6 {
            ctx.set(clip.string("id"), json!({ "mediaStart": time }));
        }
    }
}

/// The lead word, and the column right of it where the rolling words go. The lead, a gap and the
/// widest word fit across the safe zone (a tall frame steps the size down).
fn add_lead(
    ctx: &mut Ctx,
    text: &str,
    words: &[&str],
    look: &mut Look,
) -> Result<(Part, RectBox), BlocksError> {
    let fonts = ctx.fonts;
    let frame = look.frame;
    let wide = look.wide;
    let lead_at = |ctx: &Ctx, size: f64| -> Result<Object, BlocksError> {
        let mut spec = TextSpec::new("lead", text, "label", "h2", wide);
        spec.size = Some(size);
        spec.valign = "middle";
        spec.max_lines = 1;
        text_layer(ctx, spec)
    };
    let widest_at = |ctx: &Ctx, look: &Look| -> Result<f64, BlocksError> {
        let mut widest = f64::NEG_INFINITY;
        for (index, word) in words.iter().enumerate() {
            let layer = look.word(ctx, word, index, wide, "right")?;
            widest = widest.max(widest_line(&layer, fonts)?);
        }
        Ok(widest)
    };
    let room =
        (widest_line(&lead_at(ctx, look.size)?, fonts)? + widest_at(ctx, look)?) / look.size + 3.0;
    if room * look.size > wide.width {
        look.size = (wide.width / room).floor();
    }
    let mut probe = lead_at(ctx, look.size)?;
    let widest = widest_at(ctx, look)?;
    let block = wide
        .width
        .min((frame.width * 0.36).max(widest_line(&probe, fonts)? + widest + look.size * 3.0));
    let left = whole((frame.width - block) / 2.0);
    probe.put("x", left - (look.size * 0.04).ceil());
    let lead = ctx.add("lead", probe);
    let fade = entering(
        "Fade in",
        span(ctx.start, 0.2),
        FADE,
        json!({ "opacity": 0.0 }),
        json!({ "opacity": 1.0 }),
    );
    ctx.animate(lead, "in", fade);
    Ok((lead, RectBox::new(left, 0.0, whole(block), frame.height)))
}

/// The land and the lead slide together into one centered line. Returns when they have settled.
fn slide_together(
    ctx: &mut Ctx,
    lead: Part,
    land: Part,
    look: &Look,
    plan: &Plan,
) -> Result<f64, BlocksError> {
    let fonts = ctx.fonts;
    let gap = whole(look.size * 0.3);
    let land_width = widest_line(ctx.made(land), fonts)?;
    let lead_width = widest_line(ctx.made(lead), fonts)?;
    let total = lead_width + gap + land_width;
    let lead_x = whole((look.frame.width - total) / 2.0);
    let land_text_x = lead_x + lead_width + gap;
    // A right-aligned layer draws its words at its right edge: move the layer by the difference.
    let land_x = whole(land_text_x - (ctx.made(land).number("width") - land_width));
    let slide_at = plan.land_at + 0.6_f64.min(plan.hold * 0.35);
    let slide = 0.9_f64.min(0.4_f64.max(plan.hold * 0.45));
    for (part, to) in [(lead, lead_x), (land, land_x)] {
        let from = ctx.made(part).number("x");
        let together = motion(
            "Slide together",
            span(slide_at, slide),
            FLY,
            json!({ "x": from }),
            json!({ "x": to }),
        );
        ctx.animate(part, "together", together);
    }
    Ok(slide_at + slide + 0.4)
}

// ---- wheel ---------------------------------------------------------------------------------

/// Where item `offset` slots from the middle sits, how big and how bright.
fn wheel_pose(layer: &Object, offset: i64, step: f64, middle: f64) -> Object {
    let far = offset.abs();
    let scale = if far == 0 { 1.0 } else { NEIGHBOR_SCALE };
    // Neighbors sit closer than a full slot, as their smaller size leaves room.
    let reach = if far == 0 {
        0.0
    } else {
        step * (0.5 + 0.5 * NEIGHBOR_SCALE) + (far - 1) as f64 * step * NEIGHBOR_SCALE
    };
    let y = middle + offset.signum() as f64 * reach - layer.number("height") / 2.0;
    let opacity = match far {
        0 => 1.0,
        1 => NEIGHBOR_OPACITY,
        _ => 0.0,
    };
    object(json!({ "y": round_to(y, 1), "scaleX": scale, "scaleY": scale, "opacity": opacity }))
}

/// A vertical list that turns one item a step, its neighbors small and dim. Returns when it is
/// over.
fn spin(ctx: &mut Ctx, items: &[Item], plan: &Plan, look: &Look) -> Result<f64, BlocksError> {
    let mut made = Vec::new();
    for (index, item) in items.iter().enumerate() {
        made.push(look.made(ctx, item, index)?);
    }
    let tallest = made.iter().fold(f64::NEG_INFINITY, |most, layer| {
        most.max(layer.number("height"))
    });
    let step = whole(tallest * 1.1);
    let middle = look.frame.height / 2.0;
    let last = items.len() - 1;
    let landing_turn = WHEEL_LAND.max(plan.last_run() * 2.0);
    for (index, base) in made.iter().enumerate() {
        let mut layer = base.clone();
        layer.extend(wheel_pose(base, index as i64, step, middle));
        let part = ctx.add(&format!("item{}", index + 1), layer);
        for turn in 1..=last {
            let before = index as i64 - (turn as i64 - 1);
            let after = index as i64 - turn as i64;
            if before.abs().min(after.abs()) > 1 {
                continue;
            }
            let landing = turn == last;
            let seconds = if landing {
                landing_turn
            } else {
                plan.runs[turn]
            };
            let turned = motion(
                if landing { "Land" } else { "Turn" },
                span(plan.starts[turn], seconds),
                SETTLE,
                Value::Object(wheel_pose(base, before, step, middle)),
                Value::Object(wheel_pose(base, after, step, middle)),
            );
            ctx.animate(part, &format!("turn{turn}"), turned);
        }
        // The item above the land fades away, so the land holds alone.
        if index + 1 == last {
            let clear = leaving(
                "Fade out",
                span(plan.land_at + WHEEL_LAND, 0.4),
                FADE,
                json!({ "opacity": NEIGHBOR_OPACITY }),
                json!({ "opacity": 0.0 }),
            );
            ctx.animate(part, "clear", clear);
        }
    }
    // A short hold still ends after the landing turn and the fade that clears the item above.
    let held = plan.land_at + plan.hold;
    Ok(held
        .max(plan.land_at + landing_turn)
        .max(plan.land_at + WHEEL_LAND + 0.4))
}
