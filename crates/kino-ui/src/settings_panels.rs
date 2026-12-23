//! The panels a Settings tile grows into: every option of that tile, as rows.

use gpui::{
    AnyElement, App, Div, ElementId, FontWeight, ObjectFit, Role, SharedString, Toggled, Window,
    div, img, prelude::*, px,
};
use kino_agent::connections::{AgentLink, CommandLink};
use kino_schema::{ALWAYS_ASK_KINDS, AUTO_KINDS, AppIcon, ApprovalMode, CURATED_STAGE_PACKS};

use crate::cinema::{self, ButtonSize, SlabTone, choice_row, ink, slab};
use crate::components::{control_wash, optical_glass_slider_interactive};
use crate::motion::{MotionSpec, lerp};
use crate::new_video::load_stage_theme_assets_by_id;
use crate::settings::{PerfPreset, SettingsEvent, copy_path_words, format_bytes, note_path_copied};
use crate::state::{AppState, STAGE_THEMES, SettingsSection, StageBackgroundMode, StageMotionMode};
use crate::theme::{BundledFonts, KinoTheme, ThemePreference, hex, hexa};
use crate::tool_browser::check_mark;
use crate::ui_rules::{ControlRole, claim_control};

/// A shape a film can have.
pub(crate) struct Shape {
    pub value: &'static str,
    pub name: &'static str,
    /// Width over height.
    pub ratio: f32,
}

pub(crate) const SHAPES: [Shape; 4] = [
    Shape {
        value: "16:9",
        name: "Wide",
        ratio: 16.0 / 9.0,
    },
    Shape {
        value: "1:1",
        name: "Square",
        ratio: 1.0,
    },
    Shape {
        value: "4:5",
        name: "Portrait",
        ratio: 0.8,
    },
    Shape {
        value: "9:16",
        name: "Tall",
        ratio: 9.0 / 16.0,
    },
];

/// The rows of one panel, `panel_w` wide.
pub(crate) fn panel_body<F>(
    section: SettingsSection,
    state: &AppState,
    panel_w: f32,
    browse_packs_open: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> AnyElement
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let body = match section {
        SettingsSection::General => div(),
        SettingsSection::Theme => theme_panel(state, theme, on_event),
        SettingsSection::Home => {
            home_panel(state, panel_w, browse_packs_open, theme, fonts, on_event)
        }
        SettingsSection::Agents => agents_panel(state, theme, fonts, on_event),
        SettingsSection::Video => video_panel(state, theme, on_event),
        SettingsSection::AskFirst => stops_panel(state, theme, fonts, on_event),
        SettingsSection::Alerts => alerts_panel(state, theme, on_event),
        SettingsSection::Performance => performance_panel(state, theme, on_event),
        SettingsSection::Storage => storage_panel(state, theme, on_event),
        SettingsSection::Icon => icon_panel(state, panel_w, theme, on_event),
        SettingsSection::Updates => updates_panel(state, panel_w, theme, fonts, on_event),
    };
    body.into_any_element()
}

/// A column of rows.
fn rows() -> Div {
    div().w_full().flex().flex_col().gap(px(16.0))
}

