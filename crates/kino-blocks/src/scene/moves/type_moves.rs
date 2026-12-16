//! Moves made of type: caption-words, push-through-type (an app trailer's opening) and
//! status-line (an app icon with a line that changes its words).
use super::fields::Input;
use super::kit::{
    ARRIVE, Curve, FADE, LEAVE, Point, SETTLE, TextChange, box_of, change_text, entering,
    frame_share, hide, leaving, luminance, motion, scaled_about, span,
};
use super::runner::{Behavior, Ctx, Finish, Place, refuse};
use super::text::lay_out_made;
use crate::BlocksError;
use crate::formats::{RectBox, safe_area};
use crate::scene::build::{TextSpec, read_seconds, text_layer};
use crate::scene::style::{Face, Frame};
use crate::scene::values::{Fields, Object, create_layer, object, round, round_to, whole};
use kino_schema::LayerType;
use kino_text::{FontRegistry, TextUnitMode, text_units};
use serde_json::{Value, json};

// The checker's shortest reading time: 20 frames at 30 fps.
const SHORTEST_READ: f64 = 20.0 / 30.0;
// A soft dark drop shadow under light text over footage (offset, so it reads as shade, not
// glow), 80% black: with no box behind them, white words keep about 5.7:1 even over white sky.
const SHADE: &str = "#000000CC";

fn shadow_for(frame: Frame) -> Value {
    let scale = frame.scale();
    json!({ "color": SHADE, "x": 0, "y": whole(4.0 * scale), "blur": whole(10.0 * scale) })
}

fn read_time(text: &str) -> f64 {
    read_seconds(text).max(SHORTEST_READ)
}

fn word_count(text: &str) -> usize {
    text.split_whitespace().count()
}

/// [r, g, b, a] (0 to 255) of a hex color, or None.
fn hex_rgba(color: &str) -> Option<[f64; 4]> {
    let digits = color.trim().strip_prefix('#')?;
    if !(3..=8).contains(&digits.len()) || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let digits: String = match digits.len() {
        3 | 4 => digits.chars().flat_map(|c| [c, c]).collect(),
        6 | 8 => digits.to_string(),
        _ => return None,
    };
    let channel =
        |index: usize| f64::from(u8::from_str_radix(&digits[index..index + 2], 16).unwrap_or(0));
    let alpha = if digits.len() == 8 { channel(6) } else { 255.0 };
    Some([channel(0), channel(2), channel(4), alpha])
}

