//! What each Settings tile shows: a drawing of the setting as it is now, and one line of words.
//! The drawings are plain shapes, silver for what is on and clear for what is off, and change
//! with the setting.

use gpui::{
    AnyElement, Background, FontWeight, Hsla, ObjectFit, PathBuilder, SharedString, canvas, div,
    img, linear_color_stop, linear_gradient, point, prelude::*, px,
};
use kino_agent::connections::AgentLink;
use kino_schema::ApprovalMode;

use crate::cinema::ink;
use crate::motion::tween;
use crate::new_video::load_stage_theme_assets_by_id;
use crate::settings::{PerfPreset, Rect, TILE_PAD, TILE_RADIUS, Tile};
use crate::state::{AppState, NotifyState, StageBackgroundMode, StageMotionMode};
use crate::theme::{BundledFonts, KinoTheme, ThemePreference, hex, hexa};
use crate::ui_rules::{ControlRole, claim_control};

/// A tile's content.
pub(crate) struct TileFace {
    /// Fills the tile, under its words.
    pub picture: AnyElement,
    /// The setting now, in a few words.
    pub fact: SharedString,
    /// The words stand on a dark picture in both themes.
    pub on_picture: bool,
}

/// Room the name and the fact take at the bottom of a tile.
pub(crate) const WORDS_H: f32 = 84.0;

/// The three inks of the drawings.
#[derive(Clone, Copy)]
pub(crate) struct Inks {
    /// What is on or picked, as one color.
    pub(crate) pale: Hsla,
    /// The same for a shape: silver, lighter at its top.
    shine: Background,
    /// A second thing beside it.
    steel: Hsla,
    /// Between on and off.
    mid: Hsla,
    /// What is off.
    pub(crate) clear: Hsla,
    /// Words on `pale`.
    on_pale: Hsla,
}

impl Inks {
    /// The fill of a shape that is on or off.
    fn of(self, on: bool) -> Background {
        if on { self.shine } else { self.clear.into() }
    }
}

/// Two tones of silver, from the top of a shape to its foot.
fn silver(top: u32, foot: u32) -> Background {
    linear_gradient(
        180.0,
        linear_color_stop(hex(top), 0.0),
        linear_color_stop(hex(foot), 1.0),
    )
}

pub(crate) fn inks(theme: &KinoTheme) -> Inks {
    if theme.mode.is_dark() {
        Inks {
            pale: hex(0xe6eff8),
            shine: silver(0xf4f9ff, 0x8fa3b8),
            steel: hex(0x7f93a9),
            mid: hexa(0xc9d8e84d),
            clear: hexa(0xc9d8e821),
            on_pale: hex(0x0b1015),
        }
    } else {
        Inks {
            pale: hex(0x2c3a49),
            shine: silver(0x4a5b6d, 0x26323f),
            steel: hex(0x8fa3b8),
            mid: hexa(0x0b10163d),
            clear: hexa(0x0b10161f),
            on_pale: hex(0xffffff),
        }
    }
}

