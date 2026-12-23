//! The panels a Settings tile grows into: every option of that tile, as rows.

use gpui::{
    AnyElement, App, Div, ElementId, FontWeight, ObjectFit, Role, SharedString, Stateful, Toggled,
    Window, div, img, linear_color_stop, linear_gradient, prelude::*, px,
};
use kino_agent::connections::{AgentLink, CommandLink};
use kino_schema::CURATED_STAGE_PACKS;

use crate::components::{
    ChipTone, badge_chip, control_wash, liquid_glass_stage_pod, optical_glass_slider_interactive,
    segment_item, segmented_control, setting_row,
};
use crate::motion::{MotionSpec, lerp};
use crate::new_video::load_stage_theme_assets_by_id;
use crate::settings::{
    SettingsEvent, action_pill_button, copy_path_button, format_bytes, note_path_copied,
    sapphire_switch,
};
use crate::state::{AppState, STAGE_THEMES, SettingsSection, StageBackgroundMode, StageMotionMode};
use crate::theme::{BundledFonts, KinoTheme, ThemePreference, hex, hexa};
use crate::tool_browser::check_mark;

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
        SettingsSection::Alerts => alerts_panel(state, theme, fonts, on_event),
        SettingsSection::Performance => performance_panel(state, theme, fonts, on_event),
        SettingsSection::Storage => storage_panel(state, theme, fonts, on_event),
        SettingsSection::Updates => updates_panel(state, theme, fonts, on_event),
    };
    body.into_any_element()
}

/// A column of groups.
fn rows() -> Div {
    div().w_full().flex().flex_col().gap(px(6.0))
}

/// A small title over a group of rows.
fn group_title(title: &str, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    div()
        .pt(px(14.0))
        .pb(px(2.0))
        .font_family(fonts.display.clone())
        .text_size(px(15.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.fg0)
        .child(title.to_string())
}

/// A switch that sends `event` when clicked.
fn switch<F>(
    id: &str,
    on: bool,
    event: SettingsEvent,
    state: &AppState,
    theme: &KinoTheme,
    on_event: &F,
) -> Stateful<Div>
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_click = on_event.clone();
    sapphire_switch(id, on, state.settings.reduce_motion, theme)
        .on_click(move |_, window, cx| on_click(event.clone(), window, cx))
}

/// A button that sends `event` when clicked.
fn button<F>(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    event: SettingsEvent,
    theme: &KinoTheme,
    on_event: &F,
) -> Stateful<Div>
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let on_click = on_event.clone();
    action_pill_button(id, label, primary, theme)
        .on_click(move |_, window, cx| on_click(event.clone(), window, cx))
}

/// One segmented choice per `(value, label)`; `is_on` marks the saved one and `event` is
/// what a click sends.
fn choice_items<F>(
    id_prefix: &str,
    choices: &[(&'static str, &'static str)],
    is_on: impl Fn(&str) -> bool,
    event: impl Fn(&str) -> SettingsEvent,
    theme: &KinoTheme,
    on_event: &F,
) -> Vec<Stateful<Div>>
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    choices
        .iter()
        .map(|&(val, label)| {
            let on_set = on_event.clone();
            let picked = event(val);
            segment_item(
                ElementId::Name(SharedString::from(format!("{id_prefix}-{val}"))),
                label,
                is_on(val),
                theme,
            )
            .on_click(move |_, window, cx| {
                on_set(picked.clone(), window, cx);
            })
        })
        .collect()
}

/// `-` value `+`: a number nudged by two small buttons, ids `{key}-dec` and `{key}-inc`.
fn stepper<F>(
    key: &str,
    value: String,
    dec: SettingsEvent,
    inc: SettingsEvent,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(button(format!("{key}-dec"), "-", false, dec, theme, on_event).px(px(10.0)))
        .child(
            div()
                .min_w(px(72.0))
                .flex()
                .items_center()
                .justify_center()
                .font_family(fonts.display.clone())
                .text_size(px(12.5))
                .text_color(theme.fg0)
                .child(crate::motion::text_swap(
                    SharedString::from(format!("{key}-value")),
                    value,
                )),
        )
        .child(button(format!("{key}-inc"), "+", false, inc, theme, on_event).px(px(10.0)))
}

