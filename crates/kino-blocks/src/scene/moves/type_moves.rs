//! Moves made of type: caption-words, push-through-type (an app trailer's opening) and
//! status-line (an app icon with a line that changes its words).
use super::fields::Input;
use super::ink::{InkPoint, cover_scale, glyph_inside, ink_point};
use super::kit::{
    ACCELERATE, ARRIVE, Curve, DRIFT, FADE, LEAVE, Point, SETTLE, TextChange, box_of, change_text,
    effect, entering, frame_share, hide, leaving, luminance, mix, motion, scaled_about, span, with,
};
use super::runner::{Behavior, Ctx, Finish, Part, Place, refuse};
use super::subject::{Seen, Subject};
use super::subject_ink::{Surroundings, subject_ink};
use super::text::{lay_out, lay_out_made};
use crate::BlocksError;
use crate::formats::{RectBox, safe_area};
use crate::scene::build::{TextSpec, read_seconds, text_layer};
use crate::scene::style::{Face, Frame};
use crate::scene::values::{Fields, Object, create_layer, object, round, round_to, whole};
use kino_schema::{LayerType, Paint};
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

// ---- push-through-type ------------------------------------------------------------------
const TYPE_IN: f64 = 0.55;
// The fast part of the push, after the word has been read.
const PUSH: f64 = 0.9;
// How much wider the letters are spaced at the start of the sharpen entrance (they close up to 1).
const OPEN_SPACING: f64 = 2.2;
const SHEEN: &str = "#8E95A3";
// The color split's size on screen, in pixels on a 1080-high frame.
const SPLIT: f64 = 10.0;

