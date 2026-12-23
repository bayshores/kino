//! What stands over and under the film while it plays large, is saved and was saved: the play bar,
//! the pictures that light up, and the words of a finished film. `shell_film.rs` says when.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, Bounds, Corners, Div, FontWeight, Hsla, MouseButton, Pixels, canvas, div, point,
    prelude::*, px, size,
};

use crate::cinema::{self, ButtonSize, SlabTone};
use crate::lettering::{Ink, Word, render_word, word_height};
use crate::motion::lerp;
use crate::stage::{FILM_SIDE, StageEvent, StageEventHandler, play_button};
use crate::state::{
    ActiveRender, AppState, ReactionKind, RenderDoneCard, format_short_time, render_folder,
};
use crate::theme::{KinoTheme, ThemeMode, hexa};

/// "0:24.70": minutes, seconds and hundredths.
pub fn clock(secs: f64) -> String {
    // A hair more, so 24.7 is not shown as 24.69.
    let hundredths = (secs.max(0.0) * 100.0 + 1e-4).floor() as u64;
    format!(
        "{}:{:02}.{:02}",
        hundredths / 6000,
        hundredths / 100 % 60,
        hundredths % 100
    )
}

/// The time now and the film's length in full ink ("0:24.70 / 0:46"). Its room fits the longest
/// time, so nothing beside it moves while it ticks.
pub fn time_words(now: f64, length: f64, theme: &KinoTheme) -> gpui::Stateful<Div> {
    let size = 21.0;
    // What the digits take in this narrow face: 0.56 em each, a colon or dot 0.27 em.
    let room: f32 = clock(length)
        .chars()
        .map(|c| if c.is_ascii_digit() { 0.56 } else { 0.27 })
        .sum();
    div()
        .flex_shrink_0()
        .flex()
        .gap(px(6.0))
        .whitespace_nowrap()
        .text_size(px(size))
        .font_weight(FontWeight::MEDIUM)
        .text_color(cinema::ink(theme))
        .id("film-time")
        .role(gpui::Role::Label)
        .aria_value(format!(
            "{} of {}",
            clock(now.min(length)),
            format_short_time(length)
        ))
        .child(div().min_w(px(room * size)).child(clock(now.min(length))))
        .child(format!("/ {}", format_short_time(length)))
}

/// The whole film as one block per shot.
#[derive(Clone)]
pub struct FilmBlocks {
    /// Start and end of each shot, as shares of the film.
    pub shots: Rc<[(f32, f32)]>,
    /// The playhead, as a share of the film.
    pub at: f32,
    /// The part the timeline shows.
    pub window: Option<(f32, f32)>,
    /// Moments the person marked good or bad, and locked beats.
    pub marks: Rc<[(f32, Hsla)]>,
}

impl FilmBlocks {
    pub fn of(state: &AppState, theme: &KinoTheme) -> Self {
        let length = state.project.duration_secs.max(0.1);
        let share = |secs: f64| (secs / length).clamp(0.0, 1.0) as f32;
        let mut shots: Vec<(f32, f32)> = (state.shot_spans().into_iter())
            .map(|(from, to)| (share(from), share(to)))
            .filter(|(from, to)| to > from)
            .collect();
        if shots.is_empty() {
            shots.push((0.0, 1.0));
        }
        let scene = state
            .scenes
            .get(state.active_scene_index)
            .map(|scene| scene.id.as_str());
        let reactions = state
            .reactions
            .iter()
            .filter(|mark| mark.scene_id.is_empty() || Some(mark.scene_id.as_str()) == scene)
            .rev()
            .take(24)
            .map(|mark| {
                let good = matches!(mark.kind, ReactionKind::Good);
                (
                    share(mark.time_secs),
                    if good { theme.ok } else { theme.err },
                )
            });
        let locked = state.locked_beats.iter().take(24);
        let marks = locked
            .map(|secs| (share(*secs), theme.ok))
            .chain(reactions)
            .collect();
        Self {
            shots: shots.into(),
            at: share(state.playhead_secs),
            window: None,
            marks,
        }
    }
}