// ============================================================================
// Theme
// ============================================================================

fn theme_panel<F>(state: &AppState, theme: &KinoTheme, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let items = [
        (ThemePreference::Dark, "Dark"),
        (ThemePreference::Light, "Light"),
        (ThemePreference::System, "Match Mac"),
    ]
    .into_iter()
    .map(|(pref, label)| {
        let on_pick = on_event.clone();
        segment_item(
            ElementId::Name(SharedString::from(format!(
                "apr-theme-{}",
                pref.label().to_lowercase()
            ))),
            label,
            s.theme_preference == pref,
            theme,
        )
        .on_click(move |_, window, cx| {
            on_pick(SettingsEvent::SetThemePreference(pref), window, cx);
        })
    })
    .collect();

    rows()
        .child(setting_row(
            "Theme",
            None,
            segmented_control(items, theme),
            theme,
        ))
        .child(setting_row(
            "Reduce motion",
            Some("Fades instead of slides and zooms.".into()),
            switch(
                "apr-reduce-motion",
                s.reduce_motion,
                SettingsEvent::ToggleReduceMotion,
                state,
                theme,
                on_event,
            ),
            theme,
        ))
        .child(setting_row(
            "Reduce transparency",
            Some("Solid panels instead of glass.".into()),
            switch(
                "apr-reduce-transparency",
                s.reduce_transparency,
                SettingsEvent::ToggleReduceTransparency,
                state,
                theme,
                on_event,
            ),
            theme,
        ))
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
    let mode_items = [
        (StageBackgroundMode::Rotate, "Each visit"),
        (StageBackgroundMode::Pinned, "Keep one"),
        (StageBackgroundMode::Plain, "Plain"),
    ]
    .into_iter()
    .map(|(mode, label)| {
        let on_pick = on_event.clone();
        segment_item(
            ElementId::Name(SharedString::from(format!("apr-mode-{label}"))),
            label,
            s.stage_mode == mode,
            theme,
        )
        .on_click(move |_, window, cx| {
            on_pick(SettingsEvent::SetStageMode(mode), window, cx);
        })
    })
    .collect();
    let motion_items = [
        (StageMotionMode::Ambient, "Moving", "apr-motion-ambient"),
        (StageMotionMode::Still, "Still", "apr-motion-still"),
    ]
    .into_iter()
    .map(|(mode, label, id)| {
        let on_pick = on_event.clone();
        segment_item(id, label, s.stage_motion == mode, theme).on_click(move |_, window, cx| {
            on_pick(SettingsEvent::SetStageMotion(mode), window, cx);
        })
    })
    .collect();

    let scrim_pct = s.scrim_pct.min(70);
    let on_scrim = on_event.clone();
    let scrim_slider = div().w(px(220.0)).child(optical_glass_slider_interactive(
        "apr-scrim-slider",
        scrim_pct as f32 / 70.0,
        None,
        theme,
        move |frac, window, cx| {
            let pct = (frac * 70.0).round().clamp(0.0, 70.0) as u8;
            on_scrim(SettingsEvent::SetScrimPct(pct), window, cx);
        },
    ));

    let is_plain = s.stage_mode == StageBackgroundMode::Plain;
    rows()
        .child(render_live_preview(state, theme, fonts))
        .child(setting_row(
            "Background",
            None,
            segmented_control(mode_items, theme),
            theme,
        ))
        // A plain background has no picture to darken or move.
        .when(!is_plain, |rows| {
            rows.child(setting_row(
                "Motion",
                None,
                segmented_control(motion_items, theme),
                theme,
            ))
            .child(setting_row(
                "Dark layer",
                Some(format!("{scrim_pct}%").into()),
                scrim_slider,
                theme,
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
                s.easter_eggs,
                SettingsEvent::ToggleEasterEggs,
                state,
                theme,
                on_event,
            ),
            theme,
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
        })
        .border_1()
        .border_color(theme.line_soft);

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

    let mini_pod = |label: String| {
        if is_plain {
            div()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(999.0))
                .bg(theme.tahoe_glass_bg)
                .border_1()
                .border_color(theme.tahoe_glass_border)
                .text_size(px(9.5))
                .text_color(theme.dock_ink)
                .child(label)
        } else {
            liquid_glass_stage_pod(theme, 999.0)
                .h(px(20.0))
                .px(px(8.0))
                .text_size(px(9.5))
                .text_color(hex(0xf2f6ff))
                .child(label)
        }
    };

    let mini_top = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(mini_pod("kino  Home".to_string()))
        .when(!is_plain, |top| top.child(mini_pod(assets.name.clone())));

    let mini_ink = if is_plain { theme.fg0 } else { hex(0xf2f4f8) };
    let mini_hero = div()
        .flex_1()
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .font_family(fonts.display.clone())
        .text_size(px(19.0))
        .font_weight(FontWeight::EXTRA_BOLD)
        .text_color(mini_ink)
        .child(assets.tagline.clone());

    let (mini_card_bg, mini_card_rim) = if is_plain && !theme.mode.is_dark() {
        (hexa(0x12161f10), hexa(0x12161f24))
    } else {
        (hexa(0x0a0e169e), hexa(0xffffff34))
    };
    let bar = |w: f32, h: f32, alpha: f32| {
        div()
            .w(px(w))
            .h(px(h))
            .rounded(px(3.0))
            .bg(mini_ink.opacity(alpha))
    };
    let mini_composer = div()
        .w_full()
        .flex()
        .flex_row()
        .justify_center()
        .gap(px(5.0))
        .child(
            div()
                .w(px(168.0))
                .h(px(34.0))
                .rounded(px(8.0))
                .bg(mini_card_bg)
                .border_1()
                .border_color(mini_card_rim)
                .p(px(7.0))
                .flex()
                .flex_col()
                .justify_between()
                .child(bar(74.0, 3.0, 0.42))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(4.0))
                        .child(bar(22.0, 6.0, 0.2))
                        .child(bar(28.0, 6.0, 0.2)),
                ),
        )
        .child(
            div()
                .w(px(38.0))
                .h(px(34.0))
                .rounded(px(8.0))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(hex(0x2a5894), 0.0),
                    linear_color_stop(hex(0x16335a), 1.0),
                ))
                .border_1()
                .border_color(hexa(0x8ecbff99)),
        );

    stage_frame.child(
        div()
            .absolute()
            .inset_0()
            .p(px(10.0))
            .flex()
            .flex_col()
            .justify_between()
            .child(mini_top)
            .child(mini_hero)
            .child(mini_composer),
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
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child("Backgrounds"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .child(button(
                    "apr-install-folder",
                    "Add from folder",
                    false,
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
                    browse_packs_open,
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
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg0)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(item.name.clone()),
                );
            if !item.builtin {
                let on_rm = on_event.clone();
                let id_rm = item.id.clone();
                name_row = name_row.child(
                    action_pill_button(
                        format!("background-remove-{}", item.id),
                        "Remove",
                        false,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        // The card under the button would pick the background being removed.
                        cx.stop_propagation();
                        on_rm(SettingsEvent::UninstallPack(id_rm.clone()), window, cx);
                    }),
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
        .bg(theme.bg0)
        .border_1()
        .border_color(theme.line_soft)
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child("More backgrounds"),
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
                    .bg(theme.well)
                    .border_1()
                    .border_color(theme.line_soft)
                    .p(px(11.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child(pack.name),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.fg1)
                            .child(pack.tagline),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_family(fonts.display.clone())
                                    .text_size(px(10.5))
                                    .text_color(theme.fg2)
                                    .child(format_bytes(pack.size_bytes)),
                            )
                            .child(button(
                                format!("curated-inst-{}", pack.id),
                                if installed { "Installed" } else { "Install" },
                                installed,
                                SettingsEvent::InstallCuratedPack(pack.id.to_string()),
                                theme,
                                on_event,
                            )),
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
    let (ink, paper) = (theme.fg0, theme.bg0);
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
    let app_items = ["Auto", "Claude Code", "Codex", "Antigravity"]
        .into_iter()
        .map(|app| {
            let on_pick = on_event.clone();
            segment_item(
                ElementId::Name(SharedString::from(format!("settings-agent-{app}"))),
                app,
                s.selected_agent_app.eq_ignore_ascii_case(app),
                theme,
            )
            .on_click(move |_, window, cx| {
                on_pick(SettingsEvent::SelectAgentApp(app.to_string()), window, cx);
            })
        })
        .collect();

    rows()
        .child(setting_row(
            "Default agent",
            Some("Starts new videos made in kino.".into()),
            segmented_control(app_items, theme),
            theme,
        ))
        .child(setting_row(
            "Read files and the web",
            None,
            switch(
                "settings-agent-read",
                s.agent_tools_read,
                SettingsEvent::ToggleAgentToolsRead,
                state,
                theme,
                on_event,
            ),
            theme,
        ))
        .child(setting_row(
            "Find music and clips online",
            Some("Free libraries only.".into()),
            switch(
                "settings-web-media",
                s.web_media_search,
                SettingsEvent::ToggleWebMediaSearch,
                state,
                theme,
                on_event,
            ),
            theme,
        ))
        .child(setting_row(
            "Claude dev channels",
            Some("Your notes reach a running Claude session right away.".into()),
            switch(
                "settings-channels",
                s.channels_enabled,
                SettingsEvent::ToggleChannels,
                state,
                theme,
                on_event,
            ),
            theme,
        ))
        .child(group_title("Use kino from other apps", theme, fonts))
        .child(render_connections(state, theme, fonts, on_event))
        .child(setting_row(
            "Manual setup",
            Some("For agents kino cannot connect itself.".into()),
            div()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .child(button(
                    "settings-copy-mcp",
                    "Copy setup",
                    false,
                    SettingsEvent::CopyMcpConfig,
                    theme,
                    on_event,
                ))
                .child(button(
                    "settings-signin-claude",
                    "Terminal sign-in",
                    false,
                    SettingsEvent::OpenTerminalSignIn("claude".to_string()),
                    theme,
                    on_event,
                ))
                .child(button(
                    "settings-recheck-agents",
                    "Recheck",
                    false,
                    SettingsEvent::RecheckReadiness,
                    theme,
                    on_event,
                )),
            theme,
        ))
}

/// Each agent app and the `kino` command: up to date, or the one button that makes it so.
fn render_connections<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let chip = |label: &'static str, tone: ChipTone| {
        badge_chip(label, tone, theme, fonts).into_any_element()
    };
    let act = |id: String, label: &'static str, primary: bool, event: SettingsEvent| {
        button(id, label, primary, event, theme, on_event).into_any_element()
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
                false,
                SettingsEvent::OpenMcpInstallLink {
                    app: "Cursor",
                    link: kino_platform::cursor_install_link(program),
                },
            ),
            theme,
        ))
        .child(setting_row(
            "VS Code",
            None,
            act(
                "connect-vscode".into(),
                "Add",
                false,
                SettingsEvent::OpenMcpInstallLink {
                    app: "VS Code",
                    link: kino_platform::vscode_install_link(program),
                },
            ),
            theme,
        ))
        .child(setting_row(
            "Claude Desktop",
            None,
            act(
                "connect-claude-desktop".into(),
                "Add",
                false,
                SettingsEvent::SaveClaudeDesktopBundle,
            ),
            theme,
        ))
    };

    let mut card = rows();
    let Some(links) = &state.connections else {
        return editor_rows(card.child(setting_row(
            "Agents on this Mac",
            None,
            chip("Checking", ChipTone::Neutral),
            theme,
        )));
    };
    for (client, link) in &links.agents {
        let client = *client;
        let id = format!("connect-{}", client.program());
        let (note, control) = match link {
            AgentLink::UpToDate => (None, chip("Connected", ChipTone::Ok)),
            AgentLink::NotInstalled => (
                Some("Not on this Mac.".to_string()),
                act(
                    id,
                    "Get",
                    false,
                    SettingsEvent::OpenExternalInstall(client.install_url().to_string()),
                ),
            ),
            AgentLink::NotConnected => (
                Some("Works in kino. Connect to use from its app too.".to_string()),
                act(id, "Connect", true, SettingsEvent::ConnectAgent(client)),
            ),
            AgentLink::NeedsUpdate { why, .. } => (
                Some(why.clone()),
                act(id, "Update", true, SettingsEvent::ConnectAgent(client)),
            ),
            AgentLink::Blocked(why) => (Some(why.clone()), chip("Setup issue", ChipTone::Error)),
        };
        card = card.child(setting_row(
            client.label(),
            note.map(Into::into),
            control,
            theme,
        ));
    }
    card = editor_rows(card);

    let install = |label| {
        act(
            "connect-command".to_string(),
            label,
            true,
            SettingsEvent::InstallCommand,
        )
    };
    let (note, control) = match &links.command {
        CommandLink::UpToDate(_) => (None, chip("Installed", ChipTone::Ok)),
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
            chip("Path in use", ChipTone::Neutral),
        ),
    };
    card.child(setting_row(
        "Terminal command",
        note.map(Into::into),
        control,
        theme,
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
    let row = |title: &'static str, items: Vec<Stateful<Div>>| {
        setting_row(title, None, segmented_control(items, theme), theme)
    };
    let mut body = rows()
        .child(row(
            "Format",
            choice_items(
                "exp-fmt",
                &[
                    ("mp4", "MP4"),
                    ("webm", "WebM"),
                    ("mov", "MOV"),
                    ("gif", "GIF"),
                ],
                |val| s.export_format.eq_ignore_ascii_case(val),
                |val| SettingsEvent::SetExportFormat(val.to_string()),
                theme,
                on_event,
            ),
        ))
        .child(row(
            "Shape",
            choice_items(
                "exp-asp",
                &[
                    ("16:9", "16:9"),
                    ("9:16", "9:16"),
                    ("1:1", "1:1"),
                    ("4:5", "4:5"),
                ],
                |val| s.export_aspect == val,
                |val| SettingsEvent::SetExportAspect(val.to_string()),
                theme,
                on_event,
            ),
        ))
        .child(row(
            "Size",
            choice_items(
                "exp-res",
                &[("720p", "720p"), ("1080p", "1080p"), ("4K", "4K")],
                |val| s.export_resolution.eq_ignore_ascii_case(val),
                |val| SettingsEvent::SetExportResolution(val.to_string()),
                theme,
                on_event,
            ),
        ))
        .child(row(
            "Frame rate",
            choice_items(
                "exp-fps",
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
            ),
        ))
        .child(row(
            "Quality",
            choice_items(
                "exp-q",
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
            ),
        ))
        .child(row(
            "Encoder",
            choice_items(
                "exp-enc",
                &[
                    ("auto", "Auto"),
                    ("videotoolbox", "Apple hardware"),
                    ("software", "Software"),
                ],
                |val| {
                    s.export_encoder.eq_ignore_ascii_case(val)
                        || (val == "videotoolbox" && s.export_encoder.eq_ignore_ascii_case("apple"))
                        || (val == "software"
                            && s.export_encoder.eq_ignore_ascii_case("software (cpu)"))
                },
                |val| SettingsEvent::SetExportEncoder(val.to_string()),
                theme,
                on_event,
            ),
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
            div()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .child(button(
                    "render-copy-brew",
                    "Copy install command",
                    true,
                    SettingsEvent::CopyBrewInstallCommand,
                    theme,
                    on_event,
                ))
                .child(button(
                    "render-recheck",
                    "Recheck",
                    false,
                    SettingsEvent::RecheckReadiness,
                    theme,
                    on_event,
                )),
            theme,
        ));
    }
    body
}

