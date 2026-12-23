//! What's new: each day's changes, from `whats-new.md` beside this crate. A day has up to three
//! big changes, each with a picture of the app, then short lines for the rest. The newest day's
//! big changes show once as a card on Home after an update; Settings > Updates has every day.
//! Which day the person has seen is kept in `agent/ui-prefs.json`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, ClickEvent, Div, FontWeight, Hsla, ObjectFit, RenderImage, Role, Window, div,
    img, linear_color_stop, linear_gradient, prelude::*, px,
};

use crate::cinema::{self, ButtonSize, ink};
use crate::motion::{key_fade, lerp, mix, motion_reduced, presence, presence_h, wake_at};
use crate::overlays::{overlay_glass_sheet, sheet_fill};
use crate::reach::{Reach, says};
use crate::theme::{BundledFonts, KinoTheme};
use crate::timeline_paint::cover_picture;

const SOURCE: &str = include_str!("../whats-new.md");

/// Every picture in `whats-new/` by file name (`build.rs` lists them).
const PICTURES: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/whats_new_pictures.rs"));

/// The card sits at the window's bottom right corner, this far from its edges.
const CARD_W: f32 = 500.0;
const CARD_H: f32 = 168.0;
const CARD_EDGE: f32 = 20.0;
const CARD_RADIUS: f32 = 18.0;
/// The picture's part of the card, and where in it the fade into the card begins.
const PICTURE_W: f32 = 221.0;
const FADE_FROM: f32 = 137.0;
/// A picture's height for its width; the script makes every one in this shape.
const PICTURE_ASPECT: f32 = 456.0 / 600.0;
/// How long each big change stands before the next one, on the card's one pass by itself.
const STAY: Duration = Duration::from_secs(7);
/// How long one big change takes to become the next.
const CHANGE: Duration = Duration::from_millis(620);
/// How many lines of a day without big changes show before its button is pressed.
const LINES_SHOWN: usize = 3;

/// One change with a picture of its part of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BigChange {
    pub title: String,
    pub words: String,
    /// The picture's file name in `whats-new/`.
    pub picture: String,
    /// How `scripts/whats-new-pictures.py` takes the picture.
    pub recipe: String,
}

impl BigChange {
    /// The picture, read once and kept (about 1 MB each; a test allows 12 in all).
    fn picture(&self) -> Option<Arc<RenderImage>> {
        thread_local! {
            static READ: RefCell<HashMap<String, Arc<RenderImage>>> = RefCell::default();
        }
        if let Some(found) = READ.with(|read| read.borrow().get(&self.picture).cloned()) {
            return Some(found);
        }
        let pixels = image::load_from_memory(picture_file(&self.picture)?).ok()?;
        let pixels = pixels.into_rgba8();
        let (w, h) = pixels.dimensions();
        let picture = crate::shell::rgba_to_render_image(w, h, pixels.as_raw())?;
        READ.with(|read| {
            read.borrow_mut()
                .insert(self.picture.clone(), picture.clone())
        });
        Some(picture)
    }
}

fn picture_file(name: &str) -> Option<&'static [u8]> {
    let found = PICTURES.iter().find(|(file, _)| *file == name);
    found.map(|(_, bytes)| *bytes)
}

/// One day of changes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WhatsNewDay {
    /// The day as written in the file (YYYY-MM-DD); later days sort after earlier ones.
    pub id: String,
    pub big: Vec<BigChange>,
    pub lines: Vec<String>,
}

impl WhatsNewDay {
    /// The day for people: "December 17".
    pub fn label(&self) -> String {
        day_label(&self.id)
    }
}

/// Every day in the file, newest first.
pub fn days() -> &'static [WhatsNewDay] {
    static DAYS: OnceLock<Vec<WhatsNewDay>> = OnceLock::new();
    DAYS.get_or_init(|| parse(SOURCE))
}

/// The newest day with big changes, the one the Home card shows.
pub fn newest() -> Option<&'static WhatsNewDay> {
    days().iter().find(|day| !day.big.is_empty())
}

/// Whether Home shows the card: the newest day is later than the one the person saw. A
/// person who never saw one gets it only once they have videos, so a first launch stays quiet.
pub fn card_due(seen: Option<&str>, has_videos: bool) -> bool {
    match (newest(), seen) {
        (None, _) => false,
        (Some(day), Some(seen)) => day.id.as_str() > seen,
        (Some(_), None) => has_videos,
    }
}