fn is_hex6(color: &str) -> bool {
    color.len() == 7 && color.starts_with('#') && color[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// Glossy type: the text color with a soft band of the sheen color, like light on chrome. The
/// band sits at `at` (0 top, 1 bottom).
fn chrome(text: &str, at: f64, sheen: &str) -> Value {
    json!({ "type": "linear", "angle": 90, "stops": [
        { "offset": 0, "color": text },
        { "offset": round((at - 0.2).max(0.01)), "color": text },
        { "offset": round(at), "color": mix(text, sheen, 0.5) },
        { "offset": round((at + 0.2).min(0.99)), "color": text },
        { "offset": 1, "color": text },
    ] })
}

fn percent(value: f64) -> f64 {
    round_to(value * 100.0, 1)
}

/// What the push goes into: the move's own word, or one of your layers.
struct Pushed<'a> {
    name: String,
    text: Option<String>,
    word: Option<Part>,
    layer: Option<&'a Object>,
    seen: Option<Seen<'a>>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale_x: f64,
    scale_y: f64,
    opacity: f64,
    letters: Option<Vec<Option<InkPoint>>>,
    best: Option<InkPoint>,
    inside: Box<dyn Fn(f64, f64) -> bool>,
    measured: bool,
    sheen_base: Option<String>,
    solid: Option<String>,
    spacing: Option<(f64, f64)>,
    shown: bool,
}

fn widest(layer: &Object, frame: Frame, fonts: &FontRegistry) -> Result<(f64, f64), BlocksError> {
    let layout = lines_at(layer, frame.width * 8.0, fonts)?;
    let width = layout
        .lines
        .iter()
        .map(|line| line.width)
        .fold(f64::NEG_INFINITY, f64::max);
    Ok((width, layout.height))
}

/// The plain word: laid out by the move in the brand's, the project's or the asked font.
fn word_subject<'a>(
    ctx: &mut Ctx<'a>,
    input: &Object,
    next: Option<&'a Object>,
    fill: &str,
    sheen: &str,
    open: f64,
) -> Result<Pushed<'a>, BlocksError> {
    let text = input.string("text").to_string();
    // The brand's or the project's display font; without one, the bundled serif at a weight it
    // ships (700), so it never falls back to another face.
    let asked = match input.text("font") {
        Some(family) => match ctx.facts.faces.get(family) {
            Some(face) => Some(face.clone()),
            None => {
                return refuse(format!(
                    "push-through-type font: no font \"{family}\"; give a family kino has (library {{topic:\"fonts\"}})."
                ));
            }
        },
        None => None,
    };
    let serif = match asked {
        Some(face) => Some(
            json!({ "fontFamily": face.family, "fontSource": face.source,
            "fontWeight": face.weight, "fontStyle": face.style }),
        ),
        None if !ctx.brand_fonts => Some(json!({ "fontFamily": "Noto Serif", "fontSource": "",
            "fontWeight": 700, "fontStyle": "normal" })),
        None => None,
    };
    let frame = ctx.frame;
    let safe = safe_area(frame.width, frame.height);
    // Big type: the word is about half of a wide frame (most of a tall one).
    let target = frame.width
        * input
            .amount("size")
            .unwrap_or(if frame.portrait() { 0.7 } else { 0.5 });
    let area = RectBox::new(safe.x, safe.y, frame.width * 4.0, safe.height);
    let mut spec = TextSpec::new("word", &text, "headline", "display", area);
    spec.size = Some(100.0);
    spec.align = "center";
    spec.max_lines = 1;
    spec.name = Some(&text);
    let mut probe = text_layer(ctx, spec)?;
    if let Some(serif) = &serif {
        probe.extend(object(serif.clone()));
    }
    let spacing = |size: f64| round(size * 0.06);
    let mut at_100 = probe.clone();
    at_100.put("fontSize", 100.0);
    at_100.put("letterSpacing", spacing(100.0));
    let (width_100, height_100) = widest(&at_100, frame, ctx.fonts)?;
    let font_size =
        whole((100.0 * target / width_100).min(frame.height * 0.42 * 100.0 / height_100));
    let ink = ctx.style.paint("text").to_string();
    let paint = match fill {
        "chrome" => chrome(&ink, 0.2, sheen),
        "none" => json!(ink),
        color => json!(color),
    };
    let mut word = probe;
    word.put("fontSize", font_size);
    word.put("letterSpacing", spacing(font_size));
    word.put("fill", paint);
    // The box is as wide as the word with its letters spaced open (the entrance), plus room, so
    // the word stays on one line the whole time.
    let (width, height) = widest(&word, frame, ctx.fonts)?;
    let mut opened = word.clone();
    opened.put("letterSpacing", spacing(font_size) * open);
    let (opened_width, _) = widest(&opened, frame, ctx.fonts)?;
    let width = (width.max(opened_width) + font_size * 0.6).ceil();
    let height = height.ceil();
    word.put("width", width);
    word.put("height", height);
    word.put("x", whole((frame.width - width) / 2.0));
    word.put("y", whole((frame.height - height) / 2.0));
    let place = match next {
        Some(next) => Place::Below(next.string("id").to_string()),
        None => Place::Top,
    };
    let made = ctx.add_at("word", word, place, None);
    let word = ctx.made(made).clone();
    let layout = lay_out_made(&word, ctx.fonts)?;
    if layout.lines.len() != 1 {
        return refuse(format!(
            "push-through-type: \"{text}\" does not fit on one line; shorten it."
        ));
    }
    let units: Vec<_> = text_units(&layout, TextUnitMode::Letters)
        .into_iter()
        .filter(|unit| !unit.text.trim().is_empty())
        .collect();
    let letters = units
        .iter()
        .map(|unit| {
            unit.glyphs
                .iter()
                .filter_map(|glyph| ink_point(glyph, frame))
                .min_by(|a, b| a.need.total_cmp(&b.need))
        })
        .collect();
    let tests: Vec<_> = units
        .iter()
        .flat_map(|unit| &unit.glyphs)
        .map(glyph_inside)
        .collect();
    Ok(Pushed {
        name: format!("\"{text}\""),
        text: Some(text),
        word: Some(made),
        layer: None,
        seen: None,
        x: word.number("x"),
        y: word.number("y"),
        width,
        height,
        scale_x: 1.0,
        scale_y: 1.0,
        opacity: 1.0,
        letters: Some(letters),
        best: None,
        inside: Box::new(move |x, y| tests.iter().any(|test| test(x, y))),
        measured: true,
        sheen_base: (fill == "chrome").then_some(ink),
        solid: None,
        spacing: Some((spacing(font_size) * open, spacing(font_size))),
        shown: false,
    })
}