// ============================================================================
// Stop to check
// ============================================================================

fn stops_panel<F>(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let mut body = rows().child(setting_row(
        "Auto mode",
        Some(
            "No stops until the video is done. Still asks before deleting, overwriting or sharing."
                .into(),
        ),
        switch(
            "settings-auto-mode",
            s.auto_mode,
            SettingsEvent::ToggleAutoMode,
            state,
            theme,
            on_event,
        ),
        theme,
    ));
    for (key, title, enabled, event, secs) in [
        (
            "board",
            "Storyboard",
            s.stops_at(s.stop_on_storyboard),
            SettingsEvent::ToggleStopStoryboard,
            s.skip_board_under,
        ),
        (
            "rough",
            "Rough cut",
            s.stops_at(s.stop_on_rough_cut),
            SettingsEvent::ToggleStopRoughCut,
            s.skip_rough_under,
        ),
        (
            "color",
            "Color and type",
            s.stops_at(s.stop_on_color),
            SettingsEvent::ToggleStopColor,
            s.skip_color_under,
        ),
        (
            "sound",
            "Sound mix",
            s.stops_at(s.stop_on_sound),
            SettingsEvent::ToggleStopSound,
            s.skip_sound_under,
        ),
    ] {
        let skip = stepper(
            &format!("skip-{key}"),
            format!("under {secs} s"),
            SettingsEvent::StepSkipUnder {
                stop: key.to_string(),
                delta: -5,
            },
            SettingsEvent::StepSkipUnder {
                stop: key.to_string(),
                delta: 5,
            },
            theme,
            fonts,
            on_event,
        );
        body = body.child(setting_row(
            title,
            Some(if enabled {
                "Stops so you can check. Skipped for short videos.".into()
            } else {
                "Never stops here.".into()
            }),
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(14.0))
                .child(div().opacity(if enabled { 1.0 } else { 0.4 }).child(skip))
                .child(switch(
                    &format!("stop-sw-{key}"),
                    enabled,
                    event,
                    state,
                    theme,
                    on_event,
                )),
            theme,
        ));
    }

    body = body.child(group_title("Ask before", theme, fonts));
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
    ] {
        let choices = choice_items(
            &format!("appr-{key}"),
            &[("ask", "Ask"), ("allow", "Allow"), ("deny", "Deny")],
            |policy| current.eq_ignore_ascii_case(policy),
            |policy| SettingsEvent::SetApprovalPolicy {
                key: key.to_string(),
                policy: policy.to_string(),
            },
            theme,
            on_event,
        );
        body = body.child(setting_row(
            title,
            None,
            segmented_control(choices, theme),
            theme,
        ));
    }

    body.child(group_title("Counts as big", theme, fonts))
        .child(setting_row(
            "Renders over",
            None,
            stepper(
                "appr-frames",
                format!("{} frames", s.limit_final_render_frames),
                SettingsEvent::StepFinalRenderFrames(-100),
                SettingsEvent::StepFinalRenderFrames(100),
                theme,
                fonts,
                on_event,
            ),
            theme,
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
                fonts,
                on_event,
            ),
            theme,
        ))
}