fn parse(text: &str) -> Vec<WhatsNewDay> {
    let mut days: Vec<WhatsNewDay> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(id) = line.strip_prefix("## ") {
            days.push(WhatsNewDay {
                id: id.trim().to_string(),
                ..WhatsNewDay::default()
            });
            continue;
        }
        let Some(day) = days.last_mut() else {
            continue;
        };
        if let Some(title) = line.strip_prefix("### ") {
            day.big.push(BigChange {
                title: title.trim().to_string(),
                words: String::new(),
                picture: String::new(),
                recipe: String::new(),
            });
        } else if let Some(item) = line.strip_prefix("- ") {
            day.lines.push(item.trim().to_string());
        } else if let Some(change) = day.big.last_mut().filter(|_| !line.is_empty()) {
            let shot = line
                .strip_prefix("![")
                .and_then(|rest| rest.strip_suffix(')')?.split_once("](whats-new/"));
            match shot {
                Some((recipe, file)) => {
                    change.recipe = recipe.to_string();
                    change.picture = file.to_string();
                }
                None => {
                    let gap = if change.words.is_empty() { "" } else { " " };
                    change.words = format!("{}{gap}{line}", change.words);
                }
            }
        }
    }
    days.retain(|day| !day.lines.is_empty() || !day.big.is_empty());
    days.sort_by(|a, b| b.id.cmp(&a.id));
    days
}

pub(crate) fn day_label(id: &str) -> String {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let mut parts = id.split('-').skip(1);
    let month = parts.next().and_then(|m| m.parse::<usize>().ok());
    let day = parts.next().and_then(|d| d.parse::<u32>().ok());
    match (month.and_then(|m| MONTHS.get(m.wrapping_sub(1))), day) {
        (Some(month), Some(day)) => format!("{month} {day}"),
        _ => id.to_string(),
    }
}

/// Whether the whole card fits under Home's buttons; a smaller window gets the small
/// "What's new" button instead.
pub fn card_fits(width: f32, height: f32) -> bool {
    width >= 1240.0 && height >= 800.0
}

/// Which big change the card shows. Left alone it goes through them once and is back at the
/// first; a change the person picks stays.
struct Tour {
    at: usize,
    /// How many changes it still makes by itself.
    left: usize,
    /// When the change on the card came, while its time runs.
    since: Option<Instant>,
    /// The pointer is on the card.
    held: bool,
    timer: Option<Instant>,
}

impl Tour {
    fn new(count: usize) -> Self {
        Self {
            at: 0,
            left: if count > 1 { count } else { 0 },
            since: None,
            held: false,
            timer: None,
        }
    }

    /// Moves on to `now`; the answer is when to draw again, once for each time. `awake` is false
    /// behind another app and with less motion.
    fn step(&mut self, count: usize, awake: bool, now: Instant) -> Option<Instant> {
        if !awake || self.held || self.left == 0 {
            self.since = None;
            return None;
        }
        let mut due = *self.since.get_or_insert(now) + STAY;
        if now >= due {
            self.at = (self.at + 1) % count.max(1);
            self.left -= 1;
            self.since = Some(now);
            due = now + STAY;
        }
        if self.left == 0 || self.timer == Some(due) {
            return None;
        }
        self.timer = Some(due);
        Some(due)
    }

    fn pick(&mut self, at: usize) {
        self.at = at;
        self.left = 0;
    }
}