/// WCAG relative luminance of [r, g, b] from 0 to 255.
fn luminance_of(rgb: [f64; 3]) -> f64 {
    let [r, g, b] = rgb.map(|value| {
        let c = value / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// True when a text's halo shadow alone keeps it readable over any picture: it passes the
/// contrast gate with room to spare even over pure white and pure black.
fn halo_always_passes(
    fill: &str,
    shadow: Option<&Value>,
    size: f64,
    weight: f64,
    frame: Frame,
) -> bool {
    let Some(ink) = hex_rgba(fill) else {
        return false;
    };
    // A dark shadow of 60% or more, offset at most 8% of the size and blurred at least 10% of
    // it, covers about 75% of the pixels around the strokes.
    let halo = shadow.and_then(|shadow| {
        let rgba = hex_rgba(shadow["color"].as_str()?)?;
        let alpha = rgba[3] / 255.0;
        let (x, y) = (
            shadow["x"].as_f64().unwrap_or(0.0),
            shadow["y"].as_f64().unwrap_or(0.0),
        );
        let blur = shadow["blur"].as_f64().unwrap_or(0.0);
        let halo = size > 0.0 && alpha >= 0.6 && x.hypot(y) <= 0.08 * size && blur >= 0.1 * size;
        halo.then_some(([rgba[0], rgba[1], rgba[2]], alpha * 0.75))
    });
    let Some((rgb, cover)) = halo else {
        return false;
    };
    let scale = frame.width.min(frame.height) / 1080.0;
    let large = size >= 48.0 * scale || (size >= 36.0 * scale && weight >= 700.0);
    let required = (if large { 3.0 } else { 4.5 } + 1.0_f64).max(4.5);
    let alpha = ink[3] / 255.0;
    [255.0, 0.0].iter().all(|backdrop| {
        let behind = [0, 1, 2].map(|i| rgb[i] * cover + backdrop * (1.0 - cover));
        let seen = [0, 1, 2].map(|i| ink[i] * alpha + behind[i] * (1.0 - alpha));
        let (a, b) = (luminance_of(seen), luminance_of(behind));
        (a.max(b) + 0.05) / (a.min(b) + 0.05) >= required
    })
}

/// Whether a move puts a dark box behind its words: when asked, else only when the words with
/// their shadow could fail the contrast gate over some picture.
fn needs_scrim(
    frame: Frame,
    asked: Option<bool>,
    fills: &[String],
    shadow: Option<&Value>,
    size: f64,
    weight: f64,
) -> bool {
    asked.unwrap_or_else(|| {
        !fills
            .iter()
            .all(|fill| halo_always_passes(fill, shadow, size, weight, frame))
    })
}

fn weight_of(layer: &Object) -> f64 {
    layer
        .get("fontWeight")
        .and_then(Value::as_f64)
        .unwrap_or(400.0)
}

// ---- caption-words ----------------------------------------------------------------------
const CAPTION_IN: f64 = 0.28;
// The first part of the entrance, before the words are sharp and opaque enough to read.
const CAPTION_READY: f64 = 0.1;
const CAPTION_LAST_OUT: f64 = 0.24;
// The plain entrance: each caption fades on and off this fast (a soft cut).
const CAPTION_CUT: f64 = 0.08;
const SPEAKING_PACE: f64 = 2.6;
// entrance "pop": each word scales up from 92% over 0.12 s as it is said.
const WORD_POP: f64 = 0.12;
const POP_FROM: f64 = 0.92;
// highlight "active": the color switches this fast at each word's time.
const WORD_SWITCH: f64 = 0.05;
// Words not said yet (karaoke, pop) and said (karaoke) sit at this opacity by default.
const DIM: f64 = 0.7;
// The next word said this soon after the last one ends belongs to the same breath.
const BREATH: f64 = 0.15;
// A word said this long after the one before it starts a new caption.
const SLOW_WORD: f64 = 0.8;
// No caption flashes by quicker than this; a shorter one takes the next words.
const SHORTEST_SHOW: f64 = 0.35;
// The last caption stays this long when the scene allows.
const LAST_HOLD: f64 = 2.0;
const CAPTION_CHARACTERS: usize = 28;
// A sentence's end is held up to this much longer to be read.
const SAME_PHRASE: f64 = 0.3;
// Where captions sit when no layer is in the way: a centered box 70% of the safe width.
const CAPTION_SHARE: f64 = 0.7;
// Small words a caption never ends on: they move to the next caption.
const LEADING_WORDS: [&str; 22] = [
    "a", "an", "the", "in", "on", "of", "to", "at", "for", "with", "by", "from", "and", "or",
    "but", "my", "your", "our", "their", "his", "her", "its",
];

/// A color at an opacity, as fill alpha (#RRGGBBAA); full opacity keeps the color as given.
fn faded(color: &str, opacity: f64) -> String {
    if opacity >= 1.0 {
        return color.to_string();
    }
    let base: String = color.chars().take(7).collect();
    format!("{base}{:02X}", whole(opacity * 255.0) as i64)
}

#[derive(Debug, Clone)]
struct Word {
    text: String,
    at: f64,
    end: Option<f64>,
}

#[derive(Debug, Clone)]
struct Group {
    words: Vec<Word>,
    at: f64,
    end: f64,
    text: String,
}

/// Words per group by energy: [fewest, most].
fn energy_range(energy: &str) -> [usize; 2] {
    match energy {
        "high" => [2, 3],
        "calm" => [4, 6],
        _ => [3, 5],
    }
}

// A word that ends a sentence ("sure.", "to go?").
fn ends_sentence(text: &str) -> bool {
    let bare = text.trim_end_matches(['"', '\'', ')', ']']);
    bare.ends_with(['.', '!', '?', '…'])
}

fn leads(word: &Word) -> bool {
    let bare: String = word
        .text
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || *c == '\'')
        .collect();
    LEADING_WORDS.contains(&bare.as_str())
}

fn text_of(words: &[Word]) -> String {
    words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn count_of(words: &[Word]) -> usize {
    words.iter().map(|word| word_count(&word.text)).sum()
}

/// True when there is a breath between `word` and `next`.
fn breath_between(word: &Word, next: &Word, usual: f64) -> bool {
    let gap = next.at - word.at;
    if gap > SLOW_WORD {
        return true;
    }
    if let Some(end) = word.end {
        return next.at - end >= BREATH;
    }
    gap >= usual * 1.5 && gap - usual >= BREATH
}

/// The energy of timed words: "high" over 3.2 words a second, "calm" under 2, else "talk".
fn caption_energy(words: &[Word], last_end: f64, bpm: Option<f64>) -> &'static str {
    let pace = count_of(words) as f64 / (last_end - words[0].at).max(0.5);
    let energy = if pace > 3.2 {
        "high"
    } else if pace < 2.0 {
        "calm"
    } else {
        "talk"
    };
    match bpm.filter(|bpm| *bpm != 0.0) {
        Some(bpm) if energy == "talk" => {
            if bpm >= 128.0 {
                "high"
            } else if bpm < 90.0 {
                "calm"
            } else {
                "talk"
            }
        }
        _ => energy,
    }
}

fn needs(text: &str, last: bool) -> f64 {
    let out = if last { CAPTION_LAST_OUT } else { 0.0 };
    SHORTEST_SHOW.max(read_time(text) + CAPTION_READY + 0.03 + out)
}

/// Groups timed words into captions.
fn caption_groups(
    words: &[Word],
    last_end: f64,
    energy: &str,
    until: f64,
    cap: Option<usize>,
) -> Vec<Group> {
    let most = cap.unwrap_or(energy_range(energy)[1]);
    let ends = |words: &[Word]| ends_sentence(&words[words.len() - 1].text);
    // 1. Phrases: break at a sentence's end, a breath, or the word (and length) limit.
    let mut gaps: Vec<f64> = words
        .windows(2)
        .map(|pair| pair[1].at - pair[0].at)
        .collect();
    gaps.sort_by(f64::total_cmp);
    let usual = gaps.get(gaps.len() / 2).copied().unwrap_or(0.0);
    let mut phrases: Vec<Vec<Word>> = Vec::new();
    for word in words {
        let fits = phrases.last().is_some_and(|current| {
            let joined = format!("{} {}", text_of(current), word.text);
            !ends(current)
                && !breath_between(&current[current.len() - 1], word, usual)
                && count_of(current) + word_count(&word.text) <= most
                && joined.encode_utf16().count() <= CAPTION_CHARACTERS + 8
        });
        if fits {
            phrases.last_mut().unwrap().push(word.clone());
            continue;
        }
        let mut carry = Vec::new();
        if let Some(current) = phrases.last_mut()
            && !ends(current)
            && current.len() > 1
            && leads(&current[current.len() - 1])
        {
            carry.push(current.pop().unwrap());
        }
        carry.push(word.clone());
        phrases.push(carry);
    }
    // 2. Timing: each shows when its first word is said and stays until the next one shows.
    let mut groups: Vec<Group> = Vec::new();
    let mut free = 0.0;
    let mut index = 0;
    while index < phrases.len() {
        let mut group = phrases[index].clone();
        let at = round(phrases[index][0].at.max(free));
        let mut next = index + 1;
        let mut hold = 0.0;
        while next < phrases.len() {
            let short = needs(&text_of(&group), false) - (phrases[next][0].at - at);
            if short <= 0.0 {
                break;
            }
            if (ends(&group) || cap.is_some()) && short <= SAME_PHRASE {
                hold = short;
                break;
            }
            if let Some(cap) = cap
                && phrases[next][0].at - at + SAME_PHRASE >= SHORTEST_SHOW
            {
                let mut joined = group.clone();
                joined.extend(phrases[next].iter().cloned());
                let after = phrases
                    .get(next + 1)
                    .map_or(last_end, |phrase| phrase[0].at);
                let gains = needs(&text_of(&joined), false) - (after - at) < short;
                if word_count(&text_of(&joined)) > 2 * cap || !gains {
                    hold = SAME_PHRASE;
                    break;
                }
            }
            group.extend(phrases[next].iter().cloned());
            next += 1;
        }
        let shown_until = phrases.get(next).map_or(last_end, |phrase| phrase[0].at);
        let end = round(last_end.min(shown_until + hold));
        free = end;
        groups.push(Group {
            text: text_of(&group),
            words: group,
            at,
            end,
        });
        index = next;
    }
    // 3. A last group too short to read shows a little early, or joins the one before it.
    let count = groups.len();
    if count > 1
        && groups[count - 1].end - groups[count - 1].at < needs(&groups[count - 1].text, true)
    {
        let (head, tail) = groups.split_at_mut(count - 1);
        let (before, last) = (&mut head[count - 2], &mut tail[0]);
        let early =
            round((last.end - needs(&last.text, true)).max(before.at + needs(&before.text, false)));
        if early >= last.at - 0.4 && early < last.at {
            last.at = early;
            before.end = early;
        } else if !ends(&before.words) || last.at - before.at < needs(&before.text, false) {
            let mut words = before.words.clone();
            words.extend(last.words.iter().cloned());
            let joined = Group {
                words,
                at: before.at,
                end: last.end,
                text: format!("{} {}", before.text, last.text),
            };
            groups.truncate(count - 2);
            groups.push(joined);
        } else {
            last.at = round((last.at - 0.4).max(before.at + needs(&before.text, false)));
            before.end = last.at;
        }
    }
    // 4. The last line ends a section: it stays at least 2 s when the scene has room.
    let last = groups.last_mut().unwrap();
    last.end = round(last.end.max(until.min(last.at + LAST_HOLD)));
    groups
}

/// One group's word timing as per-word animation keys: `say` delays each word to when it is
/// said, `said` to when the next word is.
fn word_keys(group: &Group) -> (Object, Object) {
    let after = |time: f64| round((time - group.at).clamp(0.0, 60.0));
    let (mut say, mut said) = (Vec::new(), Vec::new());
    for (index, word) in group.words.iter().enumerate() {
        let next = group.words.get(index + 1).map_or(group.end, |next| next.at);
        for _ in 0..word_count(&word.text) {
            say.push(after(word.at));
            said.push(after(next));
        }
    }
    let keys = |delays: Vec<f64>| {
        Object::from_iter([
            ("unit".to_string(), json!("words")),
            ("textAnchor".to_string(), json!("words")),
            ("delays".to_string(), json!(delays)),
        ])
    };
    (keys(say), keys(said))
}

fn joined(mut animation: Object, keys: &Object) -> Object {
    animation.extend(keys.clone());
    animation
}

/// How caption-words sets its type.
#[derive(Clone, Copy)]
struct CaptionType<'f> {
    size: f64,
    weight: Option<f64>,
    face: Option<&'f Face>,
}

impl<'f> CaptionType<'f> {
    fn spec<'s>(self, text: &'s str, part: &'s str, area: RectBox, max_lines: usize) -> TextSpec<'s>
    where
        'f: 's,
    {
        let mut spec = TextSpec::new(part, text, "caption", "body", area);
        spec.size = Some(self.size);
        spec.weight = self.weight;
        spec.align = "center";
        spec.face = Some("body");
        spec.font = self.face;
        spec.max_lines = max_lines;
        spec
    }
}

struct Spot {
    position: String,
    under: Option<String>,
    area: RectBox,
}

/// Picks where the captions go and the box they are laid out in, clear of the layers in `avoid`
/// (or of pictures, videos and groups that cover part of the frame) while they play.
fn caption_spot(
    ctx: &mut Ctx,
    input: &Object,
    groups: &[Group],
    safe: RectBox,
    size: f64,
    floor: f64,
    fits: &dyn Fn(f64) -> Result<bool, BlocksError>,
) -> Result<Spot, BlocksError> {
    let frame = ctx.frame;
    let preferred = input.text("position").unwrap_or("bottom").to_string();
    let portrait = frame.portrait();
    let full = whole(safe.width * if portrait { 1.0 } else { CAPTION_SHARE });
    let box_for = |position: &str, x: f64, width: f64| {
        let height = if position == "bottom" {
            floor - safe.y
        } else {
            safe.height
        };
        RectBox::new(whole(x), safe.y, whole(width), height)
    };
    let from = groups[0].at;
    let until = groups[groups.len() - 1].end;
    let mut times = Vec::new();
    let mut time = from;
    while time < until {
        times.push(time);
        time += 0.2;
    }
    times.push(until - 0.01);
    let given: Option<Vec<String>> = input.entries("avoid").map(|list| {
        list.iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    });
    if let Some(given) = &given {
        for id in given {
            ctx.layer(id, "avoid")?;
        }
    }
    let shown_some = |ctx: &Ctx, id: &str| times.iter().any(|time| ctx.shown_at(id, *time));
    let mut ids: Vec<String> = match &given {
        Some(given) => given.clone(),
        None => {
            let mut found = Vec::new();
            for layer in ctx.top_layers() {
                let id = layer.string("id");
                let kind = layer.string("type");
                if !matches!(kind, "image" | "video" | "group")
                    || layer.get("move").is_some_and(|value| !value.is_null())
                {
                    continue;
                }
                let mut covering = false;
                for time in &times {
                    if !ctx.shown_at(id, *time) {
                        continue;
                    }
                    let share = frame_share(ctx.box_at(id, *time)?, frame);
                    if share > 0.03 && share < 0.75 {
                        covering = true;
                        break;
                    }
                }
                if covering {
                    found.push(id.to_string());
                }
            }
            found
        }
    };
    // A status line on screen is always kept clear of.
    for layer in ctx.top_layers() {
        let id = layer.string("id");
        if layer
            .get("move")
            .is_some_and(|made| made["name"] == "status-line")
            && shown_some(ctx, id)
        {
            ids.push(id.to_string());
        }
    }
    let mut boxes = Vec::new();
    for id in &ids {
        for time in &times {
            if ctx.shown_at(id, *time) {
                boxes.push(ctx.box_at(id, *time)?);
            }
        }
    }
    // The shade goes under the lowest layer kept clear of.
    let shown: Vec<&String> = ids.iter().filter(|id| shown_some(ctx, id)).collect();
    let under = shown
        .iter()
        .copied()
        .reduce(|low, id| {
            if ctx.order(id) < ctx.order(low) {
                id
            } else {
                low
            }
        })
        .cloned();
    let middle = safe.x + (safe.width - full) / 2.0;
    if boxes.is_empty() {
        return Ok(Spot {
            area: box_for(&preferred, middle, full),
            position: preferred,
            under,
        });
    }
    let margin = whole(size * 0.4);
    let band_of = |position: &str| {
        let tall = whole(size * 2.7);
        let y = match position {
            "top" => safe.y,
            "middle" => safe.y + (safe.height - tall) / 2.0,
            _ => floor - tall,
        };
        (y, tall)
    };
    let mut order = vec![preferred.clone()];
    order.extend(
        ["bottom", "top"]
            .iter()
            .filter(|p| **p != preferred)
            .map(|p| p.to_string()),
    );
    let least = whole(frame.width * if portrait { 0.6 } else { 0.28 });
    for position in &order {
        let (band_y, band_height) = band_of(position);
        let blocked: Vec<[f64; 2]> = boxes
            .iter()
            .filter(|area| {
                area.y < band_y + band_height + margin && area.y + area.height > band_y - margin
            })
            .map(|area| [area.x - margin, area.x + area.width + margin])
            .collect();
        let clear = |a: f64, b: f64| {
            blocked
                .iter()
                .all(|[left, right]| *right <= a || *left >= b)
        };
        if clear(middle, middle + full) {
            return Ok(Spot {
                position: position.clone(),
                under,
                area: box_for(position, middle, full),
            });
        }
        let mut edges = vec![safe.x];
        edges.extend(
            blocked
                .iter()
                .flatten()
                .copied()
                .filter(|x| *x > safe.x && *x < safe.x + safe.width),
        );
        edges.push(safe.x + safe.width);
        edges.sort_by(f64::total_cmp);
        let mut best: Option<[f64; 2]> = None;
        for pair in edges.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if b - a > best.map_or(0.0, |best| best[1] - best[0]) && clear(a + 1.0, b - 1.0) {
                best = Some([a, b]);
            }
        }
        let Some(best) = best else { continue };
        let width = full.min(best[1] - best[0]);
        if width >= least && fits(width)? {
            let side = if best[0] + (best[1] - best[0]) / 2.0 < frame.width / 2.0 {
                "left"
            } else {
                "right"
            };
            let hint = if given.is_some() {
                ""
            } else {
                "; avoid:[...] names other layers"
            };
            ctx.note(format!(
                "captions {position}, {side} of {} (kept clear{hint})",
                ids.join(", ")
            ));
            return Ok(Spot {
                position: position.clone(),
                under,
                area: box_for(position, best[0] + (best[1] - best[0] - width) / 2.0, width),
            });
        }
    }
    ctx.note(format!(
        "captions could not keep clear of {}: no stretch at the top or bottom wide enough for the captions; they sit {preferred} (give position, or move those layers)",
        ids.join(", ")
    ));
    Ok(Spot {
        area: box_for(&preferred, middle, full),
        position: preferred,
        under: None,
    })
}