// ============================================================================
// Alerts
// ============================================================================

fn alerts_panel<F>(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    use crate::state::NotifyState;
    let s = &state.settings;
    let permission: AnyElement = match s.notify_permission {
        NotifyState::Allowed => {
            badge_chip("Allowed", ChipTone::Ok, theme, fonts).into_any_element()
        }
        NotifyState::Unavailable => {
            badge_chip("Installed app only", ChipTone::Neutral, theme, fonts).into_any_element()
        }
        NotifyState::Ask => button(
            "notify-allow",
            "Allow",
            true,
            SettingsEvent::RequestNotifyPermission,
            theme,
            on_event,
        )
        .into_any_element(),
        NotifyState::Denied => button(
            "notify-allow",
            "Open System Settings",
            false,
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
            "Tell me when an agent finishes",
            Some("While kino is in the background.".into()),
            switch(
                "notify-quiet",
                s.notify_quiet,
                SettingsEvent::ToggleNotifyQuiet,
                state,
                theme,
                on_event,
            ),
            theme,
        ))
        .child(setting_row("macOS notifications", None, permission, theme));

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
                !ready && total > 0,
                SettingsEvent::OpenPermissions,
                theme,
                on_event,
            ),
            theme,
        ));
    }

    list
}

// ============================================================================
// Performance
// ============================================================================