/// A title over a group of rows.
fn group_title(title: &str, fonts: &BundledFonts) -> Div {
    div()
        .pt(px(18.0))
        .font_family(fonts.display.clone())
        .text_size(px(26.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(crate::reach::says(title.to_string()))
}

/// Widest a row's control gets; the choices of every row share this edge.
const CONTROL_W: f32 = 640.0;

/// A setting: its name and a note on the left, what changes it on the right. In a narrow window
/// the control goes under the name.
fn setting_row(
    title: impl Into<SharedString>,
    note: Option<SharedString>,
    control: impl IntoElement,
) -> Div {
    div()
        .w_full()
        .min_h(px(52.0))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_x(px(24.0))
        .gap_y(px(8.0))
        .child(
            div()
                .flex_1()
                .min_w(px(200.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(20.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(crate::reach::says(title)),
                )
                .children(
                    note.map(|note| div().text_size(px(15.0)).child(crate::reach::says(note))),
                ),
        )
        .child(div().max_w_full().child(control))
}

/// A few controls side by side.
fn side_by_side() -> Div {
    div().flex().flex_wrap().items_center().gap(px(10.0))
}

/// What a row says when there is nothing to press.
fn word(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(16.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(crate::reach::says(text))
}

/// Off and On; a click on the other one sends `event`.
fn switch<F>(
    id: &str,
    spoken: &'static str,
    on: bool,
    event: SettingsEvent,
    theme: &KinoTheme,
    on_event: &F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_pick = on_event.clone();
    let id = ElementId::Name(SharedString::from(id.to_string()));
    div().w(px(148.0)).child(
        choice_row(id, spoken, ["Off", "On"], usize::from(on), theme)
            .compact()
            // Off keeps a plain marker, so a lit switch always means On.
            .when(!on, |row| row.glow(cinema::rest_glow(theme).opacity(0.5)))
            .on_pick(move |_, window, cx| on_pick(event.clone(), window, cx)),
    )
}

/// A button that sends `event` when clicked.
fn button<F>(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    event: SettingsEvent,
    theme: &KinoTheme,
    on_event: &F,
) -> cinema::Button
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_click = on_event.clone();
    cinema::button(ElementId::Name(id.into()), label, theme)
        .size(ButtonSize::Medium)
        .on_click(move |_, window, cx| on_click(event.clone(), window, cx))
}

/// A row with one choice per `(value, label)`; `is_on` marks the saved one and `event` is what
/// a click sends.
fn choices<F>(
    id: &str,
    title: &'static str,
    options: &[(&'static str, &'static str)],
    is_on: impl Fn(&str) -> bool,
    event: impl Fn(&'static str) -> SettingsEvent,
    theme: &KinoTheme,
    on_event: &F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    noted_choices(id, title, None, options, is_on, event, theme, on_event)
}

/// `choices` with a note under the name.
#[allow(clippy::too_many_arguments)]
fn noted_choices<F>(
    id: &str,
    title: &'static str,
    note: Option<&'static str>,
    options: &[(&'static str, &'static str)],
    is_on: impl Fn(&str) -> bool,
    event: impl Fn(&'static str) -> SettingsEvent,
    theme: &KinoTheme,
    on_event: &F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    // A value from an older kino may match none of them: then no marker shows.
    let picked = options
        .iter()
        .position(|(value, _)| is_on(value))
        .unwrap_or(usize::MAX);
    let events: Vec<SettingsEvent> = options.iter().map(|(value, _)| event(value)).collect();
    let on_pick = on_event.clone();
    let id = ElementId::Name(SharedString::from(id.to_string()));
    let row = choice_row(
        id,
        title,
        options.iter().map(|(_, label)| *label),
        picked,
        theme,
    )
    .on_pick(move |i, window, cx| on_pick(events[i].clone(), window, cx));
    setting_row(
        title,
        note.map(SharedString::from),
        div().w(px(CONTROL_W)).max_w_full().child(row),
    )
}

/// `-` value `+`: a number nudged by two small buttons, ids `{key}-dec` and `{key}-inc`.
fn stepper<F>(
    key: &str,
    value: String,
    dec: SettingsEvent,
    inc: SettingsEvent,
    theme: &KinoTheme,
    on_event: &F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let nudge = |part: &str, label: &'static str, spoken: &'static str, event| {
        button(format!("{key}-{part}"), label, event, theme, on_event)
            .size(ButtonSize::Small)
            .width(34.0)
            .quiet()
            .spoken(spoken)
    };
    slab(SlabTone::Shade, theme)
        .h(px(40.0))
        .px(px(3.0))
        .rounded(px(12.0))
        .flex()
        .items_center()
        .child(nudge("dec", "-", "Less", dec))
        .child(
            div()
                .w(px(104.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .child(
                    crate::motion::text_swap(SharedString::from(format!("{key}-value")), value)
                        .spoken(),
                ),
        )
        .child(nudge("inc", "+", "More", inc))
}

// ============================================================================
// Theme
// ============================================================================

fn theme_panel<F>(state: &AppState, theme: &KinoTheme, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    claim_control(ControlRole::ThemePicker, "settings-theme");
    const PICKS: [(ThemePreference, &str, &str); 3] = [
        (ThemePreference::Dark, "dark", "Dark"),
        (ThemePreference::Light, "light", "Light"),
        (ThemePreference::System, "system", "Match Mac"),
    ];
    let pref_of = |value: &str| {
        PICKS
            .iter()
            .find(|(_, key, _)| *key == value)
            .map_or(ThemePreference::System, |(pref, ..)| *pref)
    };
    rows()
        .child(choices(
            "apr-theme",
            "Colors",
            &PICKS.map(|(_, key, label)| (key, label)),
            |val| s.theme_preference == pref_of(val),
            |val| SettingsEvent::SetThemePreference(pref_of(val)),
            theme,
            on_event,
        ))
        .child(setting_row(
            "Reduce motion",
            Some("Fades instead of slides and zooms.".into()),
            switch(
                "apr-reduce-motion",
                "Reduce motion",
                s.reduce_motion,
                SettingsEvent::ToggleReduceMotion,
                theme,
                on_event,
            ),
        ))
        .child(setting_row(
            "Reduce transparency",
            Some("Solid panels that nothing shows through.".into()),
            switch(
                "apr-reduce-transparency",
                "Reduce transparency",
                s.reduce_transparency,
                SettingsEvent::ToggleReduceTransparency,
                theme,
                on_event,
            ),
        ))
}

// ============================================================================
// App icon
// ============================================================================

/// The six icons, large; a click puts one in the Dock.
fn icon_panel<F>(state: &AppState, panel_w: f32, theme: &KinoTheme, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    const GAP: f32 = 12.0;
    let cols = if panel_w >= 520.0 { 3 } else { 2 };
    let col_w = ((panel_w - GAP * (cols as f32 - 1.0)) / cols as f32).floor();
    let side = (col_w - 32.0).min(190.0);
    let (ink, paper) = (ink(theme), theme.bg0);
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .gap_x(px(GAP))
        .gap_y(px(GAP))
        .children(AppIcon::ALL.map(|icon| {
            let in_use = state.settings.app_icon == icon;
            let on_pick = on_event.clone();
            let selector = format!("app-icon-{}", icon.id());
            let mark = crate::motion::presence(
                SharedString::from(format!("app-icon-in-use-{}", icon.id())),
                in_use,
                move |t| {
                    div()
                        .absolute()
                        .right(px(-8.0))
                        .bottom(px(-8.0))
                        .size(px(38.0))
                        .rounded_full()
                        // A rim keeps the mark apart from a picture of its own color.
                        .border_3()
                        .border_color(paper)
                        .bg(ink)
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(t)
                        .child(check_mark(paper))
                },
            );
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .role(Role::Button)
                .aria_label(icon.name())
                .aria_toggled(if in_use {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .w(px(col_w))
                .relative()
                .pt(px(16.0))
                .pb(px(12.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(12.0))
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    on_pick(SettingsEvent::PickAppIcon(icon), window, cx);
                })
                .child(control_wash(22.0, false, theme))
                .child(
                    div()
                        .relative()
                        .size(px(side))
                        .child(crate::app_icons::picture(icon, side))
                        .child(mark),
                )
                .child(
                    div()
                        .text_size(px(18.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(icon.name()),
                )
        }))
}

// ============================================================================
// Home
// ============================================================================

fn home_panel<F>(
    state: &AppState,
    panel_w: f32,
    browse_packs_open: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let scrim_pct = s.scrim_pct.min(70);
    let on_scrim = on_event.clone();
    let scrim_slider = div().w(px(CONTROL_W)).max_w_full().child(
        optical_glass_slider_interactive(
            "apr-scrim-slider",
            scrim_pct as f32 / 70.0,
            None,
            theme,
            move |frac, window, cx| {
                let pct = (frac * 70.0).round().clamp(0.0, 70.0) as u8;
                on_scrim(SettingsEvent::SetScrimPct(pct), window, cx);
            },
        )
        .aria_label("Dark layer"),
    );

    let is_plain = s.stage_mode == StageBackgroundMode::Plain;
    let mode_of = |value: &str| match value {
        "rotate" => StageBackgroundMode::Rotate,
        "pinned" => StageBackgroundMode::Pinned,
        _ => StageBackgroundMode::Plain,
    };
    let motion_of = |value: &str| match value {
        "still" => StageMotionMode::Still,
        _ => StageMotionMode::Ambient,
    };
    rows()
        .child(render_live_preview(state, theme, fonts))
        .child(choices(
            "apr-mode",
            "Background",
            &[
                ("rotate", "New each visit"),
                ("pinned", "Keep one"),
                ("plain", "Plain"),
            ],
            |val| s.stage_mode == mode_of(val),
            |val| SettingsEvent::SetStageMode(mode_of(val)),
            theme,
            on_event,
        ))
        // A plain background has no picture to darken or move.
        .when(!is_plain, |rows| {
            rows.child(choices(
                "apr-motion",
                "Motion",
                &[("ambient", "Moving"), ("still", "Still")],
                |val| s.stage_motion == motion_of(val),
                |val| SettingsEvent::SetStageMotion(motion_of(val)),
                theme,
                on_event,
            ))
            .child(setting_row(
                "Dark layer",
                Some(format!("{scrim_pct}%").into()),
                scrim_slider,
            ))
        })
        .child(render_backgrounds_card(
            state,
            panel_w,
            browse_packs_open,
            theme,
            fonts,
            on_event,
        ))
        .child(setting_row(
            "Secret backgrounds",
            Some("Hidden Home backgrounds.".into()),
            switch(
                "apr-easter-eggs",
                "Secret backgrounds",
                s.easter_eggs,
                SettingsEvent::ToggleEasterEggs,
                theme,
                on_event,
            ),
        ))
}

/// Home in small, with the background, dark layer and mode as they are set now.
fn render_live_preview(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    // A new stage look or mode cross-fades over the old one instead of swapping in one frame.
    let look_key = (
        state.settings.stage_theme_id.clone(),
        state.settings.stage_mode,
    );
    let scrim_pct = state.settings.scrim_pct;
    let frame_theme = *theme;
    let frame_fonts = fonts.clone();
    let stage_frame =
        crate::motion::key_fade("apr-preview-look", look_key, move |previous, key, t| {
            let current = preview_stage_frame(&key.0, key.1, scrim_pct, &frame_theme, &frame_fonts);
            match previous {
                Some(previous) if t < 1.0 => div()
                    .w_full()
                    .relative()
                    .child(preview_stage_frame(
                        &previous.0,
                        previous.1,
                        scrim_pct,
                        &frame_theme,
                        &frame_fonts,
                    ))
                    .child(div().absolute().inset_0().opacity(t).child(current))
                    .into_any_element(),
                _ => current.into_any_element(),
            }
        });

    div().w_full().pb(px(8.0)).child(stage_frame)
}

/// The small stage in the Home panel: the backdrop of one stage look and mode, with a
/// miniature Home screen over it.
fn preview_stage_frame(
    theme_id: &str,
    mode: StageBackgroundMode,
    scrim_pct: u8,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let is_plain = mode == StageBackgroundMode::Plain;
    let assets = load_stage_theme_assets_by_id(theme_id);

    let mut stage_frame = div()
        .w_full()
        .h(px(208.0))
        .rounded(px(14.0))
        .relative()
        .overflow_hidden()
        .bg(if is_plain {
            theme.stage_plain_bg
        } else {
            hex(0x090b10)
        });

    if !is_plain && let Some(poster) = assets.poster.clone() {
        stage_frame = stage_frame.child(
            div().absolute().inset_0().child(
                img(poster)
                    .size_full()
                    .rounded(px(14.0))
                    .object_fit(ObjectFit::Cover),
            ),
        );
        if scrim_pct > 0 {
            stage_frame = stage_frame.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(14.0))
                    .bg(theme.scrim_color(scrim_pct)),
            );
        }
    }

    // Home in small: its line of words and the prompt box under it.
    let mini_ink = if is_plain { ink(theme) } else { hex(0xffffff) };
    let box_fill = if is_plain && !theme.mode.is_dark() {
        hexa(0x12161f1a)
    } else {
        hexa(0x0a0e169e)
    };
    let bar = |w: f32, h: f32, alpha: f32| {
        div()
            .w(px(w))
            .h(px(h))
            .rounded(px(3.0))
            .bg(mini_ink.opacity(alpha))
    };
    stage_frame.child(
        div()
            .absolute()
            .inset_0()
            .p(px(18.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .font_family(fonts.display.clone())
                    .text_size(px(26.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(mini_ink)
                    .child(assets.tagline.clone()),
            )
            .child(
                div()
                    .w(px(280.0))
                    .h(px(52.0))
                    .rounded(px(12.0))
                    .bg(box_fill)
                    .p(px(12.0))
                    .flex()
                    .justify_between()
                    .items_start()
                    .child(bar(116.0, 5.0, 0.5))
                    .child(bar(44.0, 28.0, 0.24).rounded(px(8.0))),
            ),
    )
}

/// Every background to pick from, plus adding and getting more.
pub(crate) fn render_backgrounds_card<F>(
    state: &AppState,
    width: f32,
    browse_packs_open: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    struct PackCardItem {
        id: String,
        name: String,
        builtin: bool,
    }

    let mut packs: Vec<PackCardItem> = Vec::new();
    for meta in STAGE_THEMES {
        if meta.easter_egg {
            let unlocked = state.settings.easter_eggs
                && state.settings.unlocked_stages.iter().any(|u| u == meta.id);
            if !unlocked {
                continue;
            }
        }
        packs.push(PackCardItem {
            id: meta.id.to_string(),
            name: meta.name.to_string(),
            builtin: true,
        });
    }
    for custom in &state.settings.installed_stage_packs {
        if packs.iter().any(|p| p.id == custom.id) {
            continue;
        }
        packs.push(PackCardItem {
            id: custom.id.clone(),
            name: custom.name.clone(),
            builtin: custom.builtin,
        });
    }

    let header = div()
        .w_full()
        .pt(px(14.0))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(26.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(crate::reach::says("Backgrounds")),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(button(
                    "apr-install-folder",
                    "Add from folder",
                    SettingsEvent::InstallPackFromFolder,
                    theme,
                    on_event,
                ))
                .child(button(
                    "apr-browse-packs",
                    if browse_packs_open {
                        "Hide"
                    } else {
                        "Get more"
                    },
                    SettingsEvent::ToggleBrowsePacks,
                    theme,
                    on_event,
                )),
        );

    let cols = if width >= 640.0 {
        3
    } else if width >= 420.0 {
        2
    } else {
        1
    };

    let mut grid = div().w_full().flex().flex_col().gap(px(12.0));
    for chunk in packs.chunks(cols) {
        let mut row = div().w_full().flex().flex_row().gap(px(12.0));
        for item in chunk {
            let in_use = state.settings.stage_mode == StageBackgroundMode::Pinned
                && state.settings.pinned_stage_id == item.id;
            let picture = background_picture(&item.id, in_use, theme);

            let mut name_row = div()
                .w_full()
                .h(px(crate::theme::Geometry::BTN_COMPACT_H))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(item.name.clone()),
                );
            if !item.builtin {
                // The button keeps the click, so the card under it does not pick what goes.
                name_row = name_row.child(
                    button(
                        format!("background-remove-{}", item.id),
                        "Remove",
                        SettingsEvent::UninstallPack(item.id.clone()),
                        theme,
                        on_event,
                    )
                    .size(ButtonSize::Small),
                );
            }

            let on_pick = on_event.clone();
            let id_pick = item.id.clone();
            let selector = format!("background-{}", item.id);
            row = row.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .role(Role::Button)
                    .aria_label(item.name.clone())
                    .aria_toggled(if in_use {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        on_pick(SettingsEvent::PickBackground(id_pick.clone()), window, cx);
                    })
                    .child(picture)
                    .child(name_row),
            );
        }
        for _ in chunk.len()..cols {
            row = row.child(div().flex_1().min_w(px(0.0)));
        }
        grid = grid.child(row);
    }

    let mut drawer = div()
        .w_full()
        .rounded(px(14.0))
        .bg(crate::cinema::soft_fill(theme))
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .text_size(px(20.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(crate::reach::says("More backgrounds")),
        );
    for chunk in CURATED_STAGE_PACKS.chunks(cols) {
        let mut r = div().w_full().flex().flex_row().gap(px(10.0));
        for pack in chunk {
            let installed = state
                .settings
                .installed_stage_packs
                .iter()
                .any(|p| p.id == pack.id);
            r = r.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .rounded(px(12.0))
                    .bg(cinema::soft_fill(theme))
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(word(pack.name))
                    .child(div().text_size(px(14.0)).child(pack.tagline))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .child(format_bytes(pack.size_bytes)),
                            )
                            .child(if installed {
                                word("Installed").into_any_element()
                            } else {
                                button(
                                    format!("curated-inst-{}", pack.id),
                                    "Install",
                                    SettingsEvent::InstallCuratedPack(pack.id.to_string()),
                                    theme,
                                    on_event,
                                )
                                .size(ButtonSize::Small)
                                .into_any_element()
                            }),
                    ),
            );
        }
        for _ in chunk.len()..cols {
            r = r.child(div().flex_1().min_w(px(0.0)));
        }
        drawer = drawer.child(r);
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(header)
        // The pack browser fades and settles in when opened and fades out when hidden.
        .child(crate::motion::presence(
            "apr-browse-drawer",
            browse_packs_open,
            move |t| {
                if t >= 0.999 {
                    return drawer.into_any_element();
                }
                drawer
                    .relative()
                    .top(px(lerp(MotionSpec::ITEM_RISE_PX, 0.0, t)))
                    .opacity(t)
                    .into_any_element()
            },
        ))
        .child(grid)
}

/// One background in the list. The one in use has a ring and a check mark.
fn background_picture(id: &str, in_use: bool, theme: &KinoTheme) -> Div {
    const RADIUS: f32 = 10.0;
    let (ink, paper) = (ink(theme), theme.bg0);
    div()
        .w_full()
        .h(px(110.0))
        .relative()
        .rounded(px(RADIUS))
        .bg(hex(0x0b0e14))
        .when_some(load_stage_theme_assets_by_id(id).poster, |el, poster| {
            el.child(
                img(poster)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .rounded(px(RADIUS))
                    .object_fit(ObjectFit::Cover),
            )
        })
        .child(control_wash(RADIUS, false, theme))
        .child(crate::motion::presence(
            SharedString::from(format!("background-in-use-{id}")),
            in_use,
            move |t| {
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(RADIUS))
                    .border_2()
                    .border_color(ink)
                    .opacity(t)
                    .child(
                        div()
                            .absolute()
                            .top(px(7.0))
                            .right(px(7.0))
                            .size(px(24.0))
                            .rounded_full()
                            .bg(ink)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(check_mark(paper)),
                    )
            },
        ))
}

// ============================================================================
// Agents
// ============================================================================

fn agents_panel<F>(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    rows()
        .child(choices(
            "settings-agent",
            "New videos start with",
            &[
                ("Auto", "Any agent"),
                ("Claude Code", "Claude Code"),
                ("Codex", "Codex"),
                ("Antigravity", "Antigravity"),
            ],
            |app| s.selected_agent_app.eq_ignore_ascii_case(app),
            |app| SettingsEvent::SelectAgentApp(app.to_string()),
            theme,
            on_event,
        ))
        .child(setting_row(
            "Read files and the web",
            None,
            switch(
                "settings-agent-read",
                "Read files and the web",
                s.agent_tools_read,
                SettingsEvent::ToggleAgentToolsRead,
                theme,
                on_event,
            ),
        ))
        .child(setting_row(
            "Find music and clips online",
            Some("Free libraries only.".into()),
            switch(
                "settings-web-media",
                "Find music and clips online",
                s.web_media_search,
                SettingsEvent::ToggleWebMediaSearch,
                theme,
                on_event,
            ),
        ))
        .child(setting_row(
            "Claude dev channels",
            Some("Your notes reach a running Claude session right away.".into()),
            switch(
                "settings-channels",
                "Claude dev channels",
                s.channels_enabled,
                SettingsEvent::ToggleChannels,
                theme,
                on_event,
            ),
        ))
        .child(group_title("Use kino from other apps", fonts))
        .child(render_connections(state, theme, on_event))
        .child(setting_row(
            "Manual setup",
            Some("For agents kino cannot connect itself.".into()),
            side_by_side()
                .child(button(
                    "settings-copy-mcp",
                    "Copy setup",
                    SettingsEvent::CopyMcpConfig,
                    theme,
                    on_event,
                ))
                .child(button(
                    "settings-signin-claude",
                    "Terminal sign-in",
                    SettingsEvent::OpenTerminalSignIn("claude".to_string()),
                    theme,
                    on_event,
                ))
                .child(button(
                    "settings-recheck-agents",
                    "Recheck",
                    SettingsEvent::RecheckReadiness,
                    theme,
                    on_event,
                )),
        ))
}

/// Each agent app and the `kino` command: up to date, or the one button that makes it so.
fn render_connections<F>(state: &AppState, theme: &KinoTheme, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let said = |label: &'static str| word(label).into_any_element();
    let act = |id: String, label: &'static str, event: SettingsEvent| {
        button(id, label, event, theme, on_event).into_any_element()
    };

    // Cursor and VS Code take their own links; Claude Desktop opens a saved extension. kino
    // writes nothing into those apps' files.
    let program = kino_platform::own_program();
    let editor_rows = |card: Div| {
        card.child(setting_row(
            "Cursor",
            None,
            act(
                "connect-cursor".into(),
                "Add",
                SettingsEvent::OpenMcpInstallLink {
                    app: "Cursor",
                    link: kino_platform::cursor_install_link(program),
                },
            ),
        ))
        .child(setting_row(
            "VS Code",
            None,
            act(
                "connect-vscode".into(),
                "Add",
                SettingsEvent::OpenMcpInstallLink {
                    app: "VS Code",
                    link: kino_platform::vscode_install_link(program),
                },
            ),
        ))
        .child(setting_row(
            "Claude Desktop",
            None,
            act(
                "connect-claude-desktop".into(),
                "Add",
                SettingsEvent::SaveClaudeDesktopBundle,
            ),
        ))
    };

    let mut card = rows();
    let Some(links) = &state.connections else {
        return editor_rows(card.child(setting_row("Agents on this Mac", None, said("Checking"))));
    };
    for (client, link) in &links.agents {
        let client = *client;
        let id = format!("connect-{}", client.program());
        let (note, control) = match link {
            AgentLink::UpToDate => (None, said("Connected")),
            AgentLink::NotInstalled => (
                Some("Not on this Mac.".to_string()),
                act(
                    id,
                    "Get",
                    SettingsEvent::OpenExternalInstall(client.install_url().to_string()),
                ),
            ),
            AgentLink::NotConnected => (
                Some("Works in kino. Connect to use from its app too.".to_string()),
                act(id, "Connect", SettingsEvent::ConnectAgent(client)),
            ),
            AgentLink::NeedsUpdate { why, .. } => (
                Some(why.clone()),
                act(id, "Update", SettingsEvent::ConnectAgent(client)),
            ),
            AgentLink::Blocked(why) => (Some(why.clone()), said("Setup issue")),
        };
        card = card.child(setting_row(client.label(), note.map(Into::into), control));
    }
    card = editor_rows(card);

    let install = |label| {
        act(
            "connect-command".to_string(),
            label,
            SettingsEvent::InstallCommand,
        )
    };
    let (note, control) = match &links.command {
        CommandLink::UpToDate(_) => (None, said("Installed")),
        CommandLink::NotInstalled => (
            Some("Type \"kino\" in Terminal.".to_string()),
            install("Install"),
        ),
        CommandLink::NeedsUpdate(_) => (
            Some("Runs another copy of kino.".to_string()),
            install("Update"),
        ),
        CommandLink::Taken(path) => (
            Some(format!("Another program is at {}.", path.display())),
            said("Path in use"),
        ),
    };
    card.child(setting_row(
        "Terminal command",
        note.map(Into::into),
        control,
    ))
}

// ============================================================================
// Video
// ============================================================================

fn video_panel<F>(state: &AppState, theme: &KinoTheme, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let mut body = rows()
        .child(shape_row(state, theme, on_event))
        .child(choices(
            "exp-res",
            "Size",
            &[("720p", "720p"), ("1080p", "1080p"), ("4K", "4K")],
            |val| s.export_resolution.eq_ignore_ascii_case(val),
            |val| SettingsEvent::SetExportResolution(val.to_string()),
            theme,
            on_event,
        ))
        .child(choices(
            "exp-fps",
            "Frame rate",
            &[
                ("24", "24"),
                ("25", "25"),
                ("30", "30"),
                ("50", "50"),
                ("60", "60"),
            ],
            |val| s.export_fps.to_string() == val,
            |val| SettingsEvent::SetExportFps(val.parse().unwrap_or(30)),
            theme,
            on_event,
        ))
        .child(choices(
            "exp-q",
            "Quality",
            &[
                ("small", "Smaller"),
                ("standard", "Standard"),
                ("high", "High"),
            ],
            |val| {
                s.export_quality.eq_ignore_ascii_case(val)
                    || (val == "small" && s.export_quality.eq_ignore_ascii_case("smaller"))
            },
            |val| SettingsEvent::SetExportQuality(val.to_string()),
            theme,
            on_event,
        ))
        .child(choices(
            "exp-fmt",
            "Format",
            &[
                ("mp4", "MP4"),
                ("mov", "MOV"),
                ("webm", "WebM"),
                ("gif", "GIF"),
            ],
            |val| s.export_format.eq_ignore_ascii_case(val),
            |val| SettingsEvent::SetExportFormat(val.to_string()),
            theme,
            on_event,
        ))
        .child(choices(
            "exp-enc",
            "Encoder",
            &[
                ("auto", "Automatic"),
                ("videotoolbox", "Apple hardware"),
                ("software", "Software"),
            ],
            |val| {
                let saved = s.export_encoder.to_lowercase();
                saved == val
                    || (val == "videotoolbox" && saved == "apple")
                    || (val == "software" && saved == "software (cpu)")
            },
            |val| SettingsEvent::SetExportEncoder(val.to_string()),
            theme,
            on_event,
        ));

    // The media tools row only shows when kino cannot export without one of them.
    let missing: Vec<&str> = [
        ("FFmpeg", s.ffmpeg_ok),
        ("FFprobe", s.ffprobe_ok),
        ("Gifski", s.gifski_ok),
    ]
    .into_iter()
    .filter(|(_, ok)| !ok)
    .map(|(name, _)| name)
    .collect();
    if !missing.is_empty() {
        body = body.child(setting_row(
            "Media tools",
            Some(format!("Missing: {}.", missing.join(", ")).into()),
            side_by_side()
                .child(button(
                    "render-copy-brew",
                    "Copy install command",
                    SettingsEvent::CopyBrewInstallCommand,
                    theme,
                    on_event,
                ))
                .child(button(
                    "render-recheck",
                    "Recheck",
                    SettingsEvent::RecheckReadiness,
                    theme,
                    on_event,
                )),
        ));
    }
    body
}

/// The shapes a film can have, drawn at their real proportions.
fn shape_row<F>(state: &AppState, theme: &KinoTheme, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    const CARD_H: f32 = 144.0;
    const RADIUS: f32 = 14.0;
    let glow = cinema::rest_glow(theme);
    let cards = SHAPES.iter().map(|shape| {
        let picked = state.settings.export_aspect == shape.value;
        let on_pick = on_event.clone();
        let id = SharedString::from(format!("exp-asp-{}", shape.name));
        let el = slab(SlabTone::Shade, theme)
            .id(ElementId::Name(id.clone()))
            .size_full()
            .role(Role::RadioButton)
            .aria_label(shape.name)
            .aria_selected(picked)
            .on_click(move |_, window, cx| {
                on_pick(
                    SettingsEvent::SetExportAspect(shape.value.to_string()),
                    window,
                    cx,
                );
            });
        let (words, light) = (ink(theme), if theme.mode.is_dark() { 0.22 } else { 0.3 });
        let ring = crate::motion::tween_on(
            ElementId::Name(SharedString::from(format!("{id}-ring"))),
            picked,
            move |t| {
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(RADIUS))
                    .bg(glow.opacity(light * t))
                    .border_2()
                    .border_color(words.opacity(t))
            },
        );
        let inner = div()
            .size_full()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .child(ring)
            .child(
                div()
                    .relative()
                    .text_size(px(16.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(shape.name),
            );
        div()
            .w(px(CARD_H * shape.ratio))
            .h(px(CARD_H))
            .child(cinema::lit_box(
                ElementId::Name(SharedString::from(format!("{id}-light"))),
                el,
                RADIUS,
                glow,
                0.0,
                theme,
                inner,
            ))
    });
    setting_row(
        "Shape",
        None,
        div()
            .id("exp-asp")
            .role(Role::RadioGroup)
            .aria_label("Shape")
            .w(px(CONTROL_W))
            .max_w_full()
            .flex()
            .flex_wrap()
            .gap(px(12.0))
            .children(cards),
    )
    .items_start()
}

// ============================================================================
// Stop to check
// ============================================================================

/// The mode kino is in now, in words.
fn mode_line(mode: ApprovalMode) -> &'static str {
    match mode {
        ApprovalMode::Ask => "Ask is on: kino asks you before the steps set to Ask me.",
        ApprovalMode::Auto => "Auto is on: kino goes on by itself where a row says so.",
    }
}

/// What Auto mode does with a row, as it is set now. `None` in Ask mode. Every row has its note
/// while Auto is on, so a pick changes the words and never the height.
pub(crate) fn auto_note(mode: ApprovalMode, kind: &str, saved: &str) -> Option<&'static str> {
    if mode == ApprovalMode::Ask {
        return None;
    }
    Some(match saved.to_ascii_lowercase().as_str() {
        "allow" => "Goes on in both modes.",
        "deny" => "Never goes on, also in Auto.",
        _ if AUTO_KINDS.contains(&kind) => "Auto goes on without asking.",
        _ => "Auto still asks you.",
    })
}

/// The answers a row offers. A kind kino always asks about has no Allow.
pub(crate) fn policy_choices(kind: &str) -> &'static [(&'static str, &'static str)] {
    if ALWAYS_ASK_KINDS.contains(&kind) {
        &[("ask", "Ask me"), ("deny", "Never")]
    } else {
        &[("ask", "Ask me"), ("allow", "Allow"), ("deny", "Never")]
    }
}

fn stops_panel<F>(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let auto = state.approval_mode == ApprovalMode::Auto;
    let mut body = rows();
    for (key, title, enabled, event, secs) in [
        (
            "board",
            "Storyboard",
            s.stop_on_storyboard,
            SettingsEvent::ToggleStopStoryboard,
            s.skip_board_under,
        ),
        (
            "rough",
            "Rough cut",
            s.stop_on_rough_cut,
            SettingsEvent::ToggleStopRoughCut,
            s.skip_rough_under,
        ),
        (
            "color",
            "Color and type",
            s.stop_on_color,
            SettingsEvent::ToggleStopColor,
            s.skip_color_under,
        ),
        (
            "sound",
            "Sound mix",
            s.stop_on_sound,
            SettingsEvent::ToggleStopSound,
            s.skip_sound_under,
        ),
    ] {
        let skip = stepper(
            &format!("skip-{key}"),
            format!("Under {secs} s"),
            SettingsEvent::StepSkipUnder {
                stop: key.to_string(),
                delta: -5,
            },
            SettingsEvent::StepSkipUnder {
                stop: key.to_string(),
                delta: 5,
            },
            theme,
            on_event,
        );
        body = body.child(setting_row(
            title,
            Some(if !enabled {
                "Never stops here.".into()
            } else if auto {
                "Auto goes on here, unless your brief asks for this stop.".into()
            } else {
                "Stops so you can check, except in short videos.".into()
            }),
            side_by_side()
                .child(div().opacity(if enabled { 1.0 } else { 0.4 }).child(skip))
                .child(switch(
                    &format!("stop-sw-{key}"),
                    title,
                    enabled,
                    event,
                    theme,
                    on_event,
                )),
        ));
    }

    // The switch itself is beside the note box; here the mode is only said.
    body = body
        .child(word(mode_line(state.approval_mode)))
        .child(group_title("Ask before", fonts));
    for (key, title, current) in [
        (
            "final-render",
            "Final render",
            s.approval_final_render.as_str(),
        ),
        (
            "large-import",
            "Large import",
            s.approval_large_import.as_str(),
        ),
        (
            "delete-scene",
            "Delete a scene",
            s.approval_delete_scene.as_str(),
        ),
        (
            "delete-project",
            "Delete a video",
            s.approval_delete_project.as_str(),
        ),
        (
            "overwrite-export",
            "Overwrite an export",
            s.approval_overwrite_export.as_str(),
        ),
        (
            "share-link",
            "Make a share link",
            s.approval_share_link.as_str(),
        ),
        (
            "crew-budget",
            "Extra agents",
            s.approval_crew_budget.as_str(),
        ),
        (
            "film-site",
            "Film a web page",
            s.approval_film_site.as_str(),
        ),
        (
            "film-app",
            "Record your screen",
            s.approval_film_app.as_str(),
        ),
        (
            "film-risky",
            "Press risky buttons",
            s.approval_film_risky.as_str(),
        ),
    ] {
        body = body.child(noted_choices(
            &format!("appr-{key}"),
            title,
            auto_note(state.approval_mode, key, current),
            policy_choices(key),
            |policy| current.eq_ignore_ascii_case(policy),
            |policy| SettingsEvent::SetApprovalPolicy {
                key: key.to_string(),
                policy: policy.to_string(),
            },
            theme,
            on_event,
        ));
    }

    body.child(group_title("Counts as big", fonts))
        .child(setting_row(
            "Renders over",
            None,
            stepper(
                "appr-frames",
                format!("{} frames", s.limit_final_render_frames),
                SettingsEvent::StepFinalRenderFrames(-100),
                SettingsEvent::StepFinalRenderFrames(100),
                theme,
                on_event,
            ),
        ))
        .child(setting_row(
            "Imports over",
            None,
            stepper(
                "appr-mb",
                format!("{} MB", s.limit_import_mb),
                SettingsEvent::StepImportMegabytes(-50),
                SettingsEvent::StepImportMegabytes(50),
                theme,
                on_event,
            ),
        ))
}

// ============================================================================
// Alerts
// ============================================================================

fn alerts_panel<F>(state: &AppState, theme: &KinoTheme, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    use crate::state::NotifyState;
    let s = &state.settings;
    let permission: AnyElement = match s.notify_permission {
        NotifyState::Allowed => word("Allowed").into_any_element(),
        NotifyState::Unavailable => word("Installed app only").into_any_element(),
        NotifyState::Ask => button(
            "notify-allow",
            "Allow",
            SettingsEvent::RequestNotifyPermission,
            theme,
            on_event,
        )
        .into_any_element(),
        NotifyState::Denied => button(
            "notify-allow",
            "Open System Settings",
            SettingsEvent::OpenExternalInstall(
                "x-apple.systempreferences:com.apple.Notifications-Settings.extension".to_string(),
            ),
            theme,
            on_event,
        )
        .into_any_element(),
    };
    let mut list = rows()
        .child(setting_row(
            "Questions and finished films",
            Some("When kino needs you, saves a film or fails, and you are in another app.".into()),
            switch(
                "notify-needs-you",
                "Questions and finished films",
                s.notify_needs_you,
                SettingsEvent::ToggleNotifyNeedsYou,
                theme,
                on_event,
            ),
        ))
        .child(setting_row(
            "Agent stopped",
            Some("When an agent finishes its turn, and you are in another app.".into()),
            switch(
                "notify-quiet",
                "Agent stopped",
                s.notify_quiet,
                SettingsEvent::ToggleNotifyQuiet,
                theme,
                on_event,
            ),
        ))
        .child(setting_row("Notifications from macOS", None, permission))
        .child(setting_row(
            "Trackpad taps",
            Some("A small tap under your finger when you pick or drop something.".into()),
            switch(
                "trackpad-taps",
                "Trackpad taps",
                s.trackpad_taps,
                SettingsEvent::ToggleTaps,
                theme,
                on_event,
            ),
        ));

    if cfg!(target_os = "macos") {
        let total = state.permissions.core_total_count();
        let allowed = state.permissions.core_allowed_count();
        let ready = state.permissions.all_core_ready();
        let summary = if total == 0 {
            "Screen Recording, Input Monitoring, Accessibility, Microphone, and folders."
                .to_string()
        } else if ready {
            "All core permissions are enabled.".to_string()
        } else {
            format!("{allowed} of {total} core permissions enabled.")
        };
        let label = if ready || total == 0 {
            "Manage"
        } else {
            "Set up"
        };
        list = list.child(setting_row(
            "Mac permissions",
            Some(summary.into()),
            button(
                "alerts-open-permissions",
                label,
                SettingsEvent::OpenPermissions,
                theme,
                on_event,
            ),
        ));
    }

    list
}

// ============================================================================
// Performance
// ============================================================================

fn performance_panel<F>(state: &AppState, theme: &KinoTheme, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    claim_control(ControlRole::PerformancePresets, "settings-perf");
    let preset_of = |value: &str| match value {
        "quiet" => PerfPreset::Quiet,
        "max" => PerfPreset::Max,
        _ => PerfPreset::Balanced,
    };
    // No marker shows when the numbers below are changed by hand.
    let preset = PerfPreset::of(s);
    let mut speed = choices(
        "settings-perf",
        "Speed",
        &[
            ("quiet", "Quiet"),
            ("balanced", "Balanced"),
            ("max", "Full"),
        ],
        |val| preset == Some(preset_of(val)),
        |val| SettingsEvent::SetPerformancePreset(preset_of(val)),
        theme,
        on_event,
    );
    if let Some(preset) = preset {
        speed = speed.child(div().w_full().text_size(px(15.0)).child(preset.caption()));
    }
    rows()
        .child(speed)
        .child(choices(
            "render-par",
            "Frames at once",
            &[
                ("0", "Auto"),
                ("1", "1"),
                ("2", "2"),
                ("4", "4"),
                ("6", "6"),
                ("8", "8"),
            ],
            |val| s.render_frames_at_once.to_string() == val,
            |val| SettingsEvent::SetRenderFramesAtOnce(val.parse().unwrap_or(0)),
            theme,
            on_event,
        ))
        .child(choices(
            "settings-helper",
            "Agents at once",
            &[("1", "1"), ("2", "2"), ("3", "3"), ("4", "4")],
            |val| s.max_helper_agents.to_string() == val,
            |val| SettingsEvent::SetMaxHelperAgents(val.parse().unwrap_or(1)),
            theme,
            on_event,
        ))
        .child(choices(
            "render-gpu",
            "Draw films with",
            &[("auto", "Graphics card"), ("processor", "Processor only")],
            |val| s.render_gpu.eq_ignore_ascii_case(val),
            |val| SettingsEvent::SetRenderGpu(val.to_string()),
            theme,
            on_event,
        ))
        .child(choices(
            "render-draft",
            "Preview width",
            &[("480", "480 px"), ("640", "640 px"), ("960", "960 px")],
            |val| s.render_draft_size.to_string() == val,
            |val| SettingsEvent::SetRenderDraftSize(val.parse().unwrap_or(640)),
            theme,
            on_event,
        ))
        .child(setting_row(
            "Memory kept free",
            None,
            stepper(
                "render-mem",
                format!("{}%", s.render_free_mem_pct),
                SettingsEvent::StepRenderFreeMemPct(-5),
                SettingsEvent::StepRenderFreeMemPct(5),
                theme,
                on_event,
            ),
        ))
        .child(setting_row(
            "Mac permissions",
            Some("Screen Recording, Accessibility, Microphone and folders.".into()),
            button(
                "render-sys-screenrec",
                "Check",
                SettingsEvent::OpenPermissions,
                theme,
                on_event,
            ),
        ))
}

// ============================================================================
// Storage
// ============================================================================

fn storage_panel<F>(state: &AppState, theme: &KinoTheme, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let cache_row = |kind: &'static str,
                     key: &str,
                     title: &'static str,
                     used: u64,
                     limit_mb: u32,
                     step_mb: i32,
                     extra: AnyElement| {
        setting_row(
            title,
            Some(format!("{} used", format_bytes(used)).into()),
            side_by_side()
                .child(stepper(
                    key,
                    format!("{limit_mb} MB"),
                    SettingsEvent::StepCacheLimitMb {
                        kind: kind.to_string(),
                        delta: -step_mb,
                    },
                    SettingsEvent::StepCacheLimitMb {
                        kind: kind.to_string(),
                        delta: step_mb,
                    },
                    theme,
                    on_event,
                ))
                .child(extra),
        )
    };
    let on_copy = on_event.clone();
    rows()
        .child(setting_row(
            "Data folder",
            Some(s.storage_path.clone().into()),
            side_by_side()
                .child(
                    cinema::button("storage-copy-path", copy_path_words(), theme)
                        .size(ButtonSize::Medium)
                        .width(110.0)
                        .on_click(move |_, window, cx| {
                            note_path_copied(window, cx);
                            on_copy(SettingsEvent::CopyStoragePath, window, cx);
                        }),
                )
                .child(button(
                    "storage-reveal",
                    "Show in Finder",
                    SettingsEvent::OpenStorageFolder,
                    theme,
                    on_event,
                )),
        ))
        .child(cache_row(
            "renders",
            "cache-r",
            "Render cache",
            s.render_cache_used_bytes,
            s.render_cache_mb,
            256,
            button(
                "cache-r-clear",
                "Clear",
                SettingsEvent::ClearCache("renders".into()),
                theme,
                on_event,
            )
            .into_any_element(),
        ))
        .child(cache_row(
            "preview",
            "cache-p",
            "Preview cache",
            s.preview_cache_used_bytes,
            s.preview_cache_mb,
            256,
            switch(
                "cache-p-toggle",
                "Data folder",
                s.preview_cache_enabled,
                SettingsEvent::TogglePreviewCache,
                theme,
                on_event,
            )
            .into_any_element(),
        ))
        .child(cache_row(
            "frames",
            "cache-f",
            "Frame cache",
            s.frame_cache_used_bytes,
            s.frame_cache_mb,
            128,
            button(
                "cache-f-clear",
                "Clear",
                SettingsEvent::ClearCache("frames".into()),
                theme,
                on_event,
            )
            .into_any_element(),
        ))
        .child(setting_row(
            "Everything kino can make again",
            Some("Renders, previews and frames. Your videos stay.".into()),
            button(
                "cache-clear-all",
                "Clear all",
                SettingsEvent::ClearCache("all".into()),
                theme,
                on_event,
            ),
        ))
}

// ============================================================================
// Updates
// ============================================================================

/// Where the update is, and the one button that moves it on.
pub(crate) fn update_step(
    state: &AppState,
) -> (String, Option<(&'static str, &'static str, SettingsEvent)>) {
    use kino_platform::UpdateStatus;
    let s = &state.settings;
    let version = s.update_ready_version.clone().unwrap_or_default();
    let check = ("updates-check", "Check now", SettingsEvent::CheckForUpdates);
    match s.update_status {
        UpdateStatus::Disabled => (s.update_error.clone().unwrap_or_default(), None),
        UpdateStatus::Idle => (format!("kino {}", state.app_version), Some(check)),
        UpdateStatus::Checking => ("Checking".to_string(), None),
        UpdateStatus::UpToDate => ("Up to date".to_string(), Some(check)),
        UpdateStatus::Available => (
            format!("kino {version} is out"),
            Some((
                "updates-download",
                "Download",
                SettingsEvent::DownloadUpdate,
            )),
        ),
        UpdateStatus::Downloading => (format!("Downloading {}%", s.update_progress_pct), None),
        UpdateStatus::ReadyToRestart => (
            format!("kino {version} is ready"),
            Some(("updates-restart", "Restart", SettingsEvent::RestartToUpdate)),
        ),
        UpdateStatus::Error => (
            s.update_error
                .clone()
                .unwrap_or_else(|| "The update failed.".to_string()),
            Some(check),
        ),
    }
}

fn updates_panel<F>(
    state: &AppState,
    panel_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    use kino_platform::UpdateStatus;
    let s = &state.settings;
    let (status, action) = update_step(state);
    let mut actions = side_by_side();
    if let Some((id, label, event)) = action {
        actions = actions.child(button(id, label, event, theme, on_event));
    }
    // The download page stays one click away when the app cannot finish the update itself.
    if matches!(
        s.update_status,
        UpdateStatus::Available | UpdateStatus::Error
    ) && s.update_ready_version.is_some()
    {
        actions = actions.child(button(
            "updates-open-release",
            "Open release",
            SettingsEvent::OpenExternalInstall(
                "https://github.com/bayshores/kino/releases/latest".to_string(),
            ),
            theme,
            on_event,
        ));
    }
    rows()
        .child(setting_row(
            format!("kino {}", state.app_version),
            Some(status.into()),
            actions,
        ))
        .child(setting_row(
            "Check automatically",
            Some("kino never restarts without asking.".into()),
            switch(
                "updates-auto",
                "Check automatically",
                s.auto_check_updates,
                SettingsEvent::ToggleAutoCheckUpdates,
                theme,
                on_event,
            ),
        ))
        .child(group_title("What's new", fonts))
        .child(crate::whats_new::render_whats_new_list(
            panel_w, theme, fonts,
        ))
}