type Seek = Rc<dyn Fn(f64, &mut gpui::Window, &mut App)>;

/// The film as a row of blocks that a click or a drag moves the playhead on. The played part is
/// light. It fills its parent's width and is `height` high.
pub fn film_strip(
    id: &'static str,
    blocks: FilmBlocks,
    height: f32,
    theme: &KinoTheme,
    seek: Seek,
) -> gpui::Stateful<Div> {
    let place: Rc<Cell<Bounds<Pixels>>> = Rc::default();
    let share_at = {
        let place = place.clone();
        move |x: Pixels| {
            let bounds = place.get();
            f64::from(((x - bounds.origin.x) / bounds.size.width.max(px(1.0))).clamp(0.0, 1.0))
        }
    };
    let step = seek.clone();
    let (down, drag) = ((share_at.clone(), seek.clone()), (share_at, seek));
    let white = cinema::ink(theme);
    let at = f64::from(blocks.at);
    let bar = crate::reach::slider(
        div().id(id),
        "Move through the film",
        format!("{:.0}%", at * 100.0),
        move |up, window, cx| {
            let by = if up { 0.02 } else { -0.02 };
            step((at + by).clamp(0.0, 1.0), window, cx);
        },
    );
    bar.w_full()
        .h(px(height))
        .flex_shrink_0()
        // reach: allow (a slider)
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            cx.stop_propagation();
            (down.1)(down.0(event.position.x), window, cx);
        })
        .on_mouse_move(move |event, window, cx| {
            if event.dragging() {
                (drag.1)(drag.0(event.position.x), window, cx);
            }
        })
        .child(
            canvas(
                move |bounds, _, _| place.set(bounds),
                move |bounds, (), window, _| paint_blocks(&blocks, bounds, white, window),
            )
            .size_full(),
        )
}

fn paint_blocks(
    blocks: &FilmBlocks,
    bounds: Bounds<Pixels>,
    white: Hsla,
    window: &mut gpui::Window,
) {
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let part = |x: f32, y: f32, pw: f32, ph: f32| {
        Bounds::new(
            point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
            size(px(pw.max(0.0)), px(ph)),
        )
    };
    let radius = (h * 0.13).clamp(2.0, 4.0);
    let gap = if blocks.shots.len() as f32 * 8.0 > w {
        1.0
    } else {
        2.0
    };
    let at = blocks.at * w;
    for &(from, to) in blocks.shots.iter() {
        let (x0, x1) = (from * w, (to * w - gap).max(from * w + 1.0));
        let here = blocks.at >= from && blocks.at < to;
        let rest = match (here, blocks.window.is_some()) {
            (true, true) => 0.62,
            (true, false) => 0.26,
            _ => 0.18,
        };
        let block = part(x0, 0.0, x1 - x0, h);
        window.paint_quad(
            gpui::fill(block, white.opacity(rest)).corner_radii(Corners::all(px(radius))),
        );
        if at > x0 && blocks.window.is_none() {
            // The played part of the shot at the playhead ends at the needle.
            let played = part(x0, 0.0, x1.min(at) - x0, h);
            let mut corners = Corners::all(px(radius));
            if at < x1 {
                corners.top_right = px(0.0);
                corners.bottom_right = px(0.0);
            }
            window.paint_quad(gpui::fill(played, white.opacity(0.5)).corner_radii(corners));
        }
    }
    for &(share, color) in blocks.marks.iter() {
        let x = (share * w - 1.5).clamp(0.0, (w - 3.0).max(0.0));
        window.paint_quad(gpui::fill(part(x, h * 0.25, 3.0, h * 0.5), color));
    }
    if let Some((from, to)) = blocks.window.filter(|(from, to)| to - from < 0.999) {
        let shown = part(from * w, -2.0, (to - from) * w, h + 4.0);
        window.paint_quad(gpui::quad(
            shown,
            Corners::all(px(5.0)),
            white.opacity(0.07),
            px(1.5),
            white,
            gpui::BorderStyle::Solid,
        ));
    }
    let needle = part((at - 1.0).clamp(0.0, w - 2.0), -6.0, 2.0, h + 12.0);
    if blocks.window.is_none() {
        window.paint_quad(gpui::fill(needle, white));
    }
}