/// One of your layers: it keeps its own font, size, color and place; the move animates it.
fn layer_subject<'a>(
    ctx: &mut Ctx<'a>,
    input: &Object,
    next: Option<&'a Object>,
    fill: &str,
    open: f64,
) -> Result<Pushed<'a>, BlocksError> {
    let asked = input.get("layer").cloned().unwrap_or(Value::Null);
    for key in ["font", "size"] {
        if input.get(key).is_some_and(|value| !value.is_null()) {
            let named = asked
                .as_str()
                .map_or_else(|| asked.to_string(), str::to_string);
            return refuse(format!(
                "push-through-type {key}: for words only; {named} keeps its own (leave {key} out)."
            ));
        }
    }
    let start = ctx.start;
    let Subject::Layer(seen) = ctx.subject(&asked, "layer", start)? else {
        return ctx.refuse("layer: give one of your layers.");
    };
    let seen = *seen;
    let layer = seen.layer;
    let id = layer.string("id").to_string();
    let kind = layer.string("type").to_string();
    if layer
        .get("parentId")
        .is_some_and(|parent| !parent.is_null())
    {
        return refuse(format!(
            "push-through-type layer: {id} is inside a group; give the group."
        ));
    }
    if next.is_some_and(|next| next.string("id") == id) {
        return refuse("push-through-type: layer and next must be two layers.".to_string());
    }
    if input.has("letter") && kind != "text" {
        return refuse(format!(
            "push-through-type letter: for words and text layers; {id} is a {kind}, give point instead."
        ));
    }
    let grids = &ctx.facts.grids;
    let alpha = |src: &str| grids.get(src);
    let Some(typed) = ctx.typed(&id) else {
        return ctx.refuse(format!("layer: no layer \"{id}\" in this scene."));
    };
    let ink = subject_ink(
        typed,
        &Surroundings {
            layers: &ctx.typed,
            time: start,
            fonts: ctx.fonts,
            frame: ctx.frame,
            alpha: &alpha,
        },
    )?;
    let paintable = matches!(
        kind.as_str(),
        "text" | "path" | "rectangle" | "ellipse" | "star"
    );
    if fill != "none" && !paintable {
        return refuse(format!(
            "push-through-type fill: chrome or a color is for words, text, paths and shapes; {id} is a {kind} (leave fill out)."
        ));
    }
    let own = match &ink.state.fill {
        Paint::Solid(color) if color.len() >= 7 && is_hex6(&color[..7]) => {
            Some(color[..7].to_string())
        }
        _ => None,
    };
    if fill == "chrome" && own.is_none() {
        return refuse(format!(
            "push-through-type fill: chrome needs {id} to have one solid color; give a color instead."
        ));
    }
    let spacing = if kind == "text" && open > 1.0 {
        // The letters open by the same share of the size as plain words do, if the line still fits.
        let base = ink.state.letter_spacing;
        let from = round(base + round(ink.state.font_size * 0.06) * (open - 1.0));
        let lines = |spaced: f64| -> Result<usize, BlocksError> {
            let mut state = ink.state.clone();
            state.letter_spacing = spaced;
            Ok(lay_out(&state, ctx.fonts)?.lines.len())
        };
        if lines(from)? != lines(base)? {
            ctx.note(format!(
                "{id}'s letters do not open: its box is too narrow for them"
            ));
            None
        } else {
            Some((from, base))
        }
    } else {
        None
    };
    let shown = ctx.shown_at(&id, (start - 1.0 / 30.0).max(0.0)) && start > 0.0;
    let opacity = layer
        .get("opacity")
        .and_then(Value::as_f64)
        .filter(|value| *value > 0.0)
        .unwrap_or(1.0);
    let state = &ink.state;
    let (x, y, width, height, scale_x, scale_y) = (
        state.x,
        state.y,
        state.width,
        state.height,
        state.scale_x,
        state.scale_y,
    );
    let text = (kind == "text").then(|| state.text.clone());
    let letters = (kind == "text").then(|| ink.letters.clone());
    let (best, measured) = (ink.best, ink.measured);
    Ok(Pushed {
        name: id,
        text,
        word: None,
        layer: Some(layer),
        seen: Some(seen),
        x,
        y,
        width,
        height,
        scale_x,
        scale_y,
        opacity,
        letters,
        best,
        inside: Box::new(move |x, y| ink.inside(x, y)),
        measured,
        sheen_base: if fill == "chrome" { own } else { None },
        solid: is_hex6(fill).then(|| fill.to_string()),
        spacing,
        shown,
    })
}

