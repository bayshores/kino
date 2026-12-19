//! The tiles on the Settings page. Each one shows a setting as it is and changes it in place;
//! `settings.rs` draws the tile around it and opens its panel on a click.

use std::cell::Cell;
use std::f32::consts::PI;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, ElementId, FontWeight, Hsla, MouseButton, ObjectFit, Pixels,
    SharedString, Window, canvas, div, img, linear_color_stop, linear_gradient, prelude::*, px,
};
use kino_agent::connections::AgentLink;
use kino_agent::setup::SingleClient;

use crate::motion::{
    MotionSpec, hover_tween, key_fade, loop_canvas, mix, slide_probe, sliding_thumb, text_swap,
    tween, tween_on,
};
use crate::new_video::load_stage_theme_assets_by_id;
use crate::settings::{
    PerfPreset, Rect, SettingsEvent, TILE_PAD, TILE_RADIUS, Tile, TileBody, TileFill, format_bytes,
    sapphire_switch, send,
};
use crate::settings_icons::{AgentLogo, Icon, agent_logo_badge, icon, icon_turned};
use crate::state::{
    AppState, NotifyState, STAGE_THEMES, SettingsSection, StageBackgroundMode, StageMotionMode,
};
use crate::theme::{BundledFonts, KinoTheme, ThemePreference, hex};

/// A click handler kept in a box, so two kinds can share one variable.
type ClickHandler = dyn Fn(&gpui::ClickEvent, &mut Window, &mut App);

/// The badge row's height plus the gap under it.
const HEAD_H: f32 = 36.0 + 14.0;

/// How much room a tile's main area has.
fn main_size(rect: Rect) -> (f32, f32) {
    (
        (rect.w - 2.0 * TILE_PAD).max(0.0),
        (rect.h - 2.0 * TILE_PAD - HEAD_H).max(0.0),
    )
}

fn sid(text: String) -> ElementId {
    ElementId::Name(SharedString::from(text))
}

fn badge_icon(kind: Icon) -> Option<Box<dyn FnOnce(Hsla) -> AnyElement>> {
    Some(Box::new(move |ink| {
        icon(kind, 18.0, ink).into_any_element()
    }))
}

/// Draws `tile`'s content.
pub(crate) fn tile_body<F>(
    tile: Tile,
    rect: Rect,
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> TileBody
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    match tile {
        Tile::Theme => theme_tile(rect, state, theme, fonts, on_event),
        Tile::Home => home_tile(rect, state, theme, fonts, on_event),
        Tile::Dark => dark_tile(rect, state, theme, fonts, on_event),
        Tile::Agents => agents_tile(rect, state, theme, on_event),
        Tile::Video => video_tile(rect, state, theme, fonts, on_event),
        Tile::Stops => stops_tile(state, theme, on_event),
        Tile::Alerts => alerts_tile(state, theme, fonts, on_event),
        Tile::Performance => performance_tile(state, theme, on_event),
        Tile::Storage => storage_tile(rect, state, theme, fonts, on_event),
        Tile::Updates => updates_tile(state, theme, fonts, on_event),
        Tile::Shortcuts => shortcuts_tile(theme, fonts, on_event),
    }
}

/// A big number or word, in the display face.
fn big(text: impl Into<SharedString>, size: f32, fonts: &BundledFonts) -> gpui::Div {
    div()
        .font_family(fonts.display.clone())
        .text_size(px(size))
        .font_weight(FontWeight::BOLD)
        .line_height(px(size * 1.05))
        .whitespace_nowrap()
        .child(text.into())
}

/// A small round switch for colored tiles, where the glass switch would clash.
fn mini_switch(id: &str, on: bool, track_on: Hsla, track_off: Hsla, knob: Hsla) -> AnyElement {
    let id = id.to_string();
    tween_on(sid(format!("{id}-slide")), on, move |t| {
        div()
            .id(sid(id))
            .w(px(36.0))
            .h(px(20.0))
            .flex_shrink_0()
            .rounded(px(999.0))
            .bg(mix(track_off, track_on, t))
            .relative()
            .cursor_pointer()
            .child(
                div()
                    .absolute()
                    .top(px(2.0))
                    .left(px(2.0 + 16.0 * t))
                    .size(px(16.0))
                    .rounded(px(999.0))
                    .bg(knob)
                    .shadow(vec![gpui::BoxShadow {
                        color: hex(0x000000).opacity(0.25),
                        offset: gpui::point(px(0.0), px(1.0)),
                        blur_radius: px(3.0),
                        spread_radius: px(0.0),
                        inset: false,
                    }]),
            )
    })
    .duration(MotionSpec::SWITCH_SLIDE + Duration::from_millis(40))
    .into_any_element()
}

/// A ring that fades in around a picked thing. Its parent must be relative.
fn ring(id: String, on: bool, radius: f32, color: Hsla) -> AnyElement {
    tween_on(sid(id), on, move |t| {
        div()
            .absolute()
            .inset_0()
            .rounded(px(radius))
            .border_2()
            .border_color(color.opacity(color.a * t))
    })
    .into_any_element()
}

// ============================================================================
// Theme
// ============================================================================

fn theme_tile<F>(
    rect: Rect,
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> TileBody
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    crate::ui_rules::claim_control(crate::ui_rules::ControlRole::ThemePicker, "theme-tile");
    let dark = theme.mode.is_dark();
    let follow = state.settings.theme_preference == ThemePreference::System;
    let (_, main_h) = main_size(rect);

    let card = |mode_dark: bool| {
        let key = if mode_dark { "dark" } else { "light" };
        let (paper, ink, edge) = if mode_dark {
            (hex(0x0d1017), hex(0xf3f5f9), hex(0x262c39))
        } else {
            (hex(0xf7f8fb), hex(0x10141c), hex(0xd3d8e1))
        };
        let picked = dark == mode_dark;
        let ring_color = if dark { theme.yellow } else { theme.accent };
        let pref = if mode_dark {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        };
        let on_pick = send(on_event, SettingsEvent::SetThemePreference(pref));
        let fonts = fonts.clone();
        div().flex_1().min_w(px(0.0)).h_full().child(hover_tween(
            sid(format!("settings-theme-card-{key}")),
            move |h| {
                let mark = if mode_dark { Icon::Moon } else { Icon::Sun };
                div()
                    .id(sid(format!("settings-theme-{key}")))
                    .size_full()
                    .relative()
                    .rounded(px(10.0))
                    .bg(paper)
                    .border_1()
                    .border_color(mix(edge, ink.opacity(0.45), h))
                    .cursor_pointer()
                    .on_click(on_pick)
                    .p(px(12.0))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .text_color(ink)
                    // The sun turns and the moon tips a little under the pointer.
                    .child(icon_turned(mark, 18.0, ink, h * 0.125))
                    .child(
                        div()
                            .font_family(fonts.display.clone())
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if mode_dark { "Dark" } else { "Light" }),
                    )
                    .child(ring(
                        format!("settings-theme-ring-{key}"),
                        picked,
                        10.0,
                        ring_color,
                    ))
            },
        ))
    };

    let follow_next = if follow {
        if dark {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        }
    } else {
        ThemePreference::System
    };
    let follow_row = div()
        .w_full()
        .h(px(24.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg_mid)
                .child("Match Mac"),
        )
        .child(
            sapphire_switch(
                "settings-theme-follow",
                follow,
                state.settings.reduce_motion,
                theme,
            )
            .on_click(send(
                on_event,
                SettingsEvent::SetThemePreference(follow_next),
            )),
        );

    TileBody {
        fill: TileFill::Plain,
        badge: Some(Box::new(move |ink| {
            tween_on("settings-theme-badge", dark, move |t| {
                div()
                    .relative()
                    .size(px(18.0))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .opacity(t)
                            .child(icon(Icon::Moon, 18.0, ink)),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .opacity(1.0 - t)
                            .child(icon_turned(Icon::Sun, 18.0, ink, t * 0.25)),
                    )
            })
            .duration(Duration::from_millis(320))
            .into_any_element()
        })),
        corner: None,
        main: div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .w_full()
                    .h(px((main_h - 34.0).max(40.0)))
                    .flex()
                    .flex_row()
                    .gap(px(10.0))
                    .child(card(true))
                    .child(card(false)),
            )
            .child(follow_row)
            .into_any_element(),
    }
}