/// The card on Home: the newest day's big changes one at a time, "What's new" (Settings >
/// Updates) and "Got it", in the window's bottom right corner; when `compact`, a small "What's
/// new" button with Close. It eases in and eases out when closed.
pub fn render_whats_new_card(
    shown: bool,
    compact: bool,
    fonts: &BundledFonts,
    on_see_all: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let Some(day) = newest() else {
        return div().into_any_element();
    };
    // Dark in both themes, as Home and the pictures are.
    let theme = KinoTheme::dark();
    let sans = fonts.ui_sans.clone();
    // Each look keeps its own fade and hover state, so crossing the window-size line fades the
    // other look in instead of swapping it under the pointer.
    let card_id = if compact {
        "whats-new-card-compact"
    } else {
        "whats-new-card"
    };
    presence(card_id, shown, move |t| {
        let see_all = cinema::button("whats-new-all", "What's new", &theme).size(ButtonSize::Small);
        let see_all = see_all.on_click(on_see_all);
        let sheet = overlay_glass_sheet(&theme, CARD_RADIUS, 0.0)
            .id("whats-new")
            .absolute()
            .bottom(px(CARD_EDGE - (1.0 - t) * 6.0))
            .right(px(CARD_EDGE))
            .opacity(t)
            .font_family(sans)
            // The picture fades into this color, so nothing behind it may show through.
            .bg(card_fill(&theme))
            .occlude();
        if compact {
            return sheet
                .flex_row()
                .p(px(6.0))
                .gap(px(6.0))
                .child(see_all)
                .child(
                    cinema::button("whats-new-close", "Close", &theme)
                        .size(ButtonSize::Small)
                        .quiet()
                        .spoken("Close What's new")
                        .on_click(on_close),
                )
                .into_any_element();
        }
        let got_it = cinema::button("whats-new-close", "Got it", &theme).size(ButtonSize::Small);
        sheet
            .role(Role::Dialog)
            .aria_label("What's new")
            .w(px(CARD_W))
            .h(px(CARD_H))
            .child(CardTour {
                day,
                theme,
                buttons: div()
                    .flex()
                    .gap(px(8.0))
                    .child(see_all)
                    .child(got_it.on_click(on_close)),
            })
            .into_any_element()
    })
    .into_any_element()
}

/// Everything on the full card.
#[derive(IntoElement)]
struct CardTour {
    day: &'static WhatsNewDay,
    theme: KinoTheme,
    buttons: Div,
}

impl RenderOnce for CardTour {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (day, theme) = (self.day, self.theme);
        let count = day.big.len();
        let tour = window.use_keyed_state("whats-new-tour", cx, |_, _| Tour::new(count));
        let awake = window.is_window_active() && !motion_reduced(cx);
        let now = crate::motion::now();
        let (at, due) = tour.update(cx, |tour, _| {
            let due = tour.step(count, awake, now);
            (tour.at.min(count.saturating_sub(1)), due)
        });
        if let Some(due) = due {
            wake_at(due, window, cx);
        }
        let shown = key_fade("whats-new-change", at, move |before, at, t| {
            let mut all = div().absolute().inset_0();
            if let Some(before) = before.filter(|_| t < 1.0) {
                all = all.child(card_change(&day.big[before], (1.0, 1.0 - t * 2.0), &theme));
            }
            all.child(card_change(&day.big[at], (t, t * 2.0 - 1.0), &theme))
        });
        let hold = tour.clone();
        div()
            .id("whats-new-tour")
            .size_full()
            .relative()
            .on_hover(move |over, _, cx| {
                hold.update(cx, |tour, cx| {
                    tour.held = *over;
                    cx.notify();
                });
            })
            .child(shown.duration(CHANGE))
            .child(
                div()
                    .absolute()
                    .left(px(PICTURE_W + 10.0))
                    .right(px(16.0))
                    .bottom(px(14.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(steps(day, at, tour, &theme))
                    .child(self.buttons),
            )
    }
}

fn card_fill(theme: &KinoTheme) -> Hsla {
    Hsla {
        a: 1.0,
        ..sheet_fill(theme)
    }
}

/// One big change on the card, with how much its picture and its words show.
fn card_change(change: &BigChange, (picture, words): (f32, f32), theme: &KinoTheme) -> Div {
    let card = card_fill(theme);
    let fade = linear_gradient(
        90.0,
        linear_color_stop(card.opacity(0.0), 0.0),
        linear_color_stop(card, 0.97),
    );
    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(PICTURE_W))
                .h_full()
                .opacity(picture.clamp(0.0, 1.0))
                .children(change.picture().map(|image| {
                    img(image)
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .rounded_l(px(CARD_RADIUS))
                }))
                .child(
                    div()
                        .absolute()
                        .left(px(FADE_FROM))
                        // One pixel past the picture, so no thin line of it is left.
                        .right(px(-1.0))
                        .top_0()
                        .bottom_0()
                        .bg(fade),
                ),
        )
        .child(
            div()
                .absolute()
                .left(px(PICTURE_W + 10.0))
                .right(px(16.0))
                .top(px(18.0))
                .opacity(words.clamp(0.0, 1.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(title(change, 20.0))
                .child(sentence(change)),
        )
}

fn title(change: &BigChange, size: f32) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(size * 1.2))
        .font_weight(FontWeight::SEMIBOLD)
        .child(says(change.title.clone()))
}

