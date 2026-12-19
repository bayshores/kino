//! What's new: short lines about each day's changes, from `whats-new.md` beside this crate.
//! The newest day shows once as a card on Home after an update; Settings > General lists
//! every day. Which day the person has seen is kept in `agent/ui-prefs.json`.

use std::sync::OnceLock;

use gpui::{AnyElement, App, ClickEvent, Div, FontWeight, Role, Window, div, prelude::*, px};

use crate::motion::presence;
use crate::theme::{BundledFonts, KinoTheme};

const SOURCE: &str = include_str!("../whats-new.md");

/// The card's width; it sits at the window's bottom right corner.
const CARD_W: f32 = 372.0;

/// One day of changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhatsNewDay {
    /// The day as written in the file (YYYY-MM-DD); later days sort after earlier ones.
    pub id: String,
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

/// The newest day, the one the Home card shows.
pub fn newest() -> Option<&'static WhatsNewDay> {
    days().first()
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
    for line in text.lines() {
        if let Some(id) = line.strip_prefix("## ") {
            days.push(WhatsNewDay {
                id: id.trim().to_string(),
                lines: Vec::new(),
            });
        } else if let (Some(item), Some(day)) = (line.strip_prefix("- "), days.last_mut()) {
            day.lines.push(item.trim().to_string());
        }
    }
    days.retain(|day| !day.lines.is_empty());
    days.sort_by(|a, b| b.id.cmp(&a.id));
    days
}

fn day_label(id: &str) -> String {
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

/// One day's lines, each after a small dot.
fn day_lines(day: &WhatsNewDay, size: f32, theme: &KinoTheme) -> Div {
    let mut list = div().flex().flex_col().gap(px(6.0));
    for line in &day.lines {
        list = list.child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(8.0))
                .child(
                    div()
                        .mt(px(size * 0.5))
                        .size(px(4.0))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(theme.fg2),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .text_size(px(size))
                        .line_height(px(size * 1.4))
                        .text_color(theme.fg_mid)
                        .child(line.clone()),
                ),
        );
    }
    list
}

/// Whether the whole card fits beside Home's prompt box; a smaller window gets the small
/// "What's new" button instead.
pub fn card_fits(width: f32, height: f32) -> bool {
    width >= 1240.0 && height >= 800.0
}

/// The card on Home: the newest day's lines, "See all" (Settings > General) and "Got it",
/// in the window's bottom right corner; when `compact`, a small "What's new" button (opens
/// Settings > General) with a close mark. It eases in and eases out when closed.
pub fn render_whats_new_card(
    shown: bool,
    compact: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_see_all: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let Some(day) = newest() else {
        return div().into_any_element();
    };
    let theme = *theme;
    let sans = fonts.ui_sans.clone();
    // Each look keeps its own fade and hover state, so crossing the window-size line fades the
    // other look in instead of swapping it under the pointer.
    let card_id = if compact {
        "whats-new-card-compact"
    } else {
        "whats-new-card"
    };
    presence(card_id, shown, move |t| {
        let button = |id: &'static str, label: &'static str, strong: bool| {
            let base = div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .h(px(28.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .rounded(px(7.0))
                .cursor_pointer()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD);
            if strong {
                base.bg(theme.fg0)
                    .text_color(theme.bg0)
                    .hover(|style| style.opacity(0.88))
            } else {
                let wash = theme.fg0.opacity(0.08);
                base.text_color(theme.fg1)
                    .hover(move |style| style.bg(wash))
            }
            .child(label)
        };
        if compact {
            let wash = theme.fg0.opacity(0.08);
            return div()
                .id("whats-new-compact")
                .absolute()
                .bottom(px(20.0 - (1.0 - t) * 6.0))
                .right(px(20.0))
                .opacity(t)
                .h(px(36.0))
                .pl(px(4.0))
                .pr(px(4.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .rounded(px(9.0))
                .bg(theme.bg1)
                .border_1()
                .border_color(theme.line_soft)
                .font_family(sans)
                .occlude()
                .child(button("whats-new-all", "What's new", false).on_click(on_see_all))
                .child(
                    div()
                        .id("whats-new-close")
                        .role(Role::Button)
                        .aria_label("Close What's new")
                        .size(px(28.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .text_size(px(14.0))
                        .text_color(theme.fg2)
                        .hover(move |style| style.bg(wash))
                        .child("\u{00d7}")
                        .on_click(on_close),
                )
                .into_any_element();
        }
        div()
            .id("whats-new")
            .role(Role::Dialog)
            .aria_label("What's new")
            .absolute()
            .bottom(px(20.0 - (1.0 - t) * 6.0))
            .right(px(20.0))
            .w(px(CARD_W))
            .opacity(t)
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .rounded(px(12.0))
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.line_soft)
            .font_family(sans)
            .occlude()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child("What's new"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.fg2)
                            .child(day.label()),
                    ),
            )
            .child(day_lines(day, 12.5, &theme))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(6.0))
                    .child(button("whats-new-all", "See all", false).on_click(on_see_all))
                    .child(button("whats-new-close", "Got it", true).on_click(on_close)),
            )
            .into_any_element()
    })
    .into_any_element()
}

/// Every day, newest first, for Settings > General.
pub fn render_whats_new_list(theme: &KinoTheme) -> Div {
    let mut list = div().w_full().flex().flex_col().gap(px(20.0));
    for day in days() {
        list = list.child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child(day.label()),
                )
                .child(day_lines(day, 13.5, theme)),
        );
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The longest line, so each fits on one line of the card.
    const LINE_MAX: usize = 54;

    #[test]
    fn the_file_reads_as_short_lines_newest_first() {
        let days = days();
        assert!(!days.is_empty());
        for pair in days.windows(2) {
            assert!(pair[0].id > pair[1].id, "newest first, each day once");
        }
        for day in days {
            assert_eq!(day.id.len(), 10, "{} is YYYY-MM-DD", day.id);
            assert!(!day.label().contains('-'), "{} reads as a date", day.id);
            for line in &day.lines {
                assert!(
                    line.chars().count() <= LINE_MAX,
                    "too long for the card: {line}"
                );
            }
        }
        let made = parse("## 2026-01-02\n- b\n## 2026-03-04\n- a\n## 2026-05-06\n");
        assert_eq!(made.len(), 2, "a day with no lines is left out");
        assert_eq!(made[0].label(), "March 4");
    }

    #[test]
    fn the_card_shows_once_per_new_day_and_not_on_a_first_launch() {
        let newest = newest().expect("a day").id.clone();
        assert!(!card_due(Some(&newest), true), "already seen");
        assert!(card_due(Some("2000-01-01"), true), "a newer day");
        assert!(card_due(None, true), "updated from before the card existed");
        assert!(!card_due(None, false), "a first launch with no videos");
    }
}