// ============================================================================
// Home
// ============================================================================

/// The background Home shows now.
fn shown_background(state: &AppState) -> String {
    let s = &state.settings;
    if s.stage_mode == StageBackgroundMode::Pinned {
        s.pinned_stage_id.clone()
    } else {
        s.stage_theme_id.clone()
    }
}

/// The backgrounds that can be picked, built-in first.
fn background_ids(state: &AppState) -> Vec<String> {
    let s = &state.settings;
    let mut ids: Vec<String> = STAGE_THEMES
        .iter()
        .filter(|meta| {
            !meta.easter_egg || (s.easter_eggs && s.unlocked_stages.iter().any(|u| u == meta.id))
        })
        .map(|meta| meta.id.to_string())
        .collect();
    for pack in &s.installed_stage_packs {
        if !ids.contains(&pack.id) {
            ids.push(pack.id.clone());
        }
    }
    ids
}

/// A background picture filling its parent, with the dark layer and a shade at the bottom so
/// white words stay readable.
fn home_picture(id: &str, scrim_pct: u8, theme: &KinoTheme) -> gpui::Div {
    let mut layer = div()
        .absolute()
        .inset_0()
        .rounded(px(TILE_RADIUS))
        .bg(hex(0x0b0e14));
    if let Some(poster) = load_stage_theme_assets_by_id(id).poster {
        layer = layer.child(
            img(poster)
                .absolute()
                .inset_0()
                .size_full()
                .rounded(px(TILE_RADIUS))
                .object_fit(ObjectFit::Cover),
        );
    }
    layer
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(TILE_RADIUS))
                .bg(theme.scrim_color(scrim_pct)),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(TILE_RADIUS))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(hex(0x000000).opacity(0.28), 0.0),
                    linear_color_stop(hex(0x000000).opacity(0.0), 0.4),
                )),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(TILE_RADIUS))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(hex(0x000000).opacity(0.0), 0.45),
                    linear_color_stop(hex(0x000000).opacity(0.62), 1.0),
                )),
        )
}

/// A pill over a picture (white on smoke) or on a plain tile, with fixed width so changing
/// words never move it.
fn tile_pill(
    id: String,
    width: f32,
    on_picture: bool,
    theme: &KinoTheme,
    content: impl FnOnce(Hsla) -> AnyElement + 'static,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let theme = *theme;
    hover_tween(sid(format!("{id}-hover")), move |h| {
        let (bg, rim, ink) = if on_picture {
            (
                hex(0x000000).opacity(0.36 + 0.2 * h),
                hex(0xffffff).opacity(0.16 + 0.18 * h),
                hex(0xffffff),
            )
        } else {
            (
                mix(theme.bg2, mix(theme.bg2, theme.fg0, 0.1), h),
                theme.line_soft,
                theme.fg0,
            )
        };
        div()
            .id(sid(id))
            .w(px(width))
            .h(px(28.0))
            .flex_shrink_0()
            .rounded(px(999.0))
            .bg(bg)
            .border_1()
            .border_color(rim)
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink)
            .cursor_pointer()
            .on_click(on_click)
            .child(content(ink))
    })
    .into_any_element()
}

/// A small button on a plain tile, with a fixed width.
fn tile_button(
    id: &str,
    label: &'static str,
    width: f32,
    theme: &KinoTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    tile_pill(
        id.to_string(),
        width,
        false,
        theme,
        move |_| div().child(label).into_any_element(),
        on_click,
    )
}