fn sentence(change: &BigChange) -> Div {
    div()
        .text_size(px(15.0))
        .line_height(px(20.0))
        .child(says(change.words.clone()))
}

/// Where bar `i` begins and how wide it is while bar `at` is the long one.
fn bar(i: usize, at: usize) -> (f32, f32) {
    let before = i as f32 * 17.0;
    match i.cmp(&at) {
        std::cmp::Ordering::Less => (before, 12.0),
        std::cmp::Ordering::Equal => (before, 20.0),
        std::cmp::Ordering::Greater => (before + 8.0, 12.0),
    }
}

/// One bar for each big change, the shown one longer and white. Each takes a click.
fn steps(day: &'static WhatsNewDay, at: usize, tour: gpui::Entity<Tour>, theme: &KinoTheme) -> Div {
    const SLOT_W: f32 = 20.0;
    let count = day.big.len();
    if count < 2 {
        return div();
    }
    let white: Hsla = ink(theme);
    let rest = mix(card_fill(theme), white, 0.25);
    let bars = key_fade("whats-new-bars", at, move |before, at, t| {
        let before = before.unwrap_or(at);
        let lit = |i: usize, at: usize| if i == at { 1.0 } else { 0.0 };
        div().absolute().inset_0().children((0..count).map(|i| {
            let ((x0, w0), (x1, w1)) = (bar(i, before), bar(i, at));
            div()
                .absolute()
                .left(px(lerp(x0, x1, t)))
                .top(px(15.0))
                .w(px(lerp(w0, w1, t)))
                .h(px(4.0))
                .rounded(px(2.0))
                .bg(mix(rest, white, lerp(lit(i, before), lit(i, at), t)))
        }))
    });
    let slots = day.big.iter().enumerate().map(|(i, change)| {
        let tour = tour.clone();
        div()
            .id(("whats-new-step", i))
            .w(px(SLOT_W))
            .h(px(34.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .control(
                Role::Button,
                format!("{}, {} of {count}", change.title, i + 1),
                theme,
            )
            .on_click(move |_, _, cx| {
                tour.update(cx, |tour, cx| {
                    tour.pick(i);
                    cx.notify();
                });
            })
    });
    div()
        .relative()
        .h(px(34.0))
        .flex()
        .child(bars.duration(CHANGE))
        .children(slots)
}

/// Every day, newest first, for Settings > Updates, `width` wide.
pub fn render_whats_new_list(width: f32, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    let days = days().iter().map(|day| DayEntry {
        day,
        width,
        theme: *theme,
        display: fonts.display.clone(),
    });
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(36.0))
        .children(days)
}

/// One day in the list: its big changes with their pictures, and a button for the other lines.
#[derive(IntoElement)]
struct DayEntry {
    day: &'static WhatsNewDay,
    width: f32,
    theme: KinoTheme,
    display: gpui::SharedString,
}

impl RenderOnce for DayEntry {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { day, theme, .. } = self;
        let key = |part: &str| gpui::ElementId::from(format!("whats-new-{}-{part}", day.id));
        let open = window.use_keyed_state(key("open"), cx, |_, _| false);
        let is_open = *open.read(cx);
        let first = if day.big.is_empty() { LINES_SHOWN } else { 0 };
        let (first, more) = day.lines.split_at(first.min(day.lines.len()));
        let words = if is_open {
            "Show less".to_string()
        } else {
            format!("Show {} more", more.len())
        };
        let button = cinema::button(key("more"), words, &theme)
            .size(ButtonSize::Small)
            .width(122.0)
            .spoken(format!("Show every change of {}", day.label()))
            .on_click(move |_, _, cx| {
                open.update(cx, |open, cx| {
                    *open = !*open;
                    cx.notify();
                });
            });
        let heading = div()
            .min_h(px(34.0))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .font_family(self.display)
                    .text_size(px(24.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(says(day.label())),
            )
            .children((!more.is_empty()).then_some(button));
        let mut entry = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .text_color(ink(&theme))
            .child(heading);
        if !day.big.is_empty() {
            entry = entry.child(big_row(day, self.width));
        }
        if !first.is_empty() {
            entry = entry.child(lines(first));
        }
        entry.child(presence_h(key("lines"), is_open, move |t| {
            lines(more).opacity(t)
        }))
    }
}

/// A day's big changes side by side, or under each other in a narrow window.
fn big_row(day: &'static WhatsNewDay, width: f32) -> Div {
    const GAP: f32 = 16.0;
    let cols = match width {
        w if w >= 760.0 => 3.0,
        w if w >= 480.0 => 2.0,
        _ => 1.0,
    };
    let w = ((width - GAP * (cols - 1.0)) / cols).floor();
    let tiles = day.big.iter().map(|change| {
        let picture = change.picture().map(|image| {
            cover_picture(image, 12.0)
                .size_full()
                .id(gpui::ElementId::from(format!("picture {}", change.picture)))
                .role(Role::Image)
                .aria_label(change.title.clone())
        });
        div()
            .w(px(w))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px((w * PICTURE_ASPECT).floor()))
                    .mb(px(8.0))
                    .children(picture),
            )
            .child(title(change, 18.0))
            .child(sentence(change))
    });
    div().flex().flex_wrap().gap(px(GAP)).children(tiles)
}