fn lines_at(
    layer: &Object,
    width: f64,
    fonts: &FontRegistry,
) -> Result<kino_text::ShapedText, BlocksError> {
    let mut sized = layer.clone();
    sized.put("width", width);
    lay_out_made(&sized, fonts)
}

/// A caption on one line when it fits the box's width at its size, else on two lines of about
/// the same length. Keeps the layer centered in the box.
fn balanced_lines(
    layer: Object,
    area: RectBox,
    fonts: &FontRegistry,
) -> Result<Object, BlocksError> {
    let lay = |width: f64| lines_at(&layer, width, fonts);
    let room = area.width;
    let pad = (layer.number("fontSize") * 0.2).ceil();
    let width = if lay(room)?.lines.len() == 2 {
        let mut low = (room / 2.0).ceil();
        let mut high = room;
        if lay(low)?.lines.len() > 2 {
            for _ in 0..14 {
                let middle = whole((low + high) / 2.0);
                if lay(middle)?.lines.len() > 2 {
                    low = middle;
                } else {
                    high = middle;
                }
            }
        } else {
            high = low;
        }
        room.min(high + pad)
    } else {
        let widest = lay(room)?
            .lines
            .iter()
            .map(|line| line.width)
            .fold(f64::NEG_INFINITY, f64::max);
        room.min((widest + pad).ceil())
    };
    let layout = lay(width)?;
    let mut made = layer;
    made.put("width", width);
    made.put("x", whole(area.x + (area.width - width) / 2.0));
    made.put("height", layout.height.ceil());
    made.put("lines", layout.lines.len());
    Ok(made)
}