fn home_tile<F>(
    rect: Rect,
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> TileBody
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let plain = s.stage_mode == StageBackgroundMode::Plain;
    let shown = shown_background(state);
    let scrim_pct = s.scrim_pct.min(70);
    let picture_theme = *theme;

    // A new background cross-fades over the old one.
    let fill = if plain {
        TileFill::Plain
    } else {
        TileFill::Picture(
            key_fade(
                "settings-home-picture",
                shown.clone(),
                move |prev, key, t| {
                    let mut stack = div().absolute().inset_0();
                    if let Some(prev) = prev.filter(|_| t < 1.0) {
                        stack = stack.child(home_picture(&prev, scrim_pct, &picture_theme));
                    }
                    stack.child(div().absolute().inset_0().opacity(t).child(home_picture(
                        &key,
                        scrim_pct,
                        &picture_theme,
                    )))
                },
            )
            .into_any_element(),
        )
    };

    // Moving or still, and how Home picks its background.
    let still = s.stage_motion == StageMotionMode::Still;
    let next_motion = if still {
        StageMotionMode::Ambient
    } else {
        StageMotionMode::Still
    };
    let (mode_word, next_mode) = match s.stage_mode {
        StageBackgroundMode::Rotate => ("Each visit", StageBackgroundMode::Pinned),
        StageBackgroundMode::Pinned => ("Keep one", StageBackgroundMode::Plain),
        StageBackgroundMode::Plain => ("Plain", StageBackgroundMode::Rotate),
    };
    let mut corner = div().flex().flex_row().gap(px(6.0));
    if !plain {
        corner = corner.child(tile_pill(
            "settings-home-motion".into(),
            82.0,
            true,
            theme,
            move |ink| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        tween_on("settings-home-motion-mark", still, move |t| {
                            icon_turned(Icon::Motion, 13.0, ink, t)
                        })
                        .duration(Duration::from_millis(260)),
                    )
                    .child(text_swap(
                        "settings-home-motion-word",
                        if still { "Still" } else { "Moving" },
                    ))
                    .into_any_element()
            },
            send(on_event, SettingsEvent::SetStageMotion(next_motion)),
        ));
    }
    corner = corner.child(tile_pill(
        "settings-home-mode".into(),
        88.0,
        !plain,
        theme,
        move |_| text_swap("settings-home-mode-word", mode_word).into_any_element(),
        send(on_event, SettingsEvent::SetStageMode(next_mode)),
    ));

    // Thumbnails of the backgrounds that fit, always including the one shown.
    let (main_w, _) = main_size(rect);
    let fit = (((main_w + 6.0) / (44.0 + 6.0)).floor() as usize).max(1);
    let mut ids = background_ids(state);
    ids.truncate(fit);
    if !plain && !ids.contains(&shown) && !ids.is_empty() {
        let last = ids.len() - 1;
        ids[last] = shown.clone();
    }
    let mut strip = div().w_full().h(px(34.0)).flex().flex_row().gap(px(6.0));
    for id in ids {
        let in_use = !plain && id == shown;
        let poster = load_stage_theme_assets_by_id(&id).poster;
        let on_pick = send(on_event, SettingsEvent::PickBackground(id.clone()));
        let selector = format!("background-{id}");
        let name = STAGE_THEMES
            .iter()
            .find(|meta| meta.id == id)
            .map(|meta| meta.name.to_string())
            .unwrap_or_else(|| id.clone());
        strip = strip.child(div().flex_1().min_w(px(0.0)).h_full().child(hover_tween(
            sid(format!("settings-home-thumb-{id}")),
            move |h| {
                let ring_id = format!("settings-home-ring-{id}");
                let dim_id = format!("settings-home-dim-{id}");
                let mut thumb = div()
                    .id(sid(selector.clone()))
                    .debug_selector(move || selector)
                    .role(gpui::Role::Button)
                    .aria_label(SharedString::from(name))
                    .size_full()
                    .relative()
                    .rounded(px(7.0))
                    .bg(hex(0x0b0e14))
                    .cursor_pointer()
                    .on_click(on_pick);
                if let Some(poster) = poster {
                    thumb = thumb.child(
                        img(poster)
                            .absolute()
                            .inset_0()
                            .size_full()
                            .rounded(px(7.0))
                            .object_fit(ObjectFit::Cover),
                    );
                }
                // Backgrounds not in use sit a little darker and light up under the pointer.
                thumb
                    .child(tween_on(sid(dim_id), in_use, move |u| {
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(px(7.0))
                            .bg(hex(0x000000).opacity(0.42 * (1.0 - u.max(h))))
                    }))
                    .child(ring(ring_id, in_use, 7.0, hex(0xffffff)))
            },
        )));
    }

    let name = if plain {
        "Plain".to_string()
    } else {
        load_stage_theme_assets_by_id(&shown).name
    };
    let ink = if plain { theme.fg0 } else { hex(0xffffff) };

    TileBody {
        fill,
        badge: badge_icon(Icon::Palette),
        corner: Some(corner.into_any_element()),
        main: div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .gap(px(10.0))
            .child(
                div()
                    .text_color(ink)
                    .child(text_swap("settings-home-name", name).into_any_element())
                    .font_family(fonts.display.clone())
                    .text_size(px(20.0))
                    .font_weight(FontWeight::BOLD),
            )
            .child(strip)
            .into_any_element(),
    }
}

// ============================================================================
// Dark layer
// ============================================================================

/// The dark layer drag, so other drags in the window are left alone.
struct ScrimDrag;

thread_local! {
    /// Scroll wheel movement not yet turned into whole percent steps.
    static SCROLL_REST: Cell<f32> = const { Cell::new(0.0) };
}

/// Percent for a pointer at `y` over a well with `bounds`: the bottom is 0, the top 70.
fn scrim_for_pointer(bounds: Bounds<Pixels>, y: Pixels) -> u8 {
    let top = f32::from(bounds.origin.y);
    let h = f32::from(bounds.size.height).max(1.0);
    let frac = 1.0 - ((f32::from(y) - top) / h);
    (frac * 70.0).round().clamp(0.0, 70.0) as u8
}

fn dark_tile<F>(
    rect: Rect,
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> TileBody
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let pct = s.scrim_pct.min(70);
    let default_pct = STAGE_THEMES
        .iter()
        .find(|meta| meta.id == shown_background(state))
        .map(|meta| meta.default_scrim_pct)
        .unwrap_or(22);
    let ink = theme.on_yellow;
    let (_, main_h) = main_size(rect);
    let well_h = main_h.max(40.0);

    // Drags and wheel steps between two frames build on each other, not on the drawn value.
    let live = Rc::new(Cell::new(pct));
    let last_bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));

    let set = {
        let on_event = on_event.clone();
        let live = live.clone();
        Rc::new(move |next: u8, window: &mut Window, cx: &mut App| {
            if next != live.get() {
                live.set(next);
                on_event(SettingsEvent::SetScrimPct(next), window, cx);
            }
        })
    };
    let down_set = set.clone();
    let move_set = set.clone();
    let wheel_set = set;
    let down_bounds = last_bounds.clone();
    let paint_bounds = last_bounds;
    let wheel_live = live;

    let well = hover_tween("settings-dark-well-hover", move |h| {
        div()
            .id("settings-dark-well")
            .w(px(46.0))
            .h(px(well_h))
            .flex_shrink_0()
            .relative()
            .rounded(px(12.0))
            .bg(ink.opacity(0.10 + 0.04 * h))
            .cursor_ns_resize()
            .role(gpui::Role::Slider)
            .aria_label(SharedString::from("Dark layer"))
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                cx.stop_propagation();
                if event.click_count >= 2 {
                    down_set(default_pct, window, cx);
                } else if let Some(bounds) = down_bounds.get() {
                    down_set(scrim_for_pointer(bounds, event.position.y), window, cx);
                }
            })
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_drag(ScrimDrag, |_, _, _, cx| cx.new(|_| gpui::Empty))
            .on_drag_move::<ScrimDrag>(move |drag, window, cx| {
                move_set(
                    scrim_for_pointer(drag.bounds, drag.event.position.y),
                    window,
                    cx,
                );
            })
            .on_scroll(move |event, window, cx| {
                cx.stop_propagation();
                let dy = f32::from(event.delta.pixel_delta(px(16.0)).y);
                let rest = SCROLL_REST.with(|r| r.get()) + dy;
                let steps = (rest / 12.0).trunc();
                SCROLL_REST.with(|r| r.set(rest - steps * 12.0));
                if steps != 0.0 {
                    let next = (wheel_live.get() as f32 + steps).clamp(0.0, 70.0) as u8;
                    wheel_set(next, window, cx);
                }
            })
            .child(
                canvas(
                    move |bounds, _, _| paint_bounds.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(
                tween("settings-dark-fill", pct as f32, move |v| {
                    let fill_h = (well_h * v / 70.0).max(0.0);
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(fill_h))
                        .rounded(px(12.0))
                        .bg(ink.opacity(0.86))
                        .flex()
                        .justify_center()
                        // The grip at the top of the fill shows it can be dragged.
                        .child(
                            div()
                                .mt(px(6.0))
                                .w(px(16.0))
                                .h(px(3.0))
                                .rounded(px(2.0))
                                .bg(theme_yellow_on(ink).opacity(0.35 + 0.6 * h)),
                        )
                })
                .duration(Duration::from_millis(120)),
            )
    });

    TileBody {
        fill: TileFill::Yellow,
        badge: badge_icon(Icon::Contrast),
        corner: None,
        main: div()
            .size_full()
            .flex()
            .flex_row()
            .items_end()
            .gap(px(12.0))
            .text_color(ink)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(big(format!("{pct}%"), 40.0, fonts))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .opacity(0.72)
                            .child("Dark layer"),
                    ),
            )
            .child(well)
            .into_any_element(),
    }
}