fn lines(lines: &[String]) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .text_size(px(15.0))
        .line_height(px(21.0))
        .children(lines.iter().map(|line| div().child(says(line.clone()))))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The longest line, title and sentence that fit where they stand.
    const LINE_MAX: usize = 54;
    const TITLE_MAX: usize = 28;
    const WORDS_MAX: usize = 84;
    /// From this day on, a day with this many lines names its big changes.
    const BIG_SINCE: &str = "2026-12-22";
    const MANY_LINES: usize = 6;
    /// The pictures are inside the app, so they stay few and small.
    const MOST_PICTURES: usize = 12;
    const PICTURE_BYTES: usize = 80_000;
    const PICTURE_SIZE: (u32, u32) = (600, 456);
    const MAKE: &str = "Run `python3 scripts/whats-new-pictures.py`, then look at the picture.";

    #[test]
    fn the_file_reads_as_short_lines_newest_first() {
        let days = days();
        assert!(!days.is_empty());
        for pair in days.windows(2) {
            assert!(pair[0].id > pair[1].id, "newest first, each day once");
        }
        let fits = |words: &str, most: usize| {
            let long = words.chars().count();
            assert!(long <= most, "{long} characters, {most} fit: {words}");
            assert!(!words.contains('`'), "code marks show as they are: {words}");
        };
        for day in days {
            assert_eq!(day.id.len(), 10, "{} is YYYY-MM-DD", day.id);
            assert!(!day.label().contains('-'), "{} reads as a date", day.id);
            day.lines.iter().for_each(|line| fits(line, LINE_MAX));
            for change in &day.big {
                fits(&change.title, TITLE_MAX);
                fits(&change.words, WORDS_MAX);
            }
        }
        let made = parse(
            "- no day\n## 2026-01-02\n- b\n## 2026-03-04\n### A\n\nOne\ntwo.\n\n\
             ![team 1 2 3; wait 4](whats-new/a.jpg)\n\n- c\n## 2026-05-06\n",
        );
        assert_eq!(made.len(), 2, "a day with nothing in it is left out");
        assert_eq!(made[0].label(), "March 4");
        assert_eq!(made[0].lines, ["c"]);
        let big = &made[0].big[0];
        assert_eq!((&*big.title, &*big.words), ("A", "One two."));
        assert_eq!(
            (&*big.picture, &*big.recipe),
            ("a.jpg", "team 1 2 3; wait 4")
        );
    }

    /// The words the script wrote into a picture: its first JPEG comment.
    fn made_from(picture: &[u8]) -> Option<&str> {
        let comment = picture.strip_prefix(&[0xff, 0xd8, 0xff, 0xfe])?;
        let len = usize::from(u16::from_be_bytes([*comment.first()?, *comment.get(1)?]));
        let words = std::str::from_utf8(comment.get(2..len)?).ok()?;
        words.strip_prefix("kino-shot: ")
    }

    #[test]
    fn every_big_change_has_a_real_picture_of_the_app() {
        let mut used = Vec::new();
        for day in days() {
            let many = day.id.as_str() >= BIG_SINCE && day.lines.len() >= MANY_LINES;
            assert!(
                !many || !day.big.is_empty(),
                "{} has {} lines and no big change. Give it one to three (the top of \
                 whats-new.md says how).",
                day.id,
                day.lines.len()
            );
            assert!(day.big.len() <= 3, "{} has over 3 big changes", day.id);
            for change in &day.big {
                let (title, file) = (&change.title, &change.picture);
                assert!(!change.words.is_empty(), "'{title}' needs a sentence");
                assert!(
                    !file.is_empty(),
                    "'{title}' needs a picture (the top of whats-new.md says how). {MAKE}"
                );
                let bytes = picture_file(file)
                    .unwrap_or_else(|| panic!("'{title}': {file} is missing. {MAKE}"));
                assert_eq!(
                    made_from(bytes),
                    Some(change.recipe.as_str()),
                    "'{title}': {file} was not taken from the app with these words. {MAKE}"
                );
                assert!(bytes.len() <= PICTURE_BYTES, "{file} is {}", bytes.len());
                let picture = image::load_from_memory(bytes).expect(file).into_luma8();
                assert_eq!(picture.dimensions(), PICTURE_SIZE, "{file}");
                // How far the pixels are from the picture's middle brightness, on average.
                let all = picture.pixels().len() as f32;
                let light = || picture.pixels().map(|p| f32::from(p.0[0]));
                let middle = light().sum::<f32>() / all;
                let spread = light().map(|p| (p - middle).abs()).sum::<f32>() / all;
                assert!(
                    spread > 6.0,
                    "{file} shows almost nothing: move its corner or its width in whats-new.md"
                );
                assert!(!used.contains(file), "{file} is shown twice");
                used.push(file.clone());
            }
        }
        assert!(
            used.len() <= MOST_PICTURES,
            "{} pictures, {MOST_PICTURES} allowed: turn the oldest day's big changes into lines",
            used.len()
        );
        for (file, _) in PICTURES {
            assert!(
                used.iter().any(|name| name == file),
                "{file} is unused. {MAKE}"
            );
        }
    }

    #[test]
    fn the_card_shows_once_per_new_day_and_not_on_a_first_launch() {
        let newest = newest().expect("a day").id.clone();
        assert!(!card_due(Some(&newest), true), "already seen");
        assert!(card_due(Some("2000-01-01"), true), "a newer day");
        assert!(card_due(None, true), "updated from before the card existed");
        assert!(!card_due(None, false), "a first launch with no videos");
    }

    #[test]
    fn the_card_goes_through_the_changes_once_and_waits_for_the_pointer() {
        let start = Instant::now();
        let mut tour = Tour::new(3);
        let (mut now, mut seen) = (start, vec![0]);
        while let Some(due) = tour.step(3, true, now) {
            assert_eq!(tour.step(3, true, now), None, "one timer for each change");
            now = due;
            tour.step(3, true, now).inspect(|_| tour.timer = None);
            seen.push(tour.at);
        }
        assert_eq!(seen, [0, 1, 2, 0]);
        assert_eq!(now, start + STAY * 3);

        let mut held = Tour::new(3);
        assert_eq!(held.step(3, true, start), Some(start + STAY));
        held.held = true;
        assert_eq!(held.step(3, true, start + STAY), None);
        held.held = false;
        let later = start + STAY * 2;
        assert_eq!(held.step(3, true, later), Some(later + STAY), "a full stay");
        assert_eq!(held.at, 0);
        held.pick(2);
        assert_eq!(held.step(3, true, later + STAY * 9), None);
        assert_eq!(held.at, 2, "a picked change stays");
        assert_eq!(Tour::new(3).step(3, false, start), None, "less motion");
    }

    #[test]
    fn the_card_never_covers_homes_buttons() {
        for (w, h) in [(1240.0, 800.0), (1440.0, 900.0), (1920.0, 1080.0)] {
            assert!(card_fits(w, h));
            // The prompt box and the buttons under it end 210 px below the box's top.
            let buttons = crate::new_video::home_layout(w, h, 0.0, 0.0).prompt_top + 210.0;
            assert!(h - CARD_EDGE - CARD_H > buttons, "covered at {w} x {h}");
        }
        assert!(!card_fits(1239.0, 900.0) && !card_fits(1440.0, 799.0));
    }
}