// ---- Playing ------------------------------------------------------------------------------------

/// What the play bar shows; kept while it fades out.
#[derive(Clone)]
pub struct BarParts {
    playing: bool,
    now: f64,
    length: f64,
    blocks: FilmBlocks,
}

impl BarParts {
    pub fn of(state: &AppState) -> Self {
        Self {
            playing: state.playing,
            now: state.playhead_secs,
            length: state.project.duration_secs,
            // Over footage everything is light on dark, in both themes.
            blocks: FilmBlocks::of(state, &over_film()),
        }
    }
}

fn over_film() -> KinoTheme {
    KinoTheme::for_mode(ThemeMode::Dark, false)
}

/// The one bar over a grown film: Pause, the time, the film as blocks, and the way back.
pub fn play_bar(
    parts: BarParts,
    _theme: &KinoTheme,
    (w, h): (f32, f32),
    t: f32,
    on_event: &StageEventHandler,
) -> impl IntoElement + use<> {
    let theme = over_film();
    // Lower in a low window, so it stays under the film.
    let bar_h = (h * 0.079).clamp(54.0, 74.0);
    let foot = (h * 0.0255).clamp(10.0, 24.0);
    let bar_w = (w - 32.0).min(964.0);
    let (seek, back) = (on_event.clone(), on_event.clone());
    div()
        .absolute()
        .left(px((w - bar_w) * 0.5))
        .bottom(px(foot - 8.0 * (1.0 - t)))
        .w(px(bar_w))
        .h(px(bar_h))
        .px(px(16.0))
        .opacity(t)
        .rounded(px(18.0))
        .bg(hexa(0x000000a6))
        .flex()
        .items_center()
        .gap(px(18.0))
        // The pointer over the bar is not over the film.
        .occlude()
        .child(play_button(
            "film-play",
            parts.playing,
            &theme,
            Some(on_event),
        ))
        .child(time_words(parts.now, parts.length, &theme))
        .child(div().flex_1().min_w(px(36.0)).px(px(8.0)).child(film_strip(
            "film-strip",
            parts.blocks,
            34.0,
            &theme,
            Rc::new(move |share, _, _| seek(StageEvent::SeekFraction(share))),
        )))
        .child(
            cinema::button("film-timeline", "Timeline", &theme)
                .spoken("Back to the timeline")
                .on_click(move |_, _, _| back(StageEvent::LeaveFilm)),
        )
}

// ---- Saving -------------------------------------------------------------------------------------

const GRID_GAP: f32 = 4.0;
const GRID_TOP: f32 = 94.0;
const GRID_FOOT: f32 = 52.0;

/// How many pictures stand side by side: fewer where the room is narrow, so each stays readable.
fn grid_cols(w: f32) -> usize {
    match w {
        w if w >= 900.0 => 9,
        w if w >= 640.0 => 7,
        _ => 5,
    }
}

/// How many rows of pictures fit under the words, and how wide and high each is.
fn grid_rows(w: f32, h: f32, aspect: f32) -> (usize, f32, f32) {
    let cols = grid_cols(w);
    let cell_w = (w - 2.0 * FILM_SIDE - GRID_GAP * (cols as f32 - 1.0)).max(90.0) / cols as f32;
    let room = (h - GRID_TOP - GRID_FOOT).max(24.0);
    // A tall film's pictures are cropped, or two of them would fill the room.
    let cell_h = (cell_w / aspect.max(1.4)).min(room);
    let rows = ((room + GRID_GAP) / (cell_h + GRID_GAP)).floor() as usize;
    let rows = rows.clamp(1, 48 / cols);
    (rows, cell_w, cell_h)
}