/// The light mark drawn on the dark fill of the yellow tile.
fn theme_yellow_on(ink: Hsla) -> Hsla {
    if ink.l < 0.5 {
        hex(0xffffff)
    } else {
        hex(0x000000)
    }
}

// ============================================================================
// Agents
// ============================================================================

fn agents_tile<F>(rect: Rect, state: &AppState, theme: &KinoTheme, on_event: &F) -> TileBody
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let theme_copy = *theme;
    let (main_w, _) = main_size(rect);
    // Four across while each card has room for its name, else two by two with the logo beside it.
    let grid = main_w / 4.0 < 118.0;
    let tight = !grid && main_w / 4.0 < 130.0;
    let logo_size = if grid { 30.0 } else { 34.0 };

    let mut cards: Vec<AnyElement> = Vec::new();
    for (logo, client, label) in [
        (AgentLogo::Claude, Some(SingleClient::Claude), "Claude Code"),
        (AgentLogo::Codex, Some(SingleClient::Codex), "Codex"),
        (
            AgentLogo::Antigravity,
            Some(SingleClient::Agy),
            "Antigravity",
        ),
        (AgentLogo::Cursor, None, "Cursor"),
    ] {
        let link = client.and_then(|client| {
            state
                .connections
                .as_ref()
                .and_then(|links| links.agents.iter().find(|(c, _)| *c == client))
                .map(|(_, link)| link)
        });
        let is_default = client.is_some() && s.selected_agent_app.eq_ignore_ascii_case(label);
        let open_panel = SettingsEvent::SelectSection(SettingsSection::Agents);
        let (action, event, connected, missing) = match (client, link) {
            (None, _) => (
                "Add",
                SettingsEvent::OpenMcpInstallLink {
                    app: "Cursor",
                    link: kino_platform::cursor_install_link(kino_platform::own_program()),
                },
                false,
                false,
            ),
            (Some(_), None) => ("Open", open_panel, false, false),
            (Some(_), Some(AgentLink::UpToDate)) if is_default => {
                ("Default", open_panel, true, false)
            }
            (Some(_), Some(AgentLink::UpToDate)) => (
                "Make default",
                SettingsEvent::SelectAgentApp(label.to_string()),
                true,
                false,
            ),
            (Some(client), Some(AgentLink::NotInstalled)) => (
                "Get",
                SettingsEvent::OpenExternalInstall(client.install_url().to_string()),
                false,
                true,
            ),
            (Some(client), Some(AgentLink::NotConnected)) => {
                ("Connect", SettingsEvent::ConnectAgent(client), false, false)
            }
            (Some(client), Some(AgentLink::NeedsUpdate { .. })) => {
                ("Update", SettingsEvent::ConnectAgent(client), false, false)
            }
            (Some(_), Some(AgentLink::Blocked(_))) => ("Fix", open_panel, false, false),
        };
        let key = logo_key(logo);
        let on_click = send(on_event, event);
        let name = if tight && label == "Claude Code" {
            "Claude"
        } else {
            label
        };
        cards.push(
            div()
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .child(hover_tween(
                    sid(format!("settings-agent-card-{key}")),
                    move |h| {
                        let theme = theme_copy;
                        let card_bg = if theme.mode.is_dark() {
                            mix(theme.bg2, mix(theme.bg2, theme.fg0, 0.07), h)
                        } else {
                            mix(theme.bg0, theme.bg2, 0.75 + 0.25 * h)
                        };
                        let words = div()
                            .flex_1()
                            .min_w(px(0.0))
                            .w_full()
                            .h(px(18.0))
                            .relative()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(theme.fg0)
                                    .opacity(1.0 - h)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(if theme.mode.is_dark() {
                                        theme.yellow
                                    } else {
                                        theme.accent
                                    })
                                    .opacity(h)
                                    .child(action),
                            );
                        div()
                            .id(sid(format!("settings-agent-{key}")))
                            .size_full()
                            .relative()
                            .rounded(px(12.0))
                            .bg(card_bg)
                            .overflow_hidden()
                            .cursor_pointer()
                            .on_click(on_click)
                            .p(px(12.0))
                            .flex()
                            .when(grid, |el| el.flex_row().items_center().gap(px(10.0)))
                            .when(!grid, |el| el.flex_col().justify_between())
                            // An app not on this Mac stays faint until the pointer is on it.
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .opacity(if missing { 0.42 + 0.5 * h } else { 1.0 })
                                    .child(agent_logo_badge(logo, logo_size)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .when(!grid, |el| el.flex_none().w_full())
                                    .opacity(if missing { 0.6 + 0.4 * h } else { 1.0 })
                                    .child(words),
                            )
                            .child(status_bar(
                                format!("settings-agent-ok-{key}"),
                                connected && !is_default,
                                theme.ok,
                            ))
                            .child(status_bar(
                                format!("settings-agent-default-{key}"),
                                is_default,
                                theme.yellow,
                            ))
                            .child(ring(
                                format!("settings-agent-ring-{key}"),
                                is_default,
                                12.0,
                                theme.yellow,
                            ))
                    },
                ))
                .into_any_element(),
        );
    }
    let main = if grid {
        let mut cards = cards.into_iter();
        let mut pair = || {
            div()
                .w_full()
                .flex_1()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .children(cards.by_ref().take(2).collect::<Vec<_>>())
        };
        let top = pair();
        let bottom = pair();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(top)
            .child(bottom)
    } else {
        div()
            .size_full()
            .flex()
            .flex_row()
            .gap(px(10.0))
            .children(cards)
    };

    TileBody {
        fill: TileFill::Plain,
        badge: badge_icon(Icon::Terminal),
        corner: Some(tile_button(
            "settings-agents-setup",
            "Setup",
            68.0,
            theme,
            send(
                on_event,
                SettingsEvent::SelectSection(SettingsSection::Agents),
            ),
        )),
        main: main.into_any_element(),
    }
}

fn logo_key(logo: AgentLogo) -> &'static str {
    match logo {
        AgentLogo::Claude => "claude",
        AgentLogo::Codex => "codex",
        AgentLogo::Antigravity => "antigravity",
        AgentLogo::Cursor => "cursor",
    }
}

/// A short bar along the bottom of a card that fades in for a status.
fn status_bar(id: String, on: bool, color: Hsla) -> AnyElement {
    tween_on(sid(id), on, move |t| {
        div()
            .absolute()
            .left(px(12.0))
            .right(px(12.0))
            .bottom_0()
            .h(px(3.0))
            .rounded_t(px(2.0))
            .bg(color.opacity(t))
    })
    .into_any_element()
}

// ============================================================================
// Video
// ============================================================================