pub(crate) fn tile_face(
    tile: Tile,
    rect: Rect,
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> TileFace {
    match tile {
        Tile::Theme => theme_face(rect, state),
        Tile::Home => home_face(rect, state, theme),
        Tile::Agents => agents_face(rect, state, theme),
        Tile::Video => video_face(rect, state, theme),
        Tile::Stops => stops_face(rect, state, theme),
        Tile::Alerts => alerts_face(state, theme),
        Tile::Performance => performance_face(rect, state, theme),
        Tile::Storage => storage_face(rect, state, theme),
        Tile::Icon => icon_face(rect, state),
        Tile::Updates => updates_face(state, theme, fonts),
        Tile::Shortcuts => shortcuts_face(rect, theme),
    }
}

fn plain(picture: impl IntoElement, fact: impl Into<SharedString>) -> TileFace {
    TileFace {
        picture: div()
            .absolute()
            .top(px(TILE_PAD))
            .left(px(TILE_PAD))
            .right(px(TILE_PAD))
            .bottom(px(WORDS_H))
            .child(picture)
            .into_any_element(),
        fact: fact.into(),
        on_picture: false,
    }
}

/// Room for a drawing inside a tile.
fn room(rect: Rect) -> (f32, f32) {
    (
        (rect.w - 2.0 * TILE_PAD).max(60.0),
        (rect.h - WORDS_H - TILE_PAD).max(40.0),
    )
}

fn block(w: f32, h: f32, fill: impl Into<Background>) -> gpui::Div {
    div()
        .w(px(w))
        .h(px(h))
        .flex_shrink_0()
        .rounded(px(6.0))
        .bg(fill.into())
}

/// Dark on the left, light on the right; the leaning cut moves toward the one not in use.
fn theme_face(rect: Rect, state: &AppState) -> TileFace {
    let (cut, fact) = match state.settings.theme_preference {
        ThemePreference::Dark => (0.5, "Dark"),
        ThemePreference::Light => (0.3, "Light"),
        ThemePreference::System => (0.4, "Same as the Mac"),
    };
    let high = room(rect).1.min(88.0);
    let picture = tween("settings-theme-cut", cut, move |cut| {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                let at = |x: f32, y: f32| point(bounds.origin.x + px(x), bounds.origin.y + px(y));
                let (top, low, r) = (w * (cut + 0.08), w * (cut - 0.08), 8.0);
                let mut dark = PathBuilder::fill();
                dark.move_to(at(r, h));
                dark.curve_to(at(0.0, h - r), at(0.0, h));
                dark.line_to(at(0.0, r));
                dark.curve_to(at(r, 0.0), at(0.0, 0.0));
                dark.line_to(at(top, 0.0));
                dark.line_to(at(low, h));
                dark.close();
                let mut light = PathBuilder::fill();
                light.move_to(at(low, h));
                light.line_to(at(top, 0.0));
                light.line_to(at(w - r, 0.0));
                light.curve_to(at(w, r), at(w, 0.0));
                light.line_to(at(w, h - r));
                light.curve_to(at(w - r, h), at(w, h));
                light.close();
                let fills = [hex(0x030406).into(), silver(0xf4f9ff, 0xa9bacb)];
                for (path, fill) in [dark, light].into_iter().zip(fills) {
                    if let Ok(path) = path.build() {
                        window.paint_path(path, fill);
                    }
                }
            },
        )
        .w_full()
        .h(px(high))
    });
    plain(picture, fact)
}

/// The background Home shows now.
fn shown_background(state: &AppState) -> &str {
    let s = &state.settings;
    if s.stage_mode == StageBackgroundMode::Pinned {
        &s.pinned_stage_id
    } else {
        &s.stage_theme_id
    }
}

/// Home's own picture and its lettering.
fn home_face(rect: Rect, state: &AppState, theme: &KinoTheme) -> TileFace {
    let s = &state.settings;
    if s.stage_mode == StageBackgroundMode::Plain {
        let c = inks(theme);
        let (w, _) = room(rect);
        // Home without a picture: the prompt box alone.
        let picture = div().size_full().flex().items_center().child(
            block(w * 0.62, 56.0, c.clear)
                .rounded(px(14.0))
                .p(px(12.0))
                .child(block(w * 0.24, 8.0, c.pale)),
        );
        return plain(picture, "Plain");
    }
    let assets = load_stage_theme_assets_by_id(shown_background(state));
    let layer = || div().absolute().inset_0().rounded(px(TILE_RADIUS));
    let mut picture = layer().bg(hex(0x05070b));
    if let Some(poster) = assets.poster.clone() {
        picture = picture.child(
            img(poster)
                .absolute()
                .inset_0()
                .size_full()
                .rounded(px(TILE_RADIUS))
                .object_fit(ObjectFit::Cover),
        );
    }
    picture = picture
        .child(layer().bg(theme.scrim_color(s.scrim_pct)))
        .child(layer().bg(linear_gradient(
            180.0,
            linear_color_stop(hex(0x05070b).opacity(0.0), 0.35),
            linear_color_stop(hex(0x05070b).opacity(0.86), 1.0),
        )));
    if let Some(hero) = assets.hero.clone() {
        let size = hero.size(0);
        let ratio = size.width.0 as f32 / (size.height.0 as f32).max(1.0);
        let h = ((rect.h - WORDS_H) * 0.62).min(rect.w * 0.6 / ratio.max(0.1));
        picture = picture.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(rect.h - WORDS_H))
                .flex()
                .items_center()
                .justify_center()
                .child(img(hero).w(px(h * ratio)).h(px(h))),
        );
    }
    let moves = if s.stage_motion == StageMotionMode::Ambient {
        "Moving"
    } else {
        "Still"
    };
    let which = if s.stage_mode == StageBackgroundMode::Pinned {
        "always the same one"
    } else {
        "a new one each visit"
    };
    TileFace {
        picture: picture.into_any_element(),
        fact: format!("{moves}, {which}").into(),
        on_picture: true,
    }
}