/// The film's own pictures, dark until the part they stand for is saved.
pub fn saving_screen(
    render: &ActiveRender,
    share: f32,
    aspect: f32,
    theme: &KinoTheme,
    (w, h): (f32, f32),
    t: f32,
    on_event: &StageEventHandler,
) -> impl IntoElement + use<> {
    let ink = cinema::ink(theme);
    let (rows, cell_w, cell_h) = grid_rows(w, h, aspect);
    let cols = grid_cols(w);
    let count = rows * cols;
    // What is not saved yet: a dark tile on the dark light, a pale one on the pale light.
    let (rest, faint) = if theme.mode.is_dark() {
        (hexa(0x00000052), 0.2)
    } else {
        (hexa(0xffffff8c), 0.34)
    };
    let done = share.clamp(0.0, 1.0) * count as f32;
    let radius = 5.0;
    let light = theme.ok;
    let mut grid = div().flex().flex_col().gap(px(GRID_GAP));
    let mut pictures = crate::shot_pictures::film_strip(count).into_iter();
    for row in 0..rows {
        let mut line = div().flex().gap(px(GRID_GAP));
        for col in 0..cols {
            let index = row * cols + col;
            let lit = (done - index as f32).clamp(0.0, 1.0);
            let now = lit < 1.0 && done >= index as f32 && done > 0.0;
            let picture = pictures.next().flatten();
            line = line.child(
                div()
                    .relative()
                    .w(px(cell_w))
                    .h(px(cell_h))
                    .flex_shrink_0()
                    .rounded(px(radius))
                    .bg(rest)
                    .child(crate::motion::presence_keep(
                        ("saving-picture", index),
                        picture,
                        move |picture, shown| {
                            crate::timeline_paint::cover_picture(picture, radius)
                                .absolute()
                                .inset_0()
                                .opacity(shown * lerp(faint, 1.0, lit))
                        },
                    ))
                    .child(crate::motion::tween_on(
                        ("saving-now", index),
                        now,
                        move |t| {
                            div()
                                .absolute()
                                .inset(px(-2.0))
                                .rounded(px(radius + 2.0))
                                .border_2()
                                .border_color(light.opacity(t))
                        },
                    )),
            );
        }
        grid = grid.child(line);
    }
    let file = {
        let name = std::path::Path::new(&render.path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let folder = render_folder(&render.path).map(|folder| format!("in {folder}"));
        [Some(name.to_string()), folder]
            .into_iter()
            .flatten()
            .filter(|words| !words.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let stop = on_event.clone();
    div()
        .absolute()
        .left_0()
        .bottom_0()
        .w(px(w))
        .h(px(h))
        .px(px(FILM_SIDE))
        .opacity(t)
        .occlude()
        .text_color(ink)
        .child(
            div()
                .h(px(GRID_TOP))
                .pt(px(10.0))
                .flex()
                .items_start()
                .justify_between()
                .child(
                    div()
                        .child(
                            div()
                                .text_size(px(28.0))
                                .line_height(px(34.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(crate::reach::says("Saving the film")),
                        )
                        .child(div().text_size(px(19.0)).line_height(px(28.0)).child(
                            crate::reach::words("film-saving-words", render.progress_words()),
                        )),
                )
                .child(
                    cinema::button("film-stop-saving", "Stop saving", theme)
                        .size(ButtonSize::Medium)
                        .on_click(move |_, _, _| stop(StageEvent::CancelRender)),
                ),
        )
        .child(grid)
        .child(
            div()
                .pt(px(16.0))
                .text_size(px(16.0))
                .line_height(px(22.0))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(file),
        )
}

// ---- Saved --------------------------------------------------------------------------------------

/// The words and buttons under a film that was just saved and plays.
pub fn saved_screen(
    card: &RenderDoneCard,
    title: &str,
    playing: bool,
    theme: &KinoTheme,
    (w, h): (f32, f32),
    t: f32,
    on_event: &StageEventHandler,
) -> impl IntoElement + use<> {
    let ink = cinema::ink(theme);
    let small = w < 1000.0 || h < 800.0;
    let side = if small { 20.0 } else { 60.0 };
    let word_w = if small { 240.0 } else { 394.0 };
    // The buttons get the whole width where they would wrap beside the lettering.
    let stacked = w < 1240.0;
    let letters = if theme.mode.is_dark() {
        Ink::done()
    } else {
        Ink::done().on_light()
    };
    let event = |event: StageEvent| {
        let on_event = on_event.clone();
        move |_: &gpui::ClickEvent, _: &mut gpui::Window, _: &mut App| on_event(event.clone())
    };
    let buttons = div()
        .flex()
        .flex_wrap()
        .gap(px(10.0))
        .child(
            cinema::button("film-play-again", "Play it", theme)
                .size(ButtonSize::Large)
                .glow(theme.ok)
                // The film plays by itself first; the button lights up once it has ended.
                .lit(if playing { 0.35 } else { 0.9 })
                .on_click(event(StageEvent::PlayFromStart)),
        )
        .child(
            cinema::button("film-show-in-finder", "Show in Finder", theme)
                .size(ButtonSize::Large)
                .on_click(event(StageEvent::RevealDoneRender)),
        )
        .child(
            cinema::button("film-share", "Make a share link", theme)
                .size(ButtonSize::Large)
                .on_click(event(StageEvent::OpenShare)),
        )
        .child(div().flex_1())
        .child(
            cinema::button("film-keep-editing", "Keep editing", theme)
                .size(ButtonSize::Large)
                .on_click(event(StageEvent::LeaveFilm)),
        );
    let (beside, under) = if stacked {
        (None, Some(buttons.pt(px(20.0))))
    } else {
        (Some(buttons), None)
    };
    let words = div()
        .flex()
        .map(|row| {
            if stacked {
                row.items_center()
            } else {
                row.items_end()
            }
        })
        .gap(px(if small { 24.0 } else { 53.0 }))
        .child(
            div()
                .w(px(word_w))
                .h(px(word_height(Word::WatchThis, word_w)))
                .flex_shrink_0()
                .child(render_word(
                    "film-watch-this",
                    Word::WatchThis,
                    word_w,
                    letters,
                    1.0,
                )),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .when(!stacked, |words| words.pb(px(14.0)))
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(34.0))
                        .line_height(px(42.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(crate::reach::says(title.to_string())),
                )
                .child(
                    div()
                        .when(!stacked, |facts| facts.pb(px(22.0)))
                        .text_size(px(19.0))
                        .line_height(px(30.0))
                        .child(crate::reach::says(card.facts())),
                )
                .children(beside),
        );
    div()
        .absolute()
        .left_0()
        .bottom(px((h * 0.075).min(70.0)))
        .w(px(w))
        .px(px(side))
        .opacity(t)
        .text_color(ink)
        .child(words)
        .children(under)
}

/// A slab for a group of quiet buttons.
pub fn button_group(theme: &KinoTheme) -> Div {
    cinema::slab(SlabTone::Shade, theme)
        .rounded(px(22.0))
        .flex()
        .flex_shrink_0()
        .items_center()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_reads_minutes_seconds_and_hundredths() {
        assert_eq!(clock(24.7), "0:24.70");
        assert_eq!(clock(6.2), "0:06.20");
        assert_eq!(clock(61.999), "1:01.99");
    }

    #[test]
    fn the_saving_grid_fills_its_room_and_never_overflows() {
        let (rows, cell_w, cell_h) = grid_rows(1120.0, 300.0, 16.0 / 9.0);
        assert_eq!(rows, 2);
        assert!((cell_w - 117.0).abs() < 2.0 && (cell_h - 66.0).abs() < 2.0);
        let (rows, _, cell_h) = grid_rows(400.0, 200.0, 9.0 / 16.0);
        assert!(rows as f32 * (cell_h + 4.0) <= 200.0);
    }
}