/// Width over height of an aspect like "16:9".
fn aspect_ratio(aspect: &str) -> f32 {
    let mut parts = aspect
        .split(':')
        .map(|n| n.trim().parse::<f32>().unwrap_or(0.0));
    match (parts.next(), parts.next()) {
        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => w / h,
        _ => 16.0 / 9.0,
    }
}

/// A row of chips with a pill that slides to the picked one.
fn chip_row<F>(
    key: &'static str,
    label: &'static str,
    choices: Vec<(String, String, SettingsEvent)>,
    picked: &str,
    theme: &KinoTheme,
    on_event: &F,
) -> AnyElement
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let pill_color = theme.fg0;
    let (thumb, collector) = sliding_thumb(sid(format!("vid-{key}-thumb")), move |size| {
        div()
            .w(size.width)
            .h(size.height)
            .rounded(px(7.0))
            .bg(pill_color)
            .into_any_element()
    });
    let mut group = div()
        .id(sid(format!("vid-{key}")))
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .child(thumb);
    for (value, text, event) in choices {
        let on = value.eq_ignore_ascii_case(picked);
        let theme_copy = *theme;
        let on_click = send(on_event, event);
        group = group.child(hover_tween(
            sid(format!("vid-{key}-{value}-hover")),
            move |h| {
                let theme = theme_copy;
                let mut chip = div()
                    .id(sid(format!("vid-{key}-{value}")))
                    .h(px(26.0))
                    .px(px(10.0))
                    .relative()
                    .rounded(px(7.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(if on {
                        theme.bg0
                    } else {
                        mix(theme.fg1, theme.fg0, h)
                    })
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .on_click(on_click);
                if on {
                    chip = chip.child(slide_probe(
                        div().absolute().inset_0().rounded(px(7.0)).bg(pill_color),
                    ));
                } else {
                    chip = chip.bg(theme.fg0.opacity(0.07 * h));
                }
                chip.child(
                    crate::components::state_label(
                        SharedString::from(text),
                        on,
                        (mix(theme.fg1, theme.fg0, h), theme.bg0),
                        (FontWeight::MEDIUM, FontWeight::SEMIBOLD),
                    )
                    .duration(MotionSpec::SELECT_SLIDE),
                )
            },
        ));
    }
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .w(px(44.0))
                .flex_shrink_0()
                .text_size(px(12.0))
                .text_color(theme.fg1)
                .child(label),
        )
        .child(group.child(collector))
        .into_any_element()
}

fn video_tile<F>(
    rect: Rect,
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> TileBody
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let (main_w, main_h) = main_size(rect);
    let stacked = main_w < 520.0;

    // The less common choices show only while picked, so the tile stays short.
    let with_extra = |base: &[&'static str], extra: &[&'static str], picked: &str| {
        let mut list: Vec<&'static str> = base.to_vec();
        for e in extra {
            if e.eq_ignore_ascii_case(picked) {
                list.push(e);
            }
        }
        list
    };
    let fmt = with_extra(&["mp4", "mov", "gif"], &["webm"], &s.export_format)
        .into_iter()
        .map(|v| {
            (
                v.to_string(),
                v.to_uppercase().replace("WEBM", "WebM"),
                SettingsEvent::SetExportFormat(v.to_string()),
            )
        })
        .collect();
    let shape = with_extra(&["16:9", "9:16", "1:1"], &["4:5"], &s.export_aspect)
        .into_iter()
        .map(|v| {
            (
                v.to_string(),
                v.to_string(),
                SettingsEvent::SetExportAspect(v.to_string()),
            )
        })
        .collect();
    let size = with_extra(&["1080p", "4K"], &["720p"], &s.export_resolution)
        .into_iter()
        .map(|v| {
            (
                v.to_string(),
                v.to_string(),
                SettingsEvent::SetExportResolution(v.to_string()),
            )
        })
        .collect();
    let fps_now = s.export_fps.to_string();
    let rate = with_extra(&["24", "30", "60"], &["25", "50"], &fps_now)
        .into_iter()
        .map(|v| {
            (
                v.to_string(),
                v.to_string(),
                SettingsEvent::SetExportFps(v.parse().unwrap_or(30)),
            )
        })
        .collect();
    let chips = div()
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(6.0))
        .when(!stacked, |el| el.h_full())
        .child(chip_row(
            "fmt",
            "Format",
            fmt,
            &s.export_format,
            theme,
            on_event,
        ))
        .child(chip_row(
            "asp",
            "Shape",
            shape,
            &s.export_aspect,
            theme,
            on_event,
        ))
        .child(chip_row(
            "res",
            "Size",
            size,
            &s.export_resolution,
            theme,
            on_event,
        ))
        .child(chip_row("fps", "Rate", rate, &fps_now, theme, on_event));

    // The preview: Home's picture with the export's shape drawn over it.
    let (pw, ph) = if stacked {
        (main_w, (main_h - 4.0 * 32.0 - 14.0).clamp(90.0, 200.0))
    } else {
        let ph = main_h;
        ((ph * 16.0 / 9.0).min(main_w * 0.44), ph)
    };
    let ratio = aspect_ratio(&s.export_aspect);
    let (room_w, room_h) = (pw - 20.0, ph - 20.0);
    let (gw, gh) = if room_w / room_h > ratio {
        (room_h * ratio, room_h)
    } else {
        (room_w, room_w / ratio)
    };
    let poster = load_stage_theme_assets_by_id(&shown_background(state)).poster;
    let yellow = theme.yellow;
    let mono = fonts.mono.clone();
    let aspect = s.export_aspect.clone();
    let guide = tween("settings-video-guide-w", gw, move |gw| {
        tween("settings-video-guide-h", gh, move |gh| {
            let left = (pw - gw) / 2.0;
            let top = (ph - gh) / 2.0;
            let shade = hex(0x000000).opacity(0.52);
            let third = hex(0xffffff).opacity(0.22);
            div()
                .absolute()
                .inset_0()
                // Everything outside the shape is shaded.
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .w(px(pw))
                        .h(px(top))
                        .bg(shade),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(top + gh))
                        .w(px(pw))
                        .h(px((ph - top - gh).max(0.0)))
                        .bg(shade),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(top))
                        .w(px(left))
                        .h(px(gh))
                        .bg(shade),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(left + gw))
                        .top(px(top))
                        .w(px((pw - left - gw).max(0.0)))
                        .h(px(gh))
                        .bg(shade),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(gw))
                        .h(px(gh))
                        .rounded(px(4.0))
                        .border_2()
                        .border_color(yellow)
                        .child(
                            div()
                                .absolute()
                                .left(px(gw / 3.0))
                                .top_0()
                                .bottom_0()
                                .w(px(1.0))
                                .bg(third),
                        )
                        .child(
                            div()
                                .absolute()
                                .left(px(gw * 2.0 / 3.0))
                                .top_0()
                                .bottom_0()
                                .w(px(1.0))
                                .bg(third),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(gh / 3.0))
                                .left_0()
                                .right_0()
                                .h(px(1.0))
                                .bg(third),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(gh * 2.0 / 3.0))
                                .left_0()
                                .right_0()
                                .h(px(1.0))
                                .bg(third),
                        )
                        .child(
                            div()
                                .absolute()
                                .left(px(8.0))
                                .bottom(px(6.0))
                                .font_family(mono)
                                .text_size(px(12.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(yellow)
                                .child(text_swap("settings-video-aspect", aspect)),
                        ),
                )
        })
        .duration(MotionSpec::SELECT_SLIDE)
    })
    .duration(MotionSpec::SELECT_SLIDE);
    let mut preview = div()
        .w(px(pw))
        .h(px(ph))
        .flex_shrink_0()
        .relative()
        .rounded(px(10.0))
        .overflow_hidden()
        .bg(hex(0x0b0e14));
    if let Some(poster) = poster {
        preview = preview.child(
            img(poster)
                .absolute()
                .inset_0()
                .size_full()
                .rounded(px(10.0))
                .object_fit(ObjectFit::Cover),
        );
    }
    let preview = preview.child(guide);

    let main = if stacked {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(preview)
            .child(chips)
    } else {
        div()
            .size_full()
            .flex()
            .flex_row()
            .gap(px(18.0))
            .child(preview)
            .child(chips)
    };

    TileBody {
        fill: TileFill::Plain,
        badge: badge_icon(Icon::Clapper),
        corner: None,
        main: main.into_any_element(),
    }
}