fn performance_panel<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: &F,
) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let s = &state.settings;
    let row = |title: &'static str, items: Vec<Stateful<Div>>| {
        setting_row(title, None, segmented_control(items, theme), theme)
    };
    rows()
        .child(row(
            "Frames at once",
            choice_items(
                "render-par",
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
            ),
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
                fonts,
                on_event,
            ),
            theme,
        ))
        .child(row(
            "Agents at once",
            choice_items(
                "settings-helper",
                &[("1", "1"), ("2", "2"), ("3", "3"), ("4", "4")],
                |val| s.max_helper_agents.to_string() == val,
                |val| SettingsEvent::SetMaxHelperAgents(val.parse().unwrap_or(1)),
                theme,
                on_event,
            ),
        ))
        .child(row(
            "Graphics card",
            choice_items(
                "render-gpu",
                &[("auto", "Auto (GPU)"), ("processor", "CPU only")],
                |val| s.render_gpu.eq_ignore_ascii_case(val),
                |val| SettingsEvent::SetRenderGpu(val.to_string()),
                theme,
                on_event,
            ),
        ))
        .child(row(
            "Preview size while editing",
            choice_items(
                "render-draft",
                &[("480", "480 px"), ("640", "640 px"), ("960", "960 px")],
                |val| s.render_draft_size.to_string() == val,
                |val| SettingsEvent::SetRenderDraftSize(val.parse().unwrap_or(640)),
                theme,
                on_event,
            ),
        ))
        .child(setting_row(
            "Mac permissions",
            Some(
                "Screen Recording, Input Monitoring, Accessibility, Microphone, and folders."
                    .into(),
            ),
            button(
                "render-sys-screenrec",
                "Check permissions",
                false,
                SettingsEvent::OpenPermissions,
                theme,
                on_event,
            ),
            theme,
        ))
}