/// Puts an animation on what the push goes into: the move's own word, or your layer (role layer).
fn animate_it(ctx: &mut Ctx, it: &Pushed, name: &str, animation: Object) {
    match (it.word, it.layer) {
        (Some(word), _) => ctx.animate(word, name, animation),
        (None, Some(layer)) => ctx.animate_layer(layer, "layer", name, animation),
        (None, None) => {}
    }
}

pub const PUSH_THROUGH_TYPE: Behavior = Behavior::new(push_through_type);

fn push_through_type(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let next = match input.text("next") {
        Some(id) => Some(ctx.layer(id, "next")?),
        None => None,
    };
    let fill = input
        .text("fill")
        .unwrap_or(if input.has("layer") { "none" } else { "chrome" })
        .to_string();
    if fill != "chrome" && fill != "none" && !is_hex6(&fill) {
        return refuse(
            "push-through-type fill is \"chrome\", \"none\" or a color such as \"#F4F2EE\"."
                .to_string(),
        );
    }
    if let Some(color) = input.get("sheenColor")
        && !color.as_str().is_some_and(is_hex6)
    {
        return refuse("push-through-type sheenColor is a color such as \"#8E95A3\".".to_string());
    }
    let sheen = input.text("sheenColor").unwrap_or(SHEEN).to_string();
    // Only the sharpen entrance blurs and opens the letters; the default is a plain fade.
    let sharpen = input.text("entrance") == Some("sharpen");
    let open = if sharpen {
        input.amount("spacing").unwrap_or(OPEN_SPACING)
    } else {
        1.0
    };
    let it = if input.has("layer") {
        layer_subject(ctx, input, next, &fill, open)?
    } else {
        word_subject(ctx, input, next, &fill, &sheen, open)?
    };
    let (x, y, width, height) = (it.x, it.y, it.width, it.height);
    let (sx, sy) = (it.scale_x, it.scale_y);
    let least = match sx.abs().min(sy.abs()) {
        0.0 => 1.0,
        least => least,
    };
    let frame = ctx.frame;
    // Where to push: the point asked for, else the letter (or spot) that fills the frame soonest.
    let ink = if let Some([px, py]) = input.pair("point") {
        let at = Point {
            x: width * px / 100.0,
            y: height * py / 100.0,
        };
        let whole_box = |bx: f64, by: f64| bx >= 0.0 && by >= 0.0 && bx <= width && by <= height;
        let inside: &dyn Fn(f64, f64) -> bool = if it.measured { &it.inside } else { &whole_box };
        let need = cover_scale(inside, at.x, at.y, frame, 1.0);
        let best = it.best.or_else(|| {
            it.letters.as_ref().and_then(|letters| {
                letters
                    .iter()
                    .flatten()
                    .min_by(|a, b| a.need.total_cmp(&b.need))
                    .copied()
            })
        });
        let Some(need) = need.filter(|need| need.is_finite()) else {
            let hint = best.map_or(String::new(), |best| {
                format!(
                    "; try [{}, {}]",
                    percent(best.x / width),
                    percent(best.y / height)
                )
            });
            return refuse(format!(
                "push-through-type point: [{px}, {py}] is not on what {} draws{hint}.",
                it.name
            ));
        };
        InkPoint {
            x: at.x,
            y: at.y,
            width: 0.0,
            height: 0.0,
            need,
        }
    } else if let Some(letters) = &it.letters {
        let chosen: i64 = match input.amount("letter") {
            Some(letter) => (letters.len() as f64).min(letter) as i64 - 1,
            None => {
                let mut best: i64 = -1;
                for (index, entry) in letters.iter().enumerate() {
                    if let Some(entry) = entry
                        && (best < 0 || entry.need < letters[best as usize].unwrap().need)
                    {
                        best = index as i64;
                    }
                }
                best
            }
        };
        let found = usize::try_from(chosen)
            .ok()
            .and_then(|index| letters.get(index).copied().flatten());
        let Some(found) = found else {
            return refuse(format!(
                "push-through-type: letter {} of {} has no ink wide enough to push into; choose another letter.",
                chosen + 1,
                it.name
            ));
        };
        found
    } else {
        let Some(best) = it.best else {
            return refuse(format!(
                "push-through-type: {} has no part wide enough to push into; give point.",
                it.name
            ));
        };
        best
    };
    if !it.measured {
        ctx.note(format!(
            "{}'s see-through parts were not measured, so the push aims as if its whole box were solid",
            it.name
        ));
    }
    let type_in = input
        .amount("typeIn")
        .unwrap_or(if it.shown { 0.0 } else { TYPE_IN });
    let read = it
        .text
        .as_deref()
        .filter(|text| !text.is_empty())
        .map_or(0.0, read_time);
    let hold = (read + 0.15).max(0.8);
    let needs = round(type_in + hold + 0.5);
    if ctx.duration + 1e-6 < needs {
        return refuse(format!(
            "push-through-type needs dur of at least {needs} s to show {} long enough to read.",
            it.name
        ));
    }
    let (start, cut) = (ctx.start, ctx.end);
    // With music, the push lasts whole beats, so a cut on a beat starts the push on one too.
    let push_for = input.amount("push").unwrap_or(PUSH);
    let push = match ctx.facts.bpm.filter(|bpm| *bpm != 0.0) {
        Some(bpm) => {
            let period = 60.0 / bpm;
            whole(push_for / period).max(1.0) * period
        }
        None => push_for,
    };
    let push_at = round((start + type_in + hold).max(cut - push));
    let opacity = it.opacity;
    // 1. The subject fades in (or sharpens); a sheen slides down it while it is read, or it holds
    // its asked color.
    let color = match (&it.sheen_base, &it.solid) {
        (Some(base), _) => Some((
            "sheen",
            motion(
                "Sheen",
                span(start, round(push_at - start)),
                DRIFT,
                json!({ "fill": chrome(base, 0.2, &sheen) }),
                json!({ "fill": chrome(base, 0.8, &sheen) }),
            ),
        )),
        (None, Some(solid)) => Some((
            "color",
            motion(
                "Color",
                span(start, round(push_at - start)),
                DRIFT,
                json!({ "fill": solid }),
                json!({ "fill": solid }),
            ),
        )),
        _ => None,
    };
    let fade_in = |name: &str| {
        (type_in > 0.0).then(|| {
            entering(
                name,
                span(start, type_in),
                FADE,
                json!({ "opacity": 0 }),
                json!({ "opacity": opacity }),
            )
        })
    };
    if ctx.reduced {
        if let Some(entrance) = fade_in("Fade in") {
            animate_it(ctx, &it, "in", entrance);
        }
        if let Some((name, color)) = color {
            animate_it(ctx, &it, name, color);
        }
        animate_it(
            ctx,
            &it,
            "out",
            leaving(
                "Fade out",
                span(push_at, 0.4),
                FADE,
                json!({ "opacity": opacity }),
                json!({ "opacity": 0 }),
            ),
        );
        animate_it(ctx, &it, "hide", hide(push_at + 0.4));
        if let Some(next) = next {
            ctx.animate_layer(
                next,
                "next",
                "in",
                entering(
                    "Fade in",
                    span(push_at + 0.2, 0.4),
                    FADE,
                    json!({ "opacity": 0 }),
                    json!({ "opacity": 1 }),
                ),
            );
        }
        return Ok(Finish {
            end: Some(round(ctx.end.max(push_at + 0.6))),
            ..Finish::default()
        });
    }
    if let (Some(next), Some(layer)) = (next, it.layer) {
        let (next_id, own_id) = (next.string("id"), layer.string("id"));
        if ctx.order(next_id) < ctx.order(own_id) {
            ctx.raise(next_id, own_id);
        }
    }
    // One push from the first frame to the cut, in two parts that meet at the same speed: a slow
    // drift closer while it is read, then faster and faster into the chosen ink, which ends
    // centered at twice the scale where it first covers the frame.
    let area = RectBox::new(x, y, width, height);
    let point = Point {
        x: x + width / 2.0 + (ink.x - width / 2.0) * sx,
        y: y + height / 2.0 + (ink.y - height / 2.0) * sy,
    };
    let creep = 1.3;
    let last = round_to((ink.need / least * 2.2).min(400.0), 2);
    let landed = Point {
        x: round_to(
            frame.width / 2.0 - width / 2.0 - (ink.x - width / 2.0) * sx * last,
            1,
        ),
        y: round_to(
            frame.height / 2.0 - height / 2.0 - (ink.y - height / 2.0) * sy * last,
            1,
        ),
    };
    // It moves along one straight line as it grows, so the creep and the push meet at the same speed.
    let along = |scale: f64| Point {
        x: round_to(x + (landed.x - x) * (scale - 1.0) / (last - 1.0), 1),
        y: round_to(y + (landed.y - y) * (scale - 1.0) / (last - 1.0), 1),
    };
    let crept = if last.is_finite() && last > creep {
        along(creep)
    } else {
        scaled_about(area, point, creep)
    };
    let creep_time = push_at - start;
    let push_time = cut - push_at;
    // The creep ends moving at (creep - 1) / creepTime a second; the push starts at that speed.
    let start_slope = ((creep - 1.0) / creep_time * (push_time / (last - creep))).max(0.0005);
    let push_ease = Curve::Bezier([0.5, round_to(0.5 * start_slope, 5), 0.9, 0.22]);
    let creep_in = motion(
        "Creep in",
        span(start, creep_time),
        Curve::Bezier([0.2, 0.1, 0.7, 0.7]),
        json!({ "x": x, "y": y, "scaleX": sx, "scaleY": sy }),
        json!({ "x": crept.x, "y": crept.y, "scaleX": creep * sx, "scaleY": creep * sy }),
    );
    let push_in = motion(
        "Push into the letter",
        span(push_at, push_time),
        push_ease,
        json!({ "x": crept.x, "y": crept.y, "scaleX": creep * sx, "scaleY": creep * sy }),
        json!({ "x": landed.x, "y": landed.y, "scaleX": last * sx, "scaleY": last * sy }),
    );
    // The letters open only as part of an entrance.
    let opens = sharpen && it.spacing.is_some() && (type_in > 0.0 || !it.shown);
    if input.has("spacing") && !sharpen {
        ctx.note("spacing opens the letters only with entrance sharpen");
    } else if it.spacing.is_some() && !opens && input.has("spacing") {
        ctx.note(format!(
            "{} is on screen before the move, so its letters stay closed; give typeIn to open them",
            it.name
        ));
    }
    let (spaced_from, spaced_to) = match it.spacing {
        Some((from, to)) if opens => (
            json!({ "letterSpacing": from }),
            json!({ "letterSpacing": to }),
        ),
        _ => (json!({}), json!({})),
    };
    let joined_with = |base: Value, more: &Value| {
        let mut base = object(base);
        base.extend(object(more.clone()));
        Value::Object(base)
    };
    if type_in > 0.0 && !sharpen {
        if let Some(entrance) = fade_in("Fade in") {
            animate_it(ctx, &it, "in", entrance);
        }
    } else if type_in > 0.0 {
        let blur = whole(14.0 * frame.scale());
        animate_it(
            ctx,
            &it,
            "in",
            entering(
                "Sharpen",
                span(start, type_in),
                SETTLE,
                joined_with(json!({ "opacity": 0, "blur": blur }), &spaced_from),
                joined_with(json!({ "opacity": opacity, "blur": 0 }), &spaced_to),
            ),
        );
    } else if opens {
        animate_it(
            ctx,
            &it,
            "in",
            entering(
                "Close up",
                span(start, TYPE_IN),
                SETTLE,
                spaced_from.clone(),
                spaced_to.clone(),
            ),
        );
    }
    if let Some((name, color)) = color {
        animate_it(ctx, &it, name, color);
    }
    animate_it(ctx, &it, "creep", creep_in.clone());
    animate_it(ctx, &it, "push", push_in.clone());
    // 2. The colors split as the push sets off and close again before the next shot shows.
    let show_at = round(push_at + push_time * 0.15);
    let split_peak = round(push_at - 0.25_f64.min(creep_time * 0.3));
    let split_px = input.amount("split").unwrap_or(SPLIT);
    if split_px > 0.0 {
        let amount = round_to(
            0.4_f64.min(split_px * frame.scale() / (0.1 * width.min(height) * least * creep)),
            3,
        );
        let still = |made: Object| with(made, "keepStill", "off");
        animate_it(
            ctx,
            &it,
            "split",
            still(effect(
                "RGB split",
                "rgb-shift",
                span(split_peak - 0.2, 0.2),
                ACCELERATE,
                json!({ "amount": 0 }),
                json!({ "amount": amount, "direction": 0 }),
            )),
        );
        animate_it(
            ctx,
            &it,
            "unsplit",
            still(effect(
                "RGB split closes",
                "rgb-shift",
                span(split_peak, round(show_at - split_peak)),
                SETTLE,
                json!({ "amount": amount }),
                json!({ "amount": 0, "direction": 0 }),
            )),
        );
    }
    let Some(next) = next else {
        animate_it(
            ctx,
            &it,
            "out",
            leaving(
                "Fade out",
                span(cut - push_time * 0.4, push_time * 0.4),
                FADE,
                json!({ "opacity": opacity }),
                json!({ "opacity": 0 }),
            ),
        );
        animate_it(ctx, &it, "hide", hide(cut));
        return Ok(Finish {
            end: Some(cut),
            ..Finish::default()
        });
    };
    // 3. The next shot shows inside the subject (a white copy of it masks it) and comes forward.
    let below = Place::Below(next.string("id").to_string());
    let window = match (&it.seen, it.word) {
        (Some(seen), _) => ctx.mask_of(seen, "window", below, None)?,
        (None, Some(word)) => {
            let mut copy = ctx.made(word).clone();
            copy.put("fill", "#FFFFFF");
            copy.put("isMask", true);
            copy.put("role", "decor");
            copy.put("animations", json!([]));
            ctx.add_at("window", copy, below, None)
        }
        (None, None) => unreachable!("a subject is a word or a layer"),
    };
    if opens {
        let length = if type_in > 0.0 { type_in } else { TYPE_IN };
        ctx.animate(
            window,
            "in",
            entering(
                "Sharpen",
                span(start, length),
                SETTLE,
                spaced_from,
                spaced_to,
            ),
        );
    }
    ctx.animate(window, "creep", creep_in);
    ctx.animate(window, "push", push_in);
    let show_for = round(push_time * 0.35);
    ctx.animate_layer(
        next,
        "next",
        "in",
        entering(
            "Show in the letter",
            span(show_at, show_for),
            FADE,
            json!({ "opacity": 0 }),
            json!({ "opacity": 1 }),
        ),
    );
    animate_it(
        ctx,
        &it,
        "out",
        leaving(
            "Fade out",
            span(show_at, show_for),
            FADE,
            json!({ "opacity": opacity }),
            json!({ "opacity": 0 }),
        ),
    );
    let settle = 0.5;
    let (nsx, nsy) = (
        settle_scale_for_layer(next, "scaleX"),
        settle_scale_for_layer(next, "scaleY"),
    );
    ctx.animate_layer(
        next,
        "next",
        "settle",
        motion(
            "Come forward",
            span(show_at, round(cut + settle - show_at)),
            SETTLE,
            json!({ "scaleX": 1.3 * nsx, "scaleY": 1.3 * nsy }),
            json!({ "scaleX": nsx, "scaleY": nsy }),
        ),
    );
    animate_it(ctx, &it, "hide", hide(round(show_at + show_for)));
    ctx.animate(window, "hide", hide(cut));
    Ok(Finish {
        end: Some(round(cut + settle)),
        ..Finish::default()
    })
}