// ============================================================================
// Stop to check
// ============================================================================

fn stops_tile<F>(state: &AppState, theme: &KinoTheme, on_event: &F) -> TileBody
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let mut row = div().size_full().flex().flex_row().gap(px(10.0));
    for (key, name, mark, on, event) in [
        (
            "board",
            "Storyboard",
            Icon::Storyboard,
            s.stop_on_storyboard,
            SettingsEvent::ToggleStopStoryboard,
        ),
        (
            "rough",
            "Rough cut",
            Icon::Scissors,
            s.stop_on_rough_cut,
            SettingsEvent::ToggleStopRoughCut,
        ),
        (
            "color",
            "Color",
            Icon::Palette,
            s.stop_on_color,
            SettingsEvent::ToggleStopColor,
        ),
        (
            "sound",
            "Sound",
            Icon::Wave,
            s.stop_on_sound,
            SettingsEvent::ToggleStopSound,
        ),
    ] {
        let theme_copy = *theme;
        let on_click = send(on_event, event);
        row = row.child(div().flex_1().min_w(px(0.0)).h_full().child(hover_tween(
            sid(format!("settings-stop-hover-{key}")),
            move |h| {
                tween_on(sid(format!("settings-stop-fill-{key}")), on, move |t| {
                    let theme = theme_copy;
                    let off_bg = if theme.mode.is_dark() {
                        mix(theme.bg2, mix(theme.bg2, theme.fg0, 0.07), h)
                    } else {
                        mix(theme.bg0, theme.bg2, 0.75 + 0.25 * h)
                    };
                    let on_bg = mix(theme.yellow, mix(theme.yellow, hex(0xffffff), 0.12), h);
                    let ink = mix(theme.fg0, theme.on_yellow, t);
                    div()
                        .id(sid(format!("settings-stop-{key}")))
                        .size_full()
                        .rounded(px(12.0))
                        .bg(mix(off_bg, on_bg, t))
                        .cursor_pointer()
                        .role(gpui::Role::Switch)
                        .aria_label(SharedString::from(name))
                        .aria_toggled(if on {
                            gpui::Toggled::True
                        } else {
                            gpui::Toggled::False
                        })
                        .on_click(on_click)
                        .p(px(12.0))
                        .flex()
                        .flex_col()
                        .justify_between()
                        .text_color(ink)
                        .child(icon(mark, 20.0, ink))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(name),
                                )
                                .child(div().text_size(px(12.0)).opacity(0.7).child(text_swap(
                                    sid(format!("settings-stop-word-{key}")),
                                    if on { "Stop" } else { "Skip" },
                                ))),
                        )
                })
                .duration(Duration::from_millis(220))
            },
        )));
    }

    TileBody {
        fill: TileFill::Plain,
        badge: badge_icon(Icon::PauseCircle),
        corner: None,
        main: row.into_any_element(),
    }
}

// ============================================================================
// Alerts
// ============================================================================

fn alerts_tile<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> TileBody
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let allowed = !matches!(
        s.notify_permission,
        NotifyState::Denied | NotifyState::Unavailable
    );
    let on = s.notify_quiet && allowed;

    // Turning alerts on asks macOS too, the first time; when macOS said no, the panel says how
    // to change that.
    let toggle: Box<ClickHandler> = if allowed {
        let on_event = on_event.clone();
        let ask = !on && s.notify_permission == NotifyState::Ask;
        Box::new(move |_, window, cx| {
            cx.stop_propagation();
            on_event(SettingsEvent::ToggleNotifyQuiet, window, cx);
            if ask {
                on_event(SettingsEvent::RequestNotifyPermission, window, cx);
            }
        })
    } else {
        Box::new(send(
            on_event,
            SettingsEvent::SelectSection(SettingsSection::Alerts),
        ))
    };
    let ink = mix(theme.fg0, hex(0xffffff), if on { 1.0 } else { 0.0 });
    let track_off = theme.fg0.opacity(0.18);

    TileBody {
        fill: TileFill::Signal(on),
        badge: Some(Box::new(move |ink| {
            // The bell rings once when alerts turn on.
            tween_on("settings-alerts-bell", on, move |t| {
                let swing = (t * PI * 3.0).sin() * (1.0 - t) * 0.55;
                icon_turned(Icon::Bell, 18.0, ink, swing)
            })
            .duration(Duration::from_millis(700))
            .into_any_element()
        })),
        corner: Some(
            div()
                .id("settings-alerts-toggle")
                .role(gpui::Role::Switch)
                .aria_label(SharedString::from("Alerts"))
                .on_click(toggle)
                .child(mini_switch(
                    "settings-alerts-switch",
                    on,
                    hex(0xffffff).opacity(0.36),
                    track_off,
                    hex(0xffffff),
                ))
                .into_any_element(),
        ),
        main: div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .gap(px(4.0))
            .text_color(ink)
            .child(big("", 34.0, fonts).child(text_swap(
                "settings-alerts-word",
                if on { "On" } else { "Off" },
            )))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .opacity(0.78)
                    .child("Agent finished"),
            )
            .into_any_element(),
    }
}

// ============================================================================
// Performance
// ============================================================================

thread_local! {
    /// The preset under the pointer, so its words show before it is picked.
    static PERF_HOVER: Cell<Option<PerfPreset>> = const { Cell::new(None) };
}