// ============================================================================
// Storage
// ============================================================================

fn storage_panel<F>(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts, on_event: &F) -> Div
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
            Some(format!("{} of {limit_mb} MB", format_bytes(used)).into()),
            stepper(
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
                fonts,
                on_event,
            )
            .child(extra),
            theme,
        )
    };
    let on_copy = on_event.clone();
    rows()
        .child(setting_row(
            "Data folder",
            Some(s.storage_path.clone().into()),
            div()
                .flex()
                .flex_row()
                .gap(px(6.0))
                .child(copy_path_button(theme).on_click(move |_, window, cx| {
                    note_path_copied(window, cx);
                    on_copy(SettingsEvent::CopyStoragePath, window, cx);
                }))
                .child(button(
                    "storage-reveal",
                    "Show in Finder",
                    false,
                    SettingsEvent::OpenStorageFolder,
                    theme,
                    on_event,
                )),
            theme,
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
                false,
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
                s.preview_cache_enabled,
                SettingsEvent::TogglePreviewCache,
                state,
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
                false,
                SettingsEvent::ClearCache("frames".into()),
                theme,
                on_event,
            )
            .into_any_element(),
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

fn updates_panel<F>(state: &AppState, theme: &KinoTheme, fonts: &BundledFonts, on_event: &F) -> Div
where
    F: Fn(SettingsEvent, &mut Window, &mut App) + Clone + 'static,
{
    use kino_platform::UpdateStatus;
    let s = &state.settings;
    let (status, action) = update_step(state);
    let mut actions = div().flex().flex_row().gap(px(8.0));
    if let Some((id, label, event)) = action {
        let primary = !matches!(event, SettingsEvent::CheckForUpdates);
        actions = actions.child(button(id, label, primary, event, theme, on_event));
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
            false,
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
            theme,
        ))
        .child(setting_row(
            "Check automatically",
            Some("kino never restarts without asking.".into()),
            switch(
                "updates-auto",
                s.auto_check_updates,
                SettingsEvent::ToggleAutoCheckUpdates,
                state,
                theme,
                on_event,
            ),
            theme,
        ))
        .child(group_title("What's new", theme, fonts))
        .child(crate::whats_new::render_whats_new_list(theme))
}