/// One bar per agent app; the ones connected to kino are solid.
fn agents_face(rect: Rect, state: &AppState, theme: &KinoTheme) -> TileFace {
    let c = inks(theme);
    let Some(links) = &state.connections else {
        return plain(div(), "Checking");
    };
    let mut agents: Vec<(&'static str, bool)> = links
        .agents
        .iter()
        .map(|(client, link)| {
            let on = matches!(link, AgentLink::UpToDate | AgentLink::NeedsUpdate { .. });
            (client.label(), on)
        })
        .collect();
    agents.sort_by_key(|(_, on)| !on);
    let on: Vec<&str> = agents
        .iter()
        .filter(|(_, on)| *on)
        .map(|(name, _)| *name)
        .collect();
    let fact = if on.is_empty() {
        "None connected yet".to_string()
    } else {
        on.join(", ")
    };
    // As many whole bars as the tile has room for above its name.
    let fit = ((room(rect).1 + 6.0) / 40.0).floor().clamp(1.0, 3.0) as usize;
    let bars = agents.iter().take(fit).enumerate().map(|(i, &(name, on))| {
        let (fill, words) = match (on, i) {
            (true, 0) => (c.shine, c.on_pale),
            (true, _) => (c.mid.into(), ink(theme)),
            _ => (c.clear.into(), ink(theme)),
        };
        div()
            .w(gpui::relative(0.78 - 0.16 * i as f32))
            .min_w(px(112.0))
            .h(px(34.0))
            .px(px(12.0))
            .rounded(px(9.0))
            .bg(fill)
            .text_color(words)
            .text_size(px(16.0))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .flex()
            .items_center()
            .child(name)
    });
    plain(div().flex().flex_col().gap(px(6.0)).children(bars), fact)
}

/// The shapes a film can have, at their real proportions; the picked one is solid.
fn video_face(rect: Rect, state: &AppState, theme: &KinoTheme) -> TileFace {
    let s = &state.settings;
    let c = inks(theme);
    let (w, h) = room(rect);
    // The shapes and the gaps between them fill the tile's width.
    let shapes = crate::settings_panels::SHAPES;
    let total: f32 = shapes.iter().map(|shape| shape.ratio).sum();
    let side = ((w - 8.0 * (shapes.len() as f32 - 1.0)) / total).min(h);
    let name = shapes
        .iter()
        .find(|shape| shape.value == s.export_aspect)
        .map_or(s.export_aspect.as_str(), |shape| shape.name);
    let format = match s.export_format.to_lowercase().as_str() {
        "webm" => "WebM".to_string(),
        other => other.to_uppercase(),
    };
    let blocks = shapes.iter().map(|shape| {
        let on = shape.value == s.export_aspect;
        block(shape.ratio * side, side, c.of(on))
    });
    plain(
        div().flex().gap(px(8.0)).children(blocks),
        format!("{name}, {}, {format}", s.export_resolution),
    )
}

/// The four points where kino can stop: a tall block where it does.
fn stops_face(rect: Rect, state: &AppState, theme: &KinoTheme) -> TileFace {
    let s = &state.settings;
    let c = inks(theme);
    let auto = state.approval_mode == ApprovalMode::Auto;
    let stops = [
        s.stop_on_storyboard,
        s.stop_on_rough_cut,
        s.stop_on_color,
        s.stop_on_sound,
    ]
    .map(|on| on && !auto);
    let (w, h) = room(rect);
    let (w, h) = (((w - 24.0) / 4.0).min(96.0), h.min(84.0));
    let blocks = stops.map(|on| {
        if on {
            block(w, h, c.shine)
        } else {
            block(w, h * 0.55, c.clear)
        }
    });
    let fact = match stops.iter().filter(|on| **on).count() {
        0 if auto => "Auto goes on by itself".to_string(),
        0 => "Never stops to ask".to_string(),
        1 => "Asks you at 1 point".to_string(),
        n => format!("Asks you at {n} points"),
    };
    let row = div().h(px(h)).flex().items_end().gap(px(8.0));
    plain(row.children(blocks), fact)
}

/// A Mac notice as kino posts it; clear while kino posts none.
fn alerts_face(state: &AppState, theme: &KinoTheme) -> TileFace {
    let s = &state.settings;
    let c = inks(theme);
    let refused = matches!(s.notify_permission, NotifyState::Denied);
    let on = (s.notify_needs_you || s.notify_quiet) && !refused;
    let fact = match (refused, s.notify_needs_you, s.notify_quiet) {
        (true, ..) => "Turned off in System Settings",
        (_, true, _) => "Questions and finished films",
        (_, _, true) => "Only when an agent stops",
        _ => "Off",
    };
    let words = ink(theme);
    let mark = div()
        .size(px(36.0))
        .flex_shrink_0()
        .rounded(px(9.0))
        .bg(if on { hex(0x06080b) } else { c.clear })
        .flex()
        .items_center()
        .justify_center()
        .child(crate::cinema::path_mark(
            "M7 4 L20 12 L7 20 Z",
            18.0,
            if on { hex(0xffffff) } else { words },
        ));
    let card = div()
        .w_full()
        .mt(px(6.0))
        .h(px(72.0))
        .px(px(16.0))
        .rounded(px(14.0))
        .bg(if on { c.mid } else { c.clear })
        .text_color(words)
        .flex()
        .items_center()
        .gap(px(14.0))
        .child(mark)
        .child(
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Your call"),
                )
                .child(div().text_size(px(14.0)).child("Pick an opening.")),
        );
    plain(card, fact)
}