fn paint_max_glow(
    bounds: Bounds<Pixels>,
    age: Option<f32>,
    still: bool,
    t: f32,
    window: &mut Window,
) {
    let Some(age) = age else { return };
    if t <= 0.005 {
        return;
    }
    let radius = 12.0;
    let phase = if still {
        0.0
    } else {
        age * std::f32::consts::TAU / 3.2
    };
    let breathe = if still { 0.5 } else { 0.5 + 0.5 * phase.sin() };
    let glow = t * (0.70 + 0.30 * breathe);

    // Warm solar palette (gold -> tangerine -> ember). No purple.
    let gold = hex(0xfbbf24);
    let tangerine = hex(0xf97316);
    let ember = hex(0xef4444);

    let shadows = [
        gpui::BoxShadow {
            color: mix(gold, tangerine, 0.25 + 0.25 * breathe).opacity(0.66 * glow),
            offset: gpui::point(px(phase.cos() * 2.5), px(phase.sin() * 2.0)),
            blur_radius: px(10.0 + 4.0 * breathe),
            spread_radius: px(0.4 + 0.8 * breathe),
            inset: false,
        },
        gpui::BoxShadow {
            color: mix(tangerine, ember, 0.35 + 0.30 * (1.0 - breathe)).opacity(0.58 * glow),
            offset: gpui::point(px(-phase.cos() * 2.5), px(-phase.sin() * 2.0 + 1.0)),
            blur_radius: px(12.0 + 5.0 * breathe),
            spread_radius: px(0.4 + 0.6 * breathe),
            inset: false,
        },
    ];
    window.paint_drop_shadows(bounds, gpui::Corners::all(px(radius)), &shadows);

    let angle = if still {
        135.0
    } else {
        125.0 + 35.0 * phase.sin()
    };
    let shift = if still {
        0.5
    } else {
        0.5 + 0.5 * (phase * 0.7).cos()
    };
    let c0 = mix(gold, hex(0xfde047), shift * 0.45).opacity(t);
    let c1 = mix(tangerine, ember, 0.22 + 0.38 * (1.0 - shift)).opacity(t);
    window.paint_quad(
        gpui::fill(
            bounds,
            linear_gradient(
                angle,
                linear_color_stop(c0, 0.0),
                linear_color_stop(c1, 1.0),
            ),
        )
        .corner_radii(px(radius)),
    );

    if still {
        return;
    }
    // Gentle warm highlight sheen sweeping diagonally across the face every 2.8 seconds.
    let cycle = (age % 2.8) / 2.8;
    if cycle > 0.55 {
        return;
    }
    let p = cycle / 0.55;
    let p = p * p * (3.0 - 2.0 * p);
    let x0 = f32::from(bounds.origin.x);
    let y0 = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let r = radius.min(h * 0.5);
    let half = 20.0;
    let mid = x0 - half + (w + 2.0 * half) * p;
    let fade = (PI * p).sin();
    let slice = 2.0;
    let mut at = (mid - half).max(x0);
    let end = (mid + half).min(x0 + w);
    while at < end {
        let next = (at + slice).min(end);
        let d = ((at + next) * 0.5 - mid) / half;
        let alpha = 0.28 * t * fade * (1.0 - d * d).max(0.0).powf(1.5);
        let from_edge = ((at + next) * 0.5 - x0).min(x0 + w - (at + next) * 0.5);
        let inset = if from_edge < r {
            let dx = r - from_edge;
            r - (r * r - dx * dx).max(0.0).sqrt()
        } else {
            0.0
        };
        window.paint_quad(gpui::fill(
            Bounds::new(
                gpui::point(px(at), px(y0 + inset)),
                gpui::size(px(next - at), px(h - 2.0 * inset)),
            ),
            hex(0xfffbeb).opacity(alpha),
        ));
        at = next;
    }
}

fn performance_tile<F>(state: &AppState, theme: &KinoTheme, on_event: &F) -> TileBody
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    crate::ui_rules::claim_control(
        crate::ui_rules::ControlRole::PerformancePresets,
        "performance-tile",
    );
    let picked = PerfPreset::of(&state.settings);
    let hovered = PERF_HOVER.with(|h| h.get());
    let shown = hovered.or(picked);
    let caption = shown.map_or("Your own mix", PerfPreset::caption);
    let needle = shown.map_or(0.5, PerfPreset::needle);

    // Clear PERF_HOVER only when the pointer leaves the whole row, so moving across the 10px
    // gap between Quiet, Balanced, and Max never flickers back to "Your own mix".
    let mut row = div()
        .id("settings-perf-row")
        .w_full()
        .flex_1()
        .flex()
        .flex_row()
        .gap(px(10.0))
        .on_hover(|over, window, _| {
            if !*over {
                let changed = PERF_HOVER.with(|cell| {
                    let had = cell.get().is_some();
                    cell.set(None);
                    had
                });
                if changed {
                    window.refresh();
                }
            }
        });
    for preset in PerfPreset::ALL {
        let on = picked == Some(preset);
        let is_max = preset == PerfPreset::Max;
        let key = preset.label();
        let theme_copy = *theme;
        let on_click = send(on_event, SettingsEvent::SetPerformancePreset(preset));
        row = row.child(div().flex_1().min_w(px(0.0)).h_full().child(hover_tween(
            sid(format!("settings-perf-hover-{key}")),
            move |h| {
                tween_on(sid(format!("settings-perf-fill-{key}")), on, move |t| {
                    let theme = theme_copy;
                    let off_bg = if theme.mode.is_dark() {
                        mix(theme.bg2, mix(theme.bg2, theme.fg0, 0.07), h)
                    } else {
                        mix(theme.bg0, theme.bg2, 0.75 + 0.25 * h)
                    };
                    let fill_bg = if is_max {
                        off_bg
                    } else {
                        mix(off_bg, theme.fg0, t)
                    };
                    let ink = if is_max {
                        mix(theme.fg0, hex(0x0e0e10), t)
                    } else {
                        mix(theme.fg0, theme.bg0, t)
                    };
                    let mut card = div()
                        .id(sid(format!("perf-{key}")))
                        .relative()
                        .size_full()
                        .rounded(px(12.0))
                        .bg(fill_bg)
                        .cursor_pointer()
                        .on_hover(move |over, window, _| {
                            if *over {
                                let changed = PERF_HOVER.with(|cell| {
                                    let prev = cell.get();
                                    cell.set(Some(preset));
                                    prev != Some(preset)
                                });
                                if changed {
                                    window.refresh();
                                }
                            }
                        })
                        .on_click(on_click)
                        .p(px(12.0))
                        .flex()
                        .flex_col()
                        .justify_between()
                        .text_color(ink);
                    if is_max {
                        card = card.child(loop_canvas(
                            "settings-perf-max-glow",
                            on || t > 0.01,
                            move |bounds, age, still, window| {
                                paint_max_glow(bounds, age, still, t, window);
                            },
                        ));
                    }
                    card.child(icon(preset.icon(), 18.0, ink)).child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(key),
                    )
                })
                .duration(Duration::from_millis(220))
            },
        )));
    }

    TileBody {
        fill: TileFill::Plain,
        badge: Some(Box::new(move |ink| {
            tween("settings-perf-needle", needle, move |n| {
                icon_turned(Icon::Gauge, 18.0, ink, n)
            })
            .duration(Duration::from_millis(320))
            .into_any_element()
        })),
        corner: None,
        main: div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .h(px(18.0))
                    .text_size(px(13.0))
                    .text_color(theme.fg_mid)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(text_swap("settings-perf-caption", caption)),
            )
            .child(row)
            .into_any_element(),
    }
}

// ============================================================================
// Storage
// ============================================================================