/// Settle scale for `next` in `push-through-type`: respects any existing scaling animation on
/// `next` (such as Drift at 1.06) so settling back from the zoom never exposes shifted edges.
fn settle_scale_for_layer(next: &Object, key: &str) -> f64 {
    let base = next.get(key).and_then(Value::as_f64).unwrap_or(1.0);
    next.get("animations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|anim| {
            anim.get("to")
                .and_then(|to| to.get(key))
                .and_then(Value::as_f64)
        })
        .filter(|v| v.is_finite())
        .fold(base, f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_through_type_settle_scale_preserves_drift_overscan() {
        let drifting = json!({
            "id": "shot-2",
            "scaleX": 1.0,
            "scaleY": 1.0,
            "animations": [{
                "name": "Drift",
                "from": { "x": 0, "scaleX": 1.06, "scaleY": 1.06 },
                "to": { "x": -48, "scaleX": 1.06, "scaleY": 1.06 }
            }]
        })
        .as_object()
        .unwrap()
        .clone();
        assert!(settle_scale_for_layer(&drifting, "scaleX") >= 1.06);
        assert!(settle_scale_for_layer(&drifting, "scaleY") >= 1.06);

        let plain = json!({
            "id": "shot-2",
            "animations": []
        })
        .as_object()
        .unwrap()
        .clone();
        assert_eq!(settle_scale_for_layer(&plain, "scaleX"), 1.0);
        assert_eq!(settle_scale_for_layer(&plain, "scaleY"), 1.0);
    }
}