struct Backing<'a> {
    layer: &'a Object,
    group: &'a Group,
    index: usize,
    color: &'a str,
    grow: f64,
    rise: bool,
    enter: f64,
    easing: Curve,
    lift: f64,
    last: bool,
}

/// activeBackground: a rounded box under one caption that sits behind each timed entry while it
/// is said, sliding to the next one.
fn word_backing(ctx: &mut Ctx, spec: Backing) -> Result<(), BlocksError> {
    let Backing { layer, group, .. } = spec;
    let layout = lay_out_made(layer, ctx.fonts)?;
    let units = text_units(&layout, TextUnitMode::Words);
    let size = layer.number("fontSize");
    let mut boxes: Vec<Option<Value>> = Vec::new();
    let mut next = 0;
    for word in &group.words {
        let count = word_count(&word.text);
        let own = &units[next.min(units.len())..(next + count).min(units.len())];
        next += own.len();
        let line = own.first().and_then(|unit| unit.line_index);
        let glyphs: Vec<_> = own
            .iter()
            .filter(|unit| unit.line_index == line)
            .flat_map(|unit| unit.glyphs.iter())
            .filter(|glyph| glyph.bounds.width > 0.0)
            .collect();
        if glyphs.is_empty() {
            boxes.push(boxes.last().cloned().flatten());
            continue;
        }
        let left = glyphs
            .iter()
            .map(|glyph| glyph.x)
            .fold(f64::INFINITY, f64::min);
        let right = glyphs
            .iter()
            .map(|glyph| glyph.x + glyph.advance)
            .fold(f64::NEG_INFINITY, f64::max);
        let width = (right - left + size * 0.32) * spec.grow;
        let height = size * 1.08 * spec.grow;
        let middle_x = layer.number("x") + (left + right) / 2.0;
        let middle_y = layer.number("y") + glyphs[0].y - size * 0.3;
        boxes.push(Some(json!({
            "x": round(middle_x - width / 2.0), "y": round(middle_y - height / 2.0),
            "width": round(width), "height": round(height),
        })));
    }
    let Some(first) = boxes.iter().flatten().next().cloned() else {
        return Ok(());
    };
    let mut shape = create_layer(
        LayerType::Rectangle,
        json!({ "name": "Word backing", "radius": whole(size * 0.2),
        "fill": spec.color, "role": "decor", "allowOverlap": true }),
    );
    for key in ["x", "y", "width", "height"] {
        shape.put(key, first[key].clone());
    }
    let made = ctx.add(&format!("hl{}", spec.index + 1), shape);
    // It shows when the first word is said (a caption shown early waits for it).
    let on = round(group.at.max(group.words[0].at));
    let first_y = first["y"].as_f64().unwrap_or(0.0);
    if spec.rise && on == group.at {
        ctx.animate(
            made,
            "in",
            entering(
                "Rise in",
                span(on, spec.enter),
                spec.easing,
                json!({ "opacity": 0, "y": first_y + spec.lift }),
                json!({ "opacity": 1, "y": first_y }),
            ),
        );
    } else {
        ctx.animate(
            made,
            "in",
            entering(
                "Fade in",
                span(on, CAPTION_CUT),
                FADE,
                json!({ "opacity": 0 }),
                json!({ "opacity": 1 }),
            ),
        );
    }
    let mut was = first;
    for (step, word) in group.words.iter().enumerate() {
        let Some(now) = &boxes[step] else { continue };
        if step == 0 || *now == was {
            continue;
        }
        let length = if ctx.reduced { WORD_SWITCH } else { 0.12 };
        ctx.animate(
            made,
            &format!("to{}", step + 1),
            motion(
                "Next word",
                span(round(group.at.max(word.at)), length),
                ARRIVE,
                was.clone(),
                now.clone(),
            ),
        );
        was = now.clone();
    }
    let out = if spec.rise {
        CAPTION_LAST_OUT
    } else {
        CAPTION_CUT
    };
    if spec.last {
        let curve = if spec.rise { LEAVE } else { FADE };
        ctx.animate(
            made,
            "out",
            leaving(
                "Fade out",
                span(group.end - out, out),
                curve,
                json!({ "opacity": 1 }),
                json!({ "opacity": 0 }),
            ),
        );
    }
    ctx.animate(made, "hide", hide(group.end));
    Ok(())
}

fn timed_words(ctx: &Ctx, input: &Object) -> Result<Vec<Word>, BlocksError> {
    if let Some(list) = input.entries("words") {
        return Ok(list
            .iter()
            .map(|entry| Word {
                text: entry["text"].as_str().unwrap_or_default().to_string(),
                at: entry["at"].as_f64().unwrap_or(0.0),
                end: entry["end"].as_f64(),
            })
            .collect());
    }
    let list: Vec<&str> = input.string("text").split_whitespace().collect();
    let times = input.amounts("times");
    if let Some(times) = &times
        && times.len() != list.len()
    {
        return refuse(format!(
            "caption-words: text has {} words but times has {}.",
            list.len(),
            times.len()
        ));
    }
    Ok(list
        .iter()
        .enumerate()
        .map(|(index, text)| Word {
            text: (*text).to_string(),
            at: round(match &times {
                Some(times) => times[index],
                None => ctx.start + index as f64 / SPEAKING_PACE,
            }),
            end: None,
        })
        .collect())
}

pub const CAPTION_WORDS: Behavior = Behavior::new(caption_words);