/// How hard kino works the Mac: more solid bars for more.
fn performance_face(rect: Rect, state: &AppState, theme: &KinoTheme) -> TileFace {
    const HEIGHTS: [f32; 7] = [0.45, 0.83, 0.62, 1.0, 0.71, 0.36, 0.55];
    let s = &state.settings;
    let c = inks(theme);
    let on = match PerfPreset::of(s) {
        Some(PerfPreset::Quiet) => 2,
        Some(PerfPreset::Balanced) => 4,
        Some(PerfPreset::Max) => 7,
        None => match s.render_frames_at_once {
            0 => 4,
            n => usize::from(n).min(7),
        },
    };
    let (w, h) = room(rect);
    let (w, h) = (((w - 36.0) / 7.0).min(40.0), h.min(84.0));
    let bars = HEIGHTS
        .iter()
        .enumerate()
        .map(|(i, share)| block(w, h * share, c.of(i < on)));
    let fact = match s.max_helper_agents {
        0 | 1 => "One agent at a time".to_string(),
        n => format!("Up to {n} agents at once"),
    };
    let row = div().h(px(h)).flex().items_end().gap(px(6.0));
    plain(row.children(bars), fact)
}

/// "18 GB", "850 MB", "1.4 GB".
fn round_size(bytes: u64) -> String {
    let (value, unit) = if bytes >= 1_000_000_000 {
        (bytes as f64 / 1e9, "GB")
    } else {
        (bytes as f64 / 1e6, "MB")
    };
    if value >= 10.0 || value.fract() < 0.05 {
        format!("{value:.0} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

/// Renders, previews and the room left, as shares of one bar.
fn storage_face(rect: Rect, state: &AppState, theme: &KinoTheme) -> TileFace {
    let s = &state.settings;
    let c = inks(theme);
    let renders = s.render_cache_used_bytes;
    let previews = s.preview_cache_used_bytes + s.frame_cache_used_bytes;
    let limit = [s.render_cache_mb, s.preview_cache_mb, s.frame_cache_mb]
        .into_iter()
        .map(|mb| u64::from(mb) * 1_000_000)
        .sum::<u64>();
    let whole = limit.max(renders + previews).max(1) as f32;
    let (w, _) = room(rect);
    let part = |bytes: u64, fill: Background| {
        let wide = w * bytes as f32 / whole;
        (bytes > 0).then(|| block(wide.max(6.0), 52.0, fill).rounded(px(8.0)))
    };
    let bar = div()
        .w_full()
        .h(px(52.0))
        .flex()
        .gap(px(4.0))
        .children(part(renders, c.shine))
        .children(part(previews, c.steel.into()))
        .child(div().flex_1().h_full().rounded(px(8.0)).bg(c.clear));
    plain(
        bar,
        format!(
            "{} of renders, {} of previews",
            round_size(renders),
            round_size(previews)
        ),
    )
}

/// The icon kino wears in the Dock.
fn icon_face(rect: Rect, state: &AppState) -> TileFace {
    let icon = state.settings.app_icon;
    let side = room(rect).1.min(120.0);
    plain(crate::app_icons::picture(icon, side), icon.name())
}

/// The version that is running.
fn updates_face(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> TileFace {
    use kino_platform::UpdateStatus;
    let version = state.app_version.clone();
    let size = if version.chars().count() <= 3 {
        92.0
    } else {
        72.0
    };
    let fact = match state.settings.update_status {
        UpdateStatus::UpToDate => "You have the newest kino".to_string(),
        UpdateStatus::Idle if state.settings.auto_check_updates => "Checks by itself".to_string(),
        UpdateStatus::Idle => "Not checked yet".to_string(),
        UpdateStatus::Error => "The last check did not work".to_string(),
        UpdateStatus::Disabled => "Updates are off in this copy".to_string(),
        _ => crate::settings_panels::update_step(state).0,
    };
    let number = div()
        .mt(px(-8.0))
        .font_family(fonts.display.clone())
        .text_size(px(size))
        .line_height(px(100.0))
        .font_weight(FontWeight::BOLD)
        .text_color(inks(theme).pale)
        .whitespace_nowrap()
        .child(version);
    plain(number, fact)
}

/// Six keys that work in kino; the two the words name are brighter.
fn shortcuts_face(rect: Rect, theme: &KinoTheme) -> TileFace {
    claim_control(ControlRole::ShortcutsAccess, "shortcuts-tile");
    let c = inks(theme);
    // The upper row is 238 wide; the keys get narrower with the tile.
    let fit = (room(rect).0 / 238.0).min(1.0);
    let key = |label: &'static str, w: f32, on: bool| {
        block(w * fit, 38.0, if on { c.mid } else { c.clear })
            .rounded(px(8.0))
            .text_color(ink(theme))
            .text_size(px(15.0))
            .font_weight(FontWeight::SEMIBOLD)
            .flex()
            .items_center()
            .justify_center()
            .child(label)
    };
    let row = |keys: [gpui::Div; 3]| div().flex().gap(px(8.0)).children(keys);
    let caps = div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(row([
            key("Space", 118.0, true),
            key("\u{2318}K", 56.0, true),
            key("R", 48.0, false),
        ]))
        .child(row([
            key("U", 48.0, false),
            key("F", 48.0, false),
            key("Esc", 62.0, false),
        ]));
    plain(caps, "Space plays, \u{2318}K searches")
}
