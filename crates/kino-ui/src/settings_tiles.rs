//! What each Settings tile shows: a drawing of the setting as it is now, and one line of words.
//! The drawings are plain shapes, silver for what is on and clear for what is off, and change
//! with the setting. `settings_faces` draws them and what they do when the pointer comes.

use gpui::{
    AnyElement, Background, FontWeight, Hsla, SharedString, div, img, linear_color_stop,
    linear_gradient, prelude::*, px,
};
use kino_schema::ApprovalMode;

use crate::cinema::ink;
use crate::mascots::{CAST, Roster};
use crate::motion::tween;
use crate::new_video::load_stage_theme_assets_by_id;
use crate::settings::{PerfPreset, Rect, TILE_PAD, TILE_RADIUS, Tile};
use crate::settings_faces::{self as faces, Age};
use crate::state::{
    AppScreen, AppState, NotifyState, SettingsSection, StageBackgroundMode, StageMotionMode,
};
use crate::theme::{BundledFonts, KinoTheme, ThemePreference, hex, hexa};
use crate::ui_rules::{ControlRole, claim_control};

/// A tile's content.
pub(crate) struct TileFace {
    /// Fills the tile, under its words; made for each moment of its play.
    pub picture: Box<dyn FnOnce(Age) -> AnyElement>,
    /// How long it plays when the pointer comes; 0 for a picture that does not.
    pub secs: f32,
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
    pub(crate) shine: Background,
    /// A second thing beside it.
    pub(crate) steel: Hsla,
    /// Between on and off.
    pub(crate) mid: Hsla,
    /// What is off.
    pub(crate) clear: Hsla,
    /// Words on `pale`.
    pub(crate) on_pale: Hsla,
}

impl Inks {
    /// The fill of a shape that is on or off.
    pub(crate) fn of(self, on: bool) -> Background {
        if on { self.shine } else { self.clear.into() }
    }
}

/// Two tones of silver, from the top of a shape to its foot.
pub(crate) fn silver(top: u32, foot: u32) -> Background {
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
        Tile::Mods => crate::settings_mods::mods_face(rect, state, theme),
        Tile::Video => video_face(rect, state, theme),
        Tile::Stops => stops_face(rect, state, theme),
        Tile::Alerts => alerts_face(rect, state, theme),
        Tile::Performance => performance_face(rect, state, theme),
        Tile::Storage => storage_face(rect, state, theme),
        Tile::Icon => icon_face(rect, state, theme),
        Tile::Updates => updates_face(state, theme, fonts),
        Tile::Shortcuts => shortcuts_face(rect, theme),
    }
}

/// A drawing over the tile's words, inside its padding.
pub(crate) fn plain(
    secs: f32,
    fact: impl Into<SharedString>,
    picture: impl FnOnce(Age) -> AnyElement + 'static,
) -> TileFace {
    TileFace {
        picture: Box::new(move |age| {
            div()
                .absolute()
                .top(px(TILE_PAD))
                .left(px(TILE_PAD))
                .right(px(TILE_PAD))
                .bottom(px(WORDS_H))
                .child(picture(age))
                .into_any_element()
        }),
        secs,
        fact: fact.into(),
        on_picture: false,
    }
}

/// Room for a drawing inside a tile.
pub(crate) fn room(rect: Rect) -> (f32, f32) {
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
    plain(faces::THEME_SECS, fact, move |age| {
        tween("settings-theme-cut", cut, move |cut| {
            faces::theme_halves(cut, high, age)
        })
        .into_any_element()
    })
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
        return plain(0.0, "Plain", move |_| {
            div()
                .size_full()
                .flex()
                .items_center()
                .child(
                    block(w * 0.62, 56.0, c.clear)
                        .rounded(px(14.0))
                        .p(px(12.0))
                        .child(block(w * 0.24, 8.0, c.pale)),
                )
                .into_any_element()
        });
    }
    let assets = load_stage_theme_assets_by_id(shown_background(state));
    let layer = || div().absolute().inset_0().rounded(px(TILE_RADIUS));
    let scrim = theme.scrim_color(s.scrim_pct);
    let (tile_w, room_h) = (rect.w, rect.h - WORDS_H);
    let picture = move |age| {
        let mut picture = layer().bg(hex(0x05070b));
        if let Some(poster) = assets.poster.clone() {
            picture = picture.child(faces::home_picture(poster, age));
        }
        picture = picture
            .child(layer().bg(scrim))
            .child(layer().bg(linear_gradient(
                180.0,
                linear_color_stop(hex(0x05070b).opacity(0.0), 0.35),
                linear_color_stop(hex(0x05070b).opacity(0.86), 1.0),
            )));
        if let Some(hero) = assets.hero.clone() {
            let size = hero.size(0);
            let ratio = size.width.0 as f32 / (size.height.0 as f32).max(1.0);
            let h = (room_h * 0.62).min(tile_w * 0.6 / ratio.max(0.1));
            picture = picture.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(room_h))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(img(hero).w(px(h * ratio)).h(px(h))),
            );
        }
        picture.into_any_element()
    };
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
        picture: Box::new(picture),
        secs: faces::HOME_SECS,
        fact: format!("{moves}, {which}").into(),
        on_picture: true,
    }
}