fn caption_words(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let words = timed_words(ctx, input)?;
    if words.windows(2).any(|pair| pair[1].at < pair[0].at) {
        return refuse("caption-words: words must be in time order.".to_string());
    }
    let last = &words[words.len() - 1];
    let last_end = round(last.end.unwrap_or(
        last.at + (read_time(&last.text) + CAPTION_READY + CAPTION_LAST_OUT + 0.3).max(1.0),
    ));
    if last_end > ctx.scene_duration + 1e-6 {
        return refuse(format!(
            "caption-words: the last word ends at {last_end} s, after the scene ends ({} s).",
            ctx.scene_duration
        ));
    }
    let energy = match input.text("energy") {
        Some(energy) => energy,
        None => caption_energy(&words, last_end, ctx.facts.bpm),
    };
    let cap = input
        .amount("group")
        .filter(|group| *group != 0.0)
        .map(|group| whole(group) as usize);
    let groups = caption_groups(&words, last_end, energy, ctx.scene_duration, cap);
    let shown_until = groups[groups.len() - 1].end;
    let frame = ctx.frame;
    let safe = safe_area(frame.width, frame.height);
    let share = match input.text("size") {
        Some("small") => 0.55,
        Some("medium") => 0.75,
        _ => 1.0,
    };
    let size = whole((frame.height * 0.085).min(frame.width * 0.075) * share);
    let lift = whole(size * 0.35);
    let blur = whole(size * 0.2);
    let floor = (safe.y + safe.height).min(whole(frame.height * 0.86));
    let (facts, style) = (ctx.facts, ctx.style);
    let body = &style.faces.body;
    let family = match input.text("fontFamily") {
        Some(family) => Some(family.to_string()),
        None if input.has("fontWeight") => Some(body.family.clone()),
        None => None,
    };
    let face = family.as_ref().and_then(|family| facts.faces.get(family));
    if let Some(asked) = input.text("fontFamily")
        && face.is_none()
    {
        return refuse(format!(
            "caption-words fontFamily: no font \"{asked}\"; give a family kino has (library {{topic:\"fonts\"}})."
        ));
    }
    let weight = input
        .amount("fontWeight")
        .or(face.map(|face| face.weight))
        .or((!ctx.brand_fonts).then_some(600.0));
    let keep_case = input.flag("keepCase") != Some(false);
    let texts: Vec<String> = groups
        .iter()
        .map(|group| {
            if keep_case {
                group.text.clone()
            } else {
                group.text.to_lowercase()
            }
        })
        .collect();
    let typing = CaptionType { size, weight, face };
    // A stretch fits when every caption takes at most two lines in it at 70% of the full size.
    let probe_area = RectBox::new(0.0, 0.0, frame.width * 4.0, frame.height);
    let probes: Vec<Result<Object, String>> = texts
        .iter()
        .map(|text| {
            text_layer(ctx, typing.spec(text, "probe", probe_area, 1))
                .map_err(|error| error.to_string())
        })
        .collect();
    let fonts = ctx.fonts;
    let fits = |width: f64| -> Result<bool, BlocksError> {
        for probe in &probes {
            let mut small = probe.clone().or_else(refuse)?;
            small.put("fontSize", whole(size * 0.7));
            if lines_at(&small, width, fonts)?.lines.len() > 2 {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let spot = caption_spot(ctx, input, &groups, safe, size, floor, &fits)?;
    let area = spot.area;
    let mut layers = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        let part = format!("w{}", index + 1);
        let name = format!("Caption: {text}");
        let mut spec = typing.spec(text, &part, area, 2);
        spec.name = Some(&name);
        let mut layer = balanced_lines(text_layer(ctx, spec)?, area, ctx.fonts)?;
        let height = layer.number("height");
        let y = match spot.position.as_str() {
            "top" => area.y,
            "middle" => whole(area.y + (area.height - height) / 2.0),
            _ => area.y + area.height - height,
        };
        layer.put("y", y);
        layers.push(layer);
    }
    let entrance = input.text("entrance");
    let rise = entrance == Some("rise") && !ctx.reduced;
    let pop = entrance == Some("pop") && !ctx.reduced;
    let active = input.text("highlight") == Some("active");
    let ink = input
        .text("fill")
        .unwrap_or(ctx.style.paint("text"))
        .to_string();
    let lit = if active {
        input
            .text("accent")
            .unwrap_or(ctx.style.paint("accent"))
            .to_string()
    } else {
        ink.clone()
    };
    let past = faded(
        &ink,
        input
            .amount("saidOpacity")
            .unwrap_or(if active { DIM } else { 1.0 }),
    );
    let future_for = |popping: bool| {
        let dim = if active || popping { DIM } else { 1.0 };
        faded(&ink, input.amount("unsaidOpacity").unwrap_or(dim))
    };
    let future = future_for(pop);
    let backing = input
        .text("activeBackground")
        .filter(|color| *color != "none")
        .map(str::to_uppercase);
    if let Some(color) = &backing {
        let digits = color.strip_prefix('#').unwrap_or("x");
        let hex = digits
            .chars()
            .all(|c| c.is_ascii_digit() || ('A'..='F').contains(&c));
        if !color.starts_with('#') || !matches!(digits.len(), 6 | 8) || !hex {
            return refuse(
                "caption-words activeBackground is \"none\" or a hex color such as #FF6B4A."
                    .to_string(),
            );
        }
    }
    let mut fills: Vec<String> = Vec::new();
    let mut every = vec![
        ink.clone(),
        future_for(entrance == Some("pop")),
        past.clone(),
    ];
    if backing.is_none() {
        every.push(lit.clone());
    }
    for fill in every {
        if !fills.contains(&fill) {
            fills.push(fill);
        }
    }
    let shadow = match &backing {
        Some(color) if luminance(&lit) < luminance(&color[..7]) => None,
        _ => Some(shadow_for(frame)),
    };
    let first_size = layers[0].number("fontSize");
    if needs_scrim(
        frame,
        input.flag("scrim"),
        &fills,
        shadow.as_ref(),
        first_size,
        weight_of(&layers[0]),
    ) {
        let pad_x = whole(size * 0.7);
        let pad_y = whole(size * 0.35);
        let fit = |layer: &Object| {
            [
                layer.number("x") - pad_x,
                layer.number("y") - pad_y,
                layer.number("width") + pad_x * 2.0,
                layer.number("height") + pad_y * 2.0,
            ]
        };
        let as_json = |area: [f64; 4]| json!({ "x": area[0], "y": area[1], "width": area[2], "height": area[3] });
        let first = fit(&layers[0]);
        let mut shade = create_layer(
            LayerType::Rectangle,
            json!({ "name": "Caption shade",
            "radius": whole(size * 0.5), "blur": whole(size * 0.26), "role": "decor", "allowOverlap": true, "fill": "#000000B8" }),
        );
        shade.extend(object(as_json(first)));
        let place = match &spot.under {
            Some(under) => Place::Below(under.clone()),
            None => Place::Top,
        };
        let scrim = ctx.add_at("scrim", shade, place, None);
        let shade_fade = if rise { 0.3 } else { CAPTION_CUT };
        ctx.animate(
            scrim,
            "in",
            entering(
                "Fade in",
                span(groups[0].at, shade_fade),
                FADE,
                json!({ "opacity": 0 }),
                json!({ "opacity": 1 }),
            ),
        );
        let mut was = first;
        for (index, layer) in layers.iter().enumerate() {
            let now = fit(layer);
            if index == 0 || (0..4).all(|key| (now[key] - was[key]).abs() < 1.0) {
                continue;
            }
            ctx.animate(
                scrim,
                &format!("fit{}", index + 1),
                motion(
                    "Fit caption",
                    span(groups[index].at, 0.22),
                    ARRIVE,
                    as_json(was),
                    as_json(now),
                ),
            );
            was = now;
        }
        let out = shade_fade.min(CAPTION_LAST_OUT);
        ctx.animate(
            scrim,
            "out",
            leaving(
                "Fade out",
                span(shown_until - out, out),
                FADE,
                json!({ "opacity": 1 }),
                json!({ "opacity": 0 }),
            ),
        );
        ctx.animate(scrim, "hide", hide(shown_until));
    }
    let grow = input.amount("activeScale").unwrap_or(1.0);
    let switch = if ctx.reduced { WORD_SWITCH } else { WORD_POP };
    for (index, group) in groups.iter().enumerate() {
        let last = index == groups.len() - 1;
        // Small, seeded differences so a run of captions never moves as one machine.
        let pick = ctx.rng.pick(&[0, 1, 2]);
        let enter = round(CAPTION_IN + [0.0, 0.04, -0.02, 0.02, 0.06][(index * 3 + pick) % 5]);
        let easing = if index % 2 == 1 {
            ARRIVE
        } else {
            Curve::Bezier([0.18, 0.95, 0.3, 1.0])
        };
        if let Some(color) = &backing {
            word_backing(
                ctx,
                Backing {
                    layer: &layers[index],
                    group,
                    index,
                    color,
                    grow,
                    rise,
                    enter,
                    easing,
                    lift,
                    last,
                },
            )?;
        }
        let mut layer = layers[index].clone();
        if let Some(shadow) = &shadow {
            layer.put("shadow", shadow.clone());
        }
        layer.put("fill", future.as_str());
        let y = layer.number("y");
        let made = ctx.add(&format!("w{}", index + 1), layer);
        let (say, said) = word_keys(group);
        let at = group.at;
        if future != lit {
            ctx.animate(
                made,
                "say",
                joined(
                    motion(
                        "Say word",
                        span(at, WORD_SWITCH),
                        FADE,
                        json!({ "fill": future }),
                        json!({ "fill": lit }),
                    ),
                    &say,
                ),
            );
        }
        if past != lit {
            ctx.animate(
                made,
                "said",
                joined(
                    motion(
                        "Word said",
                        span(at, WORD_SWITCH),
                        FADE,
                        json!({ "fill": lit }),
                        json!({ "fill": past }),
                    ),
                    &said,
                ),
            );
        }
        let scaled = |scale: f64| json!({ "scaleX": scale, "scaleY": scale });
        if pop {
            ctx.animate(
                made,
                "pop",
                joined(
                    entering(
                        "Pop words",
                        span(at, WORD_POP),
                        ARRIVE,
                        scaled(POP_FROM),
                        scaled(grow),
                    ),
                    &say,
                ),
            );
        } else if grow != 1.0 {
            ctx.animate(
                made,
                "grow",
                joined(
                    motion(
                        "Grow word",
                        span(at, switch),
                        ARRIVE,
                        scaled(1.0),
                        scaled(grow),
                    ),
                    &say,
                ),
            );
        }
        if grow != 1.0 {
            ctx.animate(
                made,
                "settle",
                joined(
                    motion(
                        "Word settles",
                        span(at, switch),
                        ARRIVE,
                        scaled(grow),
                        scaled(1.0),
                    ),
                    &said,
                ),
            );
        }
        if rise {
            ctx.animate(
                made,
                "in",
                entering(
                    "Blur up",
                    span(at, enter),
                    easing,
                    json!({ "opacity": 0, "y": y + lift, "blur": blur }),
                    json!({ "opacity": 1, "y": y, "blur": 0 }),
                ),
            );
        } else {
            ctx.animate(
                made,
                "in",
                entering(
                    "Fade in",
                    span(at, CAPTION_CUT),
                    FADE,
                    json!({ "opacity": 0 }),
                    json!({ "opacity": 1 }),
                ),
            );
        }
        let out = if rise { CAPTION_LAST_OUT } else { CAPTION_CUT };
        if last {
            let curve = if rise { LEAVE } else { FADE };
            ctx.animate(
                made,
                "out",
                leaving(
                    "Fade out",
                    span(group.end - out, out),
                    curve,
                    json!({ "opacity": 1 }),
                    json!({ "opacity": 0 }),
                ),
            );
        }
        ctx.animate(made, "hide", hide(group.end));
    }
    // With group, say which captions took more words, and why.
    let plural =
        |count: usize, word: &str| format!("{count} {word}{}", if count == 1 { "" } else { "s" });
    let rule = match cap {
        Some(cap) => format!("at most {cap}"),
        None => {
            let [few, most] = energy_range(energy);
            format!("{energy} energy: {few} to {most}")
        }
    };
    let mut note = format!(
        "{} from {} ({rule} words a caption)",
        plural(groups.len(), "caption group"),
        plural(words.len(), "word")
    );
    if let Some(cap) = cap {
        let joined: Vec<String> = groups
            .iter()
            .filter(|group| word_count(&group.text) > cap)
            .map(|group| format!("\"{}\"", group.text))
            .collect();
        if !joined.is_empty() {
            note.push_str(&format!(
                "; {} joined: each word was said under the 0.67 s a caption needs to be read",
                joined[..joined.len().min(4)].join(", ")
            ));
        }
    }
    ctx.note(note);
    Ok(Finish {
        start: Some(words[0].at),
        end: Some(shown_until),
        ..Finish::default()
    })
}

// ---- status-line --------------------------------------------------------------------------

fn curve_json(curve: Curve) -> Value {
    match curve {
        Curve::Bezier(numbers) => json!(numbers),
        Curve::Steps(count) => json!(count),
    }
}

/// A timed status line.
struct Line {
    text: String,
    at: f64,
}

/// Where status-line's block may go, and what it must stay clear of.
struct Block<'l> {
    lines: &'l [Line],
    end: f64,
    column: f64,
    width: f64,
    height: f64,
    tops: Vec<f64>,
}

/// The top of the status block (tile, then the line): centered top to bottom when no other text
/// is on screen there while it plays, else at the top, else at the bottom of the safe area.
/// Refuses when text covers all three (a caption and the status line would collide).
fn status_top(ctx: &mut Ctx, block: Block) -> Result<f64, BlocksError> {
    let margin = whole(12.0 * ctx.frame.scale());
    let texts: Vec<String> = ctx
        .top_layers()
        .iter()
        .filter(|layer| layer.string("type") == "text")
        .map(|layer| layer.string("id").to_string())
        .collect();
    let mut times = Vec::new();
    let mut time = block.lines[0].at;
    while time < block.end {
        times.push(time);
        time += 0.2;
    }
    let hits = |ctx: &Ctx, top: f64| -> Result<Vec<String>, BlocksError> {
        let area = RectBox::new(
            block.column - block.width / 2.0 - margin,
            top - margin,
            block.width + 2.0 * margin,
            block.height + 2.0 * margin,
        );
        let mut found = Vec::new();
        for id in &texts {
            for time in &times {
                if !ctx.shown_at(id, *time) {
                    continue;
                }
                let other = ctx.box_at(id, *time)?;
                if other.x < area.x + area.width
                    && other.x + other.width > area.x
                    && other.y < area.y + area.height
                    && other.y + other.height > area.y
                {
                    let label = format!("{id} ({} s)", round_to(*time, 1));
                    if !found.contains(&label) {
                        found.push(label);
                    }
                    break;
                }
            }
        }
        Ok(found)
    };
    let first = hits(ctx, block.tops[0])?;
    if first.is_empty() {
        return Ok(block.tops[0]);
    }
    for top in block.tops.iter().skip(1) {
        if hits(ctx, *top)?.is_empty() {
            let way = if *top == block.tops[1] { "up" } else { "down" };
            ctx.note(format!(
                "status line moved {way}, clear of {}",
                first.join(", ")
            ));
            return Ok(*top);
        }
    }
    refuse(format!(
        "status-line would cover text on screen at the same time: {}. Move or shorten that text, give the status line other times (at, dur, lines), or make the captions after it (caption-words keeps clear of a status line).",
        first.join(", ")
    ))
}

/// When the scene's quiet end starts, or None: a dark plain shape over the whole frame (a dip to
/// black) or a logo that stays to the end, coming on in the scene's last 30%. Only layers already
/// in the scene count, so the dip goes in before the status line (or give dur).
fn quiet_end_of(ctx: &Ctx) -> Result<Option<f64>, BlocksError> {
    let last = ctx.scene_duration - 0.01;
    let frame = ctx.frame;
    let dark = |layer: &Object| {
        let fill = layer.string("fill");
        matches!(layer.string("type"), "rectangle" | "ellipse")
            && layer.get("fillEnabled") != Some(&Value::Bool(false))
            && fill.len() >= 7
            && fill.starts_with('#')
            && fill[1..7].chars().all(|c| c.is_ascii_hexdigit())
            && luminance(&fill[..7]) < 0.02
    };
    let mut quiet: Option<f64> = None;
    for layer in ctx.top_layers() {
        let id = layer.string("id");
        let made_by_status = layer
            .get("move")
            .is_some_and(|made| made["name"] == "status-line");
        let covers = || -> Result<bool, BlocksError> {
            let area = ctx.box_at(id, last)?;
            Ok(area.x <= 1.0
                && area.y <= 1.0
                && area.x + area.width >= frame.width - 1.0
                && area.y + area.height >= frame.height - 1.0)
        };
        if made_by_status {
            continue;
        }
        if layer.string("role") != "logo" && !(dark(layer) && covers()?) {
            continue;
        }
        if !ctx.shown_at(id, last) {
            continue;
        }
        let mut from = last;
        while from - 0.05 > 0.0 && ctx.shown_at(id, from - 0.05) {
            from -= 0.05;
        }
        // To the hundredth: halve the step between hidden and shown.
        let (mut hidden, mut step) = (from - 0.05, 0.05);
        while step > 0.002 {
            let middle = hidden + step / 2.0;
            if ctx.shown_at(id, middle) {
                from = middle;
            } else {
                hidden = middle;
            }
            step /= 2.0;
        }
        if from >= ctx.scene_duration * 0.7 && quiet.is_none_or(|quiet| from < quiet) {
            quiet = Some(round_to(from, 2));
        }
    }
    Ok(quiet)
}

pub const STATUS_LINE: Behavior = Behavior::new(status_line);

fn status_line(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let picture = match input.text("icon") {
        Some(icon) => Some(ctx.picture(icon)?),
        None => ctx.logo.as_ref().and_then(|logo| logo.media.clone()),
    };
    let logo_text = ctx.logo.as_ref().and_then(|logo| logo.text.clone());
    if picture.is_none() && logo_text.is_none() && !input.has("label") {
        return refuse(
            "status-line needs icon (an uploaded picture), label, or a brand with a logo."
                .to_string(),
        );
    }
    let lines: Vec<Line> = input
        .entries("lines")
        .unwrap_or_default()
        .iter()
        .map(|line| Line {
            text: line["text"].as_str().unwrap_or_default().to_string(),
            at: line["at"].as_f64().unwrap_or(0.0),
        })
        .collect();
    for pair in lines.windows(2) {
        if pair[1].at <= pair[0].at {
            return refuse("status-line: lines must be in time order.".to_string());
        }
        let room = pair[1].at - pair[0].at;
        let needs = round(read_time(&pair[0].text) + 0.45);
        if room + 1e-6 < needs {
            return refuse(format!(
                "status-line: \"{}\" needs {needs} s before the next line, but has {} s.",
                pair[0].text,
                round(room)
            ));
        }
    }
    if lines[0].at < ctx.start {
        return refuse(format!(
            "status-line: the first line starts at {} s, before the move ({} s).",
            lines[0].at, ctx.start
        ));
    }
    let last = &lines[lines.len() - 1];
    let mut end = round(ctx.end.max(last.at + read_time(&last.text) + 0.6));
    // A quiet end (a dip to black, the logo alone): the badge goes as it starts, not over the black.
    if let Some(quiet) = quiet_end_of(ctx)?
        && quiet < end
        && quiet >= last.at + read_time(&last.text) + 0.3
    {
        end = quiet;
        ctx.note(format!(
            "status line leaves at {quiet} s, as the quiet end (a dip to black or the logo alone) starts"
        ));
    }
    let frame = ctx.frame;
    let scale = frame.scale();
    let safe = safe_area(frame.width, frame.height);
    // A picture icon usually carries the app's name already (a wordmark), so the brand's name is
    // written in the tile only when there is no picture or the agent asks for it with label.
    let label = match input.text("label") {
        Some(label) => Some(label.to_string()),
        None if picture.is_none() => logo_text,
        None => None,
    };
    // A squarish picture with no label is the tile itself (an app icon with its own background).
    let icon_is_tile = picture.as_ref().is_some_and(|picture| {
        label.is_none() && (picture.width / picture.height).ln().abs() < 0.25
    });
    let corner = input
        .text("place")
        .filter(|place| *place != "middle")
        .map(|place| place.get(7..).unwrap_or_default().to_string());
    let small = input
        .text("size")
        .unwrap_or(if corner.is_some() { "small" } else { "big" })
        == "small";
    let tile = whole((frame.height * 0.2).min(frame.width * 0.3) * if small { 0.55 } else { 1.0 });
    let left_column = (safe.x + safe.width * 0.2).max(frame.width * 0.26);
    let mut longest = "";
    for line in &lines {
        if line.text.encode_utf16().count() > longest.encode_utf16().count() {
            longest = &line.text;
        }
    }
    // In a corner the line may run 40% of the safe width from the tile's outer edge.
    let corner_width = whole(safe.width * 0.4);
    let right = corner.as_deref() == Some("right");
    let edge = if right { safe.x + safe.width } else { safe.x };
    let column = whole(match &corner {
        Some(_) if right => edge - corner_width / 2.0,
        Some(_) => edge + corner_width / 2.0,
        None if frame.portrait() => frame.width / 2.0,
        None if input.text("side") == Some("right") => frame.width - left_column,
        None => left_column,
    });
    let text_width = if corner.is_some() {
        corner_width
    } else if frame.portrait() {
        whole(safe.width)
    } else {
        whole((safe.width * 0.5).min(2.0 * (column - safe.x).min(safe.x + safe.width - column)))
    };
    let longest = longest.to_string();
    let area = RectBox::new(
        column - whole(text_width / 2.0),
        0.0,
        text_width,
        frame.height,
    );
    let mut spec = TextSpec::new("status", &longest, "caption", "body", area);
    spec.size = Some(whole(tile * if small { 0.36 } else { 0.42 }));
    spec.align = corner.as_deref().unwrap_or("center");
    spec.face = Some("body");
    spec.weight = (!ctx.brand_fonts).then_some(600.0);
    spec.max_lines = 1;
    let mut sizing = text_layer(ctx, spec)?;
    match corner.as_deref() {
        Some("left") => sizing.put("x", edge),
        Some("right") => sizing.put("x", edge - sizing.number("width")),
        _ => {}
    }
    let font_size = sizing.number("fontSize");
    let gap = whole(tile * 0.16);
    let block_height = tile + gap + sizing.number("height");
    let middle = if frame.portrait() {
        safe.y + safe.height * 0.55
    } else {
        frame.height / 2.0
    };
    let fit_top = |y: f64| whole((safe.y + safe.height - block_height).min(safe.y.max(y)));
    // A corner badge keeps clear by its own width (tile or line), so it sits beside a centered
    // caption in its corner.
    let block_width = if corner.is_some() {
        tile.max(sizing.number("width"))
    } else {
        tile.max(sizing.number("width") + whole(font_size * 0.7))
    };
    let tops = if corner.is_some() {
        vec![safe.y + safe.height - block_height, safe.y]
    } else {
        vec![
            middle - block_height / 2.0,
            safe.y,
            safe.y + safe.height - block_height,
        ]
    };
    let block_column = match corner.as_deref() {
        Some("left") => edge + block_width / 2.0,
        Some("right") => edge - block_width / 2.0,
        _ => column,
    };
    let top = status_top(
        ctx,
        Block {
            lines: &lines,
            end,
            column: block_column,
            width: block_width,
            height: block_height,
            tops: tops.into_iter().map(fit_top).collect(),
        },
    )?;
    // A tight soft shadow on the words: offset 2 px, blurred about 10 px, black at 80%.
    let shadow =
        json!({ "color": SHADE, "x": 0, "y": whole(2.0 * scale), "blur": whole(10.0 * scale) });
    let text_color = ctx.style.paint("text").to_string();
    let mut shade = None;
    let fills = [text_color.clone()];
    if needs_scrim(
        frame,
        input.flag("scrim"),
        &fills,
        Some(&shadow),
        font_size,
        weight_of(&sizing),
    ) {
        let pad_x = whole(font_size * 0.34);
        let pad_y = whole(font_size * 0.1);
        let pill_height = sizing.number("height") + 2.0 * pad_y;
        let pill = create_layer(
            LayerType::Rectangle,
            json!({
                "name": "Status pill", "x": sizing.number("x") - pad_x, "y": top + tile + gap - pad_y,
                "width": sizing.number("width") + 2.0 * pad_x, "height": pill_height,
                "radius": whole(pill_height / 2.0), "fill": "#000000BF", "role": "decor", "allowOverlap": true,
            }),
        );
        let made = ctx.add("pill", pill);
        ctx.animate(
            made,
            "in",
            entering(
                "Fade in",
                span(lines[0].at, 0.3),
                FADE,
                json!({ "opacity": 0 }),
                json!({ "opacity": 1 }),
            ),
        );
        shade = Some(made);
    }
    let mut line = sizing;
    line.put("y", top + tile + gap);
    line.put("text", lines[0].text.as_str());
    line.put("name", "Status line");
    line.put("fill", text_color.as_str());
    line.put("textResize", "height");
    line.put("shadow", shadow);
    let status_y = line.number("y");
    let status = ctx.add("status", line);
    let left = match corner.as_deref() {
        Some("left") => edge,
        Some("right") => edge - tile,
        _ => column - whole(tile / 2.0),
    };
    let tile_shadow = json!({ "color": "#00000059", "x": 0, "y": whole(4.0 * scale), "blur": whole(18.0 * scale) });
    let radius = whole(tile * 0.24);
    let plate = match &picture {
        Some(picture) if icon_is_tile => ctx.add("icon", create_layer(LayerType::Image, json!({
            "name": "Icon", "src": picture.src, "x": left, "y": top, "width": tile, "height": tile,
            "radius": radius, "role": "logo", "shadow": tile_shadow,
        }))),
        _ => ctx.add("tile", create_layer(LayerType::Rectangle, json!({
            "name": "Icon tile", "x": left, "y": top, "width": tile, "height": tile, "radius": radius,
            "fill": text_color, "role": "decor", "shadow": tile_shadow,
        }))),
    };
    let mut parts = vec![plate];
    let mut name_layer = None;
    if let Some(label) = &label {
        let area = RectBox::new(left + whole(tile * 0.06), top, whole(tile * 0.88), tile);
        let mut spec = TextSpec::new("name", label, "logo", "label", area);
        spec.size = Some(whole(tile * 0.2));
        spec.align = "center";
        spec.face = Some("body");
        spec.max_lines = 1;
        let mut made = text_layer(ctx, spec)?;
        let y = top + tile - made.number("height") - whole(tile * 0.08);
        made.put("y", y);
        name_layer = Some(made);
    }
    if let Some(picture) = picture.as_ref().filter(|_| !icon_is_tile) {
        let room = whole(tile * if label.is_some() { 0.5 } else { 0.64 });
        let fit = (room / picture.width).min(room / picture.height);
        let width = whole(picture.width * fit);
        let height = whole(picture.height * fit);
        let icon_top = match &name_layer {
            Some(name) => top + whole((name.number("y") - top - height) / 2.0) + whole(tile * 0.03),
            None => top + whole((tile - height) / 2.0),
        };
        parts.push(ctx.add("icon", create_layer(LayerType::Image, json!({
            "name": "Icon", "src": picture.src, "x": left + whole((tile - width) / 2.0), "y": icon_top,
            "width": width, "height": height, "role": "logo",
        }))));
    }
    if let Some(mut name) = name_layer {
        name.put("fill", ctx.style.paint("bg"));
        name.put("name", "App name");
        parts.push(ctx.add("name", name));
    }
    // The tile pops in from a little smaller; the parts inside arrive with it.
    let plate_box = box_of(ctx.made(plate));
    for (index, part) in parts.iter().enumerate() {
        let delay = if index > 0 { 0.06 } else { 0.0 };
        if ctx.reduced {
            ctx.animate(
                *part,
                "in",
                entering(
                    "Fade in",
                    span(ctx.start + delay, 0.4),
                    FADE,
                    json!({ "opacity": 0 }),
                    json!({ "opacity": 1 }),
                ),
            );
            continue;
        }
        let grow = 0.72;
        let pivot = Point {
            x: plate_box.x + tile / 2.0,
            y: plate_box.y + tile,
        };
        let own = box_of(ctx.made(*part));
        let shrunk = scaled_about(own, pivot, grow);
        ctx.animate(*part, "in", entering("Pop in", span(ctx.start + delay, 0.5 + delay), SETTLE,
            json!({ "opacity": 0, "x": shrunk.x, "y": shrunk.y, "scaleX": grow, "scaleY": grow }),
            json!({ "opacity": 1, "x": own.x, "y": own.y, "scaleX": 1, "scaleY": 1 })));
    }
    let first = lines[0].at;
    // The first line rises on with no blur; it comes out of a blur only with swap "blur".
    let blurs = input.text("swap") == Some("blur");
    if ctx.reduced {
        ctx.animate(
            status,
            "in",
            entering(
                "Fade in",
                span(first, 0.35),
                FADE,
                json!({ "opacity": 0 }),
                json!({ "opacity": 1 }),
            ),
        );
    } else {
        let mut from = json!({ "opacity": 0, "y": status_y + whole(12.0 * scale) });
        let mut to = json!({ "opacity": 1, "y": status_y });
        if blurs {
            from["blur"] = json!(whole(8.0 * scale));
            to["blur"] = json!(0);
        }
        let name = if blurs { "Blur up" } else { "Rise" };
        ctx.animate(
            status,
            "in",
            entering(name, span(first, 0.36), ARRIVE, from, to),
        );
    }
    for (index, line) in lines.iter().enumerate().skip(1) {
        let mut change = change_text(
            line.at,
            &line.text,
            TextChange {
                distance: whole(font_size * 0.4),
                ..TextChange::default()
            },
        );
        let fade_in = |duration: f64| {
            json!({ "preset": "fade-in", "duration": duration,
            "easing": curve_json(FADE), "unit": "layer", "stagger": 0, "order": "forward" })
        };
        if !blurs {
            // A plain switch: a frame of fade each way, no slide.
            change["out"]["preset"] = json!("fade-out");
            change["out"]["duration"] = json!(0.04);
            change["out"]["easing"] = curve_json(FADE);
            change.put("in", fade_in(0.04));
        } else if ctx.reduced {
            change["out"]["preset"] = json!("fade-out");
            let duration = change["in"]["duration"].clone();
            let mut fade = fade_in(0.0);
            fade["duration"] = duration;
            change.put("in", fade);
        }
        ctx.animate(status, &format!("swap{index}"), change);
    }
    // It leaves with the move's end unless that is the scene's end.
    if end < ctx.scene_duration - 0.05 {
        let leaving_parts: Vec<_> = shade.into_iter().chain(parts).chain([status]).collect();
        for part in leaving_parts {
            ctx.animate(
                part,
                "out",
                leaving(
                    "Fade out",
                    span(end - 0.3, 0.3),
                    FADE,
                    json!({ "opacity": 1 }),
                    json!({ "opacity": 0 }),
                ),
            );
            ctx.animate(part, "hide", hide(end));
        }
    }
    Ok(Finish {
        end: Some(end),
        ..Finish::default()
    })
}