fn storage_tile<F>(
    rect: Rect,
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> TileBody
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let used = s.render_cache_used_bytes + s.preview_cache_used_bytes + s.frame_cache_used_bytes;
    let limit_mb = s.render_cache_mb as u64
        + if s.preview_cache_enabled {
            s.preview_cache_mb as u64
        } else {
            0
        }
        + s.frame_cache_mb as u64;
    let limit = (limit_mb * 1_000_000).max(1);
    let frac = (used as f32 / limit as f32).clamp(0.0, 1.0);
    let (bar_w, _) = main_size(rect);
    let accent = theme.accent;

    TileBody {
        fill: TileFill::Plain,
        badge: badge_icon(Icon::Folder),
        corner: Some(
            div()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .child(tile_button(
                    "settings-storage-open",
                    "Open",
                    62.0,
                    theme,
                    send(on_event, SettingsEvent::OpenStorageFolder),
                ))
                .child(tile_button(
                    "settings-storage-clear",
                    "Clear",
                    62.0,
                    theme,
                    send(on_event, SettingsEvent::ClearCache("all".into())),
                ))
                .into_any_element(),
        ),
        main: div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(px(8.0))
                    .child(
                        big("", 28.0, fonts)
                            .child(text_swap("settings-storage-used", format_bytes(used))),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.fg1)
                            .child(format!("of {}", format_bytes(limit))),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(8.0))
                    .rounded(px(4.0))
                    .bg(theme.bg2)
                    .child(
                        tween("settings-storage-bar", frac, move |v| {
                            div()
                                .h_full()
                                .w(px((bar_w * v).max(if v > 0.0 { 8.0 } else { 0.0 })))
                                .rounded(px(4.0))
                                .bg(accent)
                        })
                        .from(0.0)
                        .duration(Duration::from_millis(600)),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .font_family(fonts.mono.clone())
                    .text_size(px(12.0))
                    .text_color(theme.fg1)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(s.storage_path.clone()),
            )
            .into_any_element(),
    }
}

// ============================================================================
// Updates
// ============================================================================

thread_local! {
    /// When the Updates mark started turning, for the turn while kino checks.
    static SPIN_FROM: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn updates_tile<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> TileBody
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    use kino_platform::UpdateStatus;
    let s = &state.settings;
    let checking = matches!(
        s.update_status,
        UpdateStatus::Checking | UpdateStatus::Downloading
    );
    // The mark turns only while kino checks or downloads; it rests otherwise.
    let turn = if checking {
        let from = SPIN_FROM.with(|c| *c.get().get_or_insert_with(Instant::now));
        SPIN_FROM.with(|c| c.set(Some(from)));
        (from.elapsed().as_secs_f32() * 0.8).fract()
    } else {
        SPIN_FROM.with(|c| c.set(None));
        0.0
    };
    let (status, action) = crate::settings_panels::update_step(state);
    // The big number already says which version this is.
    let status = if status == format!("kino {}", state.app_version) {
        String::new()
    } else {
        status
    };
    let (label, primary, event) = match action {
        Some((_, label, event)) => (
            label,
            !matches!(event, SettingsEvent::CheckForUpdates),
            Some(event),
        ),
        None => (
            match s.update_status {
                UpdateStatus::Downloading => "Downloading",
                UpdateStatus::Checking => "Checking",
                _ => "Check now",
            },
            false,
            None,
        ),
    };
    let theme_copy = *theme;
    let button = {
        let on_event = on_event.clone();
        hover_tween("settings-updates-button-hover", move |h| {
            let theme = theme_copy;
            let (bg, ink) = if primary {
                (mix(theme.fg0, theme.fg_mid, h * 0.3), theme.bg0)
            } else {
                (mix(theme.bg2, mix(theme.bg2, theme.fg0, 0.1), h), theme.fg0)
            };
            let mut el = div()
                .id("settings-updates-button")
                .w(px(112.0))
                .h(px(30.0))
                .rounded(px(8.0))
                .bg(bg)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ink)
                .child(text_swap("settings-updates-word", label));
            match event {
                Some(event) => {
                    el = el.cursor_pointer().on_click(send(&on_event, event));
                }
                None => {
                    el = el.opacity(0.55).on_click(|_, _, cx| cx.stop_propagation());
                }
            }
            el
        })
    };

    let downloading = s.update_status == UpdateStatus::Downloading;
    let progress = s.update_progress_pct as f32 / 100.0;
    let accent = theme.accent;

    TileBody {
        fill: TileFill::Plain,
        badge: Some(Box::new(move |ink| {
            let mut mark = div().child(icon_turned(Icon::Refresh, 18.0, ink, turn));
            if checking {
                mark = mark.child(
                    canvas(
                        |_, _, _| (),
                        |_, _, window, _| window.request_animation_frame(),
                    )
                    .absolute()
                    .size_0(),
                );
            }
            mark.into_any_element()
        })),
        corner: None,
        main: div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(big(state.app_version.clone(), 26.0, fonts))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.fg_mid)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(text_swap("settings-updates-status", status)),
                    ),
            )
            .child(crate::motion::presence(
                "settings-updates-progress",
                downloading,
                move |t| {
                    div()
                        .w_full()
                        .h(px(4.0))
                        .rounded(px(2.0))
                        .opacity(t)
                        .bg(accent.opacity(0.2))
                        .child(tween(
                            "settings-updates-progress-fill",
                            progress,
                            move |p| {
                                div()
                                    .h_full()
                                    .w(gpui::relative(p))
                                    .rounded(px(2.0))
                                    .bg(accent)
                            },
                        ))
                },
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(button)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.fg_mid)
                                    .child("Auto"),
                            )
                            .child(
                                sapphire_switch(
                                    "settings-updates-auto",
                                    s.auto_check_updates,
                                    s.reduce_motion,
                                    theme,
                                )
                                .on_click(send(on_event, SettingsEvent::ToggleAutoCheckUpdates)),
                            ),
                    ),
            )
            .into_any_element(),
    }
}

// ============================================================================
// Shortcuts
// ============================================================================

fn shortcuts_tile<F>(theme: &KinoTheme, fonts: &BundledFonts, on_event: &F) -> TileBody
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    crate::ui_rules::claim_control(
        crate::ui_rules::ControlRole::ShortcutsAccess,
        "shortcuts-tile",
    );
    let key_row = |cap: &'static str, what: &'static str| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .min_w(px(28.0))
                    .h(px(24.0))
                    .px(px(7.0))
                    .rounded(px(6.0))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.line)
                    .border_b_2()
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(fonts.mono.clone())
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(cap),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.fg_mid)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(what),
            )
    };
    TileBody {
        fill: TileFill::Plain,
        badge: badge_icon(Icon::Keyboard),
        corner: None,
        main: div()
            .size_full()
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(key_row("\u{2318}K", "Find anything"))
                    .child(key_row("Space", "Play")),
            )
            .child(tile_button(
                "settings-shortcuts-all",
                "All keys",
                80.0,
                theme,
                send(on_event, SettingsEvent::OpenShortcuts),
            ))
            .into_any_element(),
    }
}