/// The agents' mascots taking turns; one kino is not connected to is only a dark shape.
fn agents_face(rect: Rect, state: &AppState, theme: &KinoTheme) -> TileFace {
    let links = state.connections.as_ref();
    let locked = crate::settings_agents::locked(links);
    let on: Vec<&str> = CAST
        .iter()
        .zip(locked)
        .filter(|(_, locked)| !locked)
        .map(|(client, _)| client.label())
        .collect();
    let fact = match (links, on.is_empty()) {
        (None, _) => "Checking".to_string(),
        (_, true) => "None connected yet".to_string(),
        _ => on.join(", "),
    };
    let show = Roster {
        locked,
        in_view: state.screen == AppScreen::Settings(SettingsSection::General),
        theme: *theme,
    };
    let h = rect.h - WORDS_H - 2.0;
    TileFace {
        picture: Box::new(move |_| {
            div()
                .absolute()
                .top(px(10.0))
                .left_0()
                .right_0()
                .h(px(h))
                .child(show)
                .into_any_element()
        }),
        secs: 0.0,
        fact: fact.into(),
        on_picture: false,
    }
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
    let ratios: Vec<f32> = shapes.iter().map(|shape| shape.ratio).collect();
    let picked = shapes
        .iter()
        .position(|shape| shape.value == s.export_aspect);
    plain(
        faces::VIDEO_SECS,
        format!("{name}, {}, {format}", s.export_resolution),
        move |age| faces::film_shapes(ratios, side, picked, c, age),
    )
}

/// The four points where kino can stop, as gates over a strip of film.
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
    let fact = match stops.iter().filter(|on| **on).count() {
        0 if auto => "Auto goes on by itself".to_string(),
        0 => "Never stops to ask".to_string(),
        1 => "Asks you at 1 point".to_string(),
        n => format!("Asks you at {n} points"),
    };
    let (h, words) = (room(rect).1.min(97.0), ink(theme));
    plain(faces::stops_secs(stops), fact, move |age| {
        faces::film_gates(stops, h, c, words, age)
    })
}

/// A Mac notice as kino posts it; clear while kino posts none.
fn alerts_face(rect: Rect, state: &AppState, theme: &KinoTheme) -> TileFace {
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
    let w = room(rect).0;
    plain(faces::ALERT_SECS, fact, move |age| {
        faces::notice(card, w, age)
    })
}

/// How hard kino works the Mac: more solid bars for more.
fn performance_face(rect: Rect, state: &AppState, theme: &KinoTheme) -> TileFace {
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
    let fact = match s.max_helper_agents {
        0 | 1 => "One agent at a time".to_string(),
        n => format!("Up to {n} agents at once"),
    };
    plain(faces::BARS_SECS, fact, move |age| {
        faces::bars(on, w, h, c, age)
    })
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

/// Renders, previews and the room left, as reels of film.
fn storage_face(rect: Rect, state: &AppState, theme: &KinoTheme) -> TileFace {
    let s = &state.settings;
    let c = inks(theme);
    let renders = s.render_cache_used_bytes;
    let previews = s.preview_cache_used_bytes + s.frame_cache_used_bytes;
    let limit = [s.render_cache_mb, s.preview_cache_mb, s.frame_cache_mb]
        .into_iter()
        .map(|mb| u64::from(mb) * 1_000_000)
        .sum::<u64>();
    let left = limit.saturating_sub(renders + previews);
    let h = room(rect).1.min(88.0);
    let fact = format!(
        "{} of renders, {} of previews",
        round_size(renders),
        round_size(previews)
    );
    plain(faces::REELS_SECS, fact, move |age| {
        faces::reels([renders, previews, left], h, c, age)
    })
}

/// The icon kino wears in the Dock.
fn icon_face(rect: Rect, state: &AppState, theme: &KinoTheme) -> TileFace {
    let icon = state.settings.app_icon;
    let (w, h) = room(rect);
    let (side, theme) = (h.min(120.0), *theme);
    plain(faces::ICONS_SECS, icon.name(), move |age| {
        faces::icon_fan(icon, side, w, &theme, age)
    })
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
    let (font, color) = (fonts.display.clone(), inks(theme).pale);
    plain(faces::DIGITS_SECS, fact, move |age| {
        faces::rolling_version(&version, 100.0, age)
            .mt(px(-8.0))
            .font_family(font)
            .text_size(px(size))
            .line_height(px(100.0))
            .font_weight(FontWeight::BOLD)
            .text_color(color)
            .whitespace_nowrap()
            .into_any_element()
    })
}

/// Six keys that work in kino; the two the words name are brighter.
fn shortcuts_face(rect: Rect, theme: &KinoTheme) -> TileFace {
    claim_control(ControlRole::ShortcutsAccess, "shortcuts-tile");
    let c = inks(theme);
    // The upper row is 238 wide; the keys get narrower with the tile.
    let fit = (room(rect).0 / 238.0).min(1.0);
    let words = ink(theme);
    plain(
        faces::KEYS_SECS,
        "Space plays, \u{2318}K searches",
        move |age| faces::keys(fit, c, words, age),
    )
}
