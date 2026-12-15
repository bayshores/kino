//! Reusable GPUI UI primitives enforcing kino's exact shared geometry and color tokens.
//!
//! Screen modules should compose these helpers instead of inventing ad-hoc pixel heights,
//! border weights, or theme-dependent ink colors.

use gpui::{
    AnyElement, BoxShadow, Div, ElementId, FontWeight, Hsla, PathBuilder, Pixels, Point,
    SharedString, Stateful, canvas, div, hsla, linear_color_stop, linear_gradient, point,
    prelude::*, px,
};

use crate::state::{DockLayout, VoiceState};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hexa};

/// Optical glass backlight tone used on crystal buttons and floating pods.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrystalTone {
    Neutral,
    Sapphire,
    SeaGlass,
    Amber,
    Crimson,
}

/// Builds a multi-layer Tahoe Liquid Glass shadow stack:
/// 1. Inner top specular catchlight rim (`1px` bright edge)
/// 2. Optional inner bottom refraction glow (sapphire / sea-glass / amber)
/// 3. Deep soft floating cast shadow underneath
pub fn glass_shadows(glow: Option<Hsla>, deep: bool, theme: &KinoTheme) -> Vec<BoxShadow> {
    if theme.reduce_transparency {
        return vec![BoxShadow {
            color: theme.glass_shadow,
            offset: point(px(0.0), px(if deep { 6.0 } else { 3.0 })),
            blur_radius: px(if deep { 14.0 } else { 8.0 }),
            spread_radius: px(-2.0),
            inset: false,
        }];
    }
    let mut shadows = vec![
        BoxShadow {
            color: theme.glass_specular,
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(1.0),
            spread_radius: px(0.0),
            inset: true,
        },
        BoxShadow {
            color: theme.glass_shadow,
            offset: point(px(0.0), px(if deep { 14.0 } else { 6.0 })),
            blur_radius: px(if deep { 30.0 } else { 14.0 }),
            spread_radius: px(if deep { -6.0 } else { -3.0 }),
            inset: false,
        },
    ];
    if let Some(glow_color) = glow {
        shadows.push(BoxShadow {
            color: glow_color,
            offset: point(px(0.0), px(-3.0)),
            blur_radius: px(10.0),
            spread_radius: px(0.0),
            inset: true,
        });
    }
    shadows
}

/// Floating smoked Tahoe Liquid Glass pod (partitioned topbar capsules, floating bars).
pub fn liquid_glass_pod(theme: &KinoTheme, radius: f32) -> Div {
    let mut pod = div()
        .h(px(Geometry::BTN_H))
        .rounded(px(radius))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(theme.glass_top, 0.0),
            linear_color_stop(theme.glass_bottom, 1.0),
        ))
        .border_1()
        .border_color(theme.glass_rim)
        .shadow(glass_shadows(None, false, theme))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .px(px(6.0));
    if !theme.reduce_transparency {
        pod = pod.relative();
    }
    pod
}

/// Elevated Tahoe Liquid Glass sheet (Pull-Up Videos Vault, Redo Popover, Inspector surfaces).
pub fn liquid_glass_sheet(theme: &KinoTheme, radius: f32) -> Div {
    div()
        .rounded(px(radius))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(theme.glass_top, 0.0),
            linear_color_stop(theme.glass_bottom, 1.0),
        ))
        .border_1()
        .border_color(theme.glass_rim)
        .shadow(glass_shadows(None, true, theme))
}

/// Brushed dark obsidian metal recessed well (segmented tracks, machined composers, timeline tray).
pub fn machined_well(theme: &KinoTheme, radius: f32) -> Div {
    let shadows = vec![
        BoxShadow {
            color: theme.metal_inset,
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(5.0),
            spread_radius: px(0.0),
            inset: true,
        },
        BoxShadow {
            color: theme.glass_specular.opacity(0.32),
            offset: point(px(0.0), px(-1.0)),
            blur_radius: px(0.5),
            spread_radius: px(0.0),
            inset: true,
        },
    ];
    div()
        .rounded(px(radius))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(theme.metal_top, 0.0),
            linear_color_stop(theme.metal_bottom, 1.0),
        ))
        .border_1()
        .border_color(theme.metal_rim)
        .shadow(shadows)
}

/// Dimensional optical crystal button with vertical gradient, top specular catchlight,
/// and optional bottom internal backlight glow (`Sapphire`, `SeaGlass`, `Amber`, `Neutral`).
pub fn crystal_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: CrystalTone,
    height: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let (top, bottom, rim, glow, fg) = match tone {
        CrystalTone::Neutral => (
            theme.glass_top,
            theme.glass_bottom,
            theme.glass_rim,
            None,
            theme.fg0,
        ),
        CrystalTone::Sapphire => (
            theme.sapphire_top,
            theme.sapphire_bottom,
            theme.sapphire_rim,
            Some(theme.sapphire_glow),
            theme.sapphire_ink,
        ),
        CrystalTone::SeaGlass => (
            theme.lock_top,
            theme.lock_bottom,
            theme.lock_rim,
            Some(theme.lock_glow),
            theme.lock_ink,
        ),
        CrystalTone::Amber => (
            theme.redo_top,
            theme.redo_bottom,
            theme.redo_rim,
            Some(theme.redo_glow),
            theme.redo_ink,
        ),
        CrystalTone::Crimson => (
            theme.rec.opacity(0.85),
            theme.rec,
            theme.rec,
            Some(theme.rec.opacity(0.45)),
            theme.on_rec,
        ),
    };

    div()
        .id(id)
        .h(px(height))
        .px(px(14.0))
        .rounded(px(999.0))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(top, 0.0),
            linear_color_stop(bottom, 1.0),
        ))
        .border_1()
        .border_color(rim)
        .shadow(glass_shadows(glow, false, theme))
        .text_color(fg)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(7.0))
        .cursor_pointer()
        .hover(|s| s.opacity(0.94))
        .active(|s| s.opacity(0.82))
        .child(label.into())
}

/// Morphing Liquid Glass control button:
/// At rest (`morph_t = 0.0`) shows a quiet bespoke geometric symbol; as `morph_t` glides
/// smoothly toward `1.0` on hover, the pill expands smoothly to reveal the plain-English label
/// directly inside the button (zero static tooltip bloat).
#[allow(clippy::too_many_arguments)]
pub fn morphing_glass_control(
    id: impl Into<ElementId>,
    icon: AnyElement,
    label: impl Into<SharedString>,
    morph_t: f32,
    active: bool,
    tone: CrystalTone,
    expanded_label_w: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let t = morph_t.clamp(0.0, 1.0);
    let label_str: SharedString = label.into();
    let label_w = (expanded_label_w * t).max(0.0);
    let show_label = t > 0.04;

    let (top, bottom, rim, glow, fg) = if active {
        match tone {
            CrystalTone::Sapphire => (
                theme.sapphire_top,
                theme.sapphire_bottom,
                theme.sapphire_rim,
                Some(theme.sapphire_glow),
                theme.sapphire_ink,
            ),
            CrystalTone::SeaGlass => (
                theme.lock_top,
                theme.lock_bottom,
                theme.lock_rim,
                Some(theme.lock_glow),
                theme.lock_ink,
            ),
            CrystalTone::Amber => (
                theme.redo_top,
                theme.redo_bottom,
                theme.redo_rim,
                Some(theme.redo_glow),
                theme.redo_ink,
            ),
            _ => (
                theme.dock_pill_active,
                theme.glass_bottom,
                theme.sapphire_rim,
                Some(theme.sapphire_glow),
                theme.fg0,
            ),
        }
    } else if t > 0.05 {
        (
            theme.glass_top,
            theme.glass_bottom,
            theme.glass_rim,
            None,
            theme.fg0,
        )
    } else {
        (
            hsla(0.0, 0.0, 0.0, 0.0),
            hsla(0.0, 0.0, 0.0, 0.0),
            hsla(0.0, 0.0, 0.0, 0.0),
            None,
            theme.fg_mid,
        )
    };

    let mut btn = div()
        .id(id)
        .h(px(28.0))
        .px(px(8.0 + 4.0 * t))
        .rounded(px(999.0))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(top, 0.0),
            linear_color_stop(bottom, 1.0),
        ))
        .border_1()
        .border_color(rim)
        .when(active || t > 0.12, |el| el.shadow(glass_shadows(glow, false, theme)))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(if show_label { 6.0 * t } else { 0.0 }))
        .text_color(fg)
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .child(icon);

    if show_label {
        btn = btn.child(
            div()
                .w(px(label_w))
                .overflow_hidden()
                .whitespace_nowrap()
                .opacity(((t - 0.12) / 0.88).clamp(0.0, 1.0))
                .child(label_str),
        );
    }

    btn
}

/// Optical Liquid Glass switch (`S1`) with smooth animated thumb slide (`slide_t in [0.0, 1.0]`).
pub fn optical_glass_switch(
    id: impl Into<ElementId>,
    checked: bool,
    slide_t: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let t = slide_t.clamp(0.0, 1.0);
    let track_bg = if checked {
        linear_gradient(
            180.0,
            linear_color_stop(theme.lock_top, 0.0),
            linear_color_stop(theme.lock_bottom, 1.0),
        )
    } else {
        linear_gradient(
            180.0,
            linear_color_stop(theme.metal_top, 0.0),
            linear_color_stop(theme.metal_bottom, 1.0),
        )
    };
    let track_rim = if checked {
        theme.lock_rim
    } else {
        theme.metal_rim
    };
    let knob_left = 2.0 + 18.0 * t;

    div()
        .id(id)
        .w(px(42.0))
        .h(px(24.0))
        .rounded(px(999.0))
        .relative()
        .bg(track_bg)
        .border_1()
        .border_color(track_rim)
        .shadow(vec![
            BoxShadow {
                color: theme.metal_inset,
                offset: point(px(0.0), px(1.5)),
                blur_radius: px(4.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: if checked {
                    theme.lock_glow
                } else {
                    hsla(0.0, 0.0, 0.0, 0.0)
                },
                offset: point(px(0.0), px(-2.0)),
                blur_radius: px(6.0),
                spread_radius: px(0.0),
                inset: true,
            },
        ])
        .cursor_pointer()
        .child(
            div()
                .absolute()
                .top(px(2.0))
                .left(px(knob_left))
                .w(px(18.0))
                .h(px(18.0))
                .rounded(px(999.0))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(hexa(0xffffffff), 0.0),
                    linear_color_stop(hexa(0xdce5f2ff), 1.0),
                ))
                .shadow(vec![BoxShadow {
                    color: hexa(0x00000055),
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(5.0),
                    spread_radius: px(0.0),
                    inset: false,
                }]),
        )
}

/// Optical recessed brushed-metal slider with sapphire light rail and crystal lens thumb.
pub fn optical_glass_slider(
    value_fraction: f32,
    width: f32,
    theme: &KinoTheme,
) -> Div {
    let frac = value_fraction.clamp(0.0, 1.0);
    let track_w = width.max(60.0);
    let fill_w = (track_w * frac).clamp(6.0, track_w);
    let thumb_left = (track_w * frac - 7.0).clamp(0.0, (track_w - 14.0).max(0.0));

    div()
        .w(px(track_w))
        .h(px(18.0))
        .relative()
        .flex()
        .items_center()
        .child(
            machined_well(theme, 999.0)
                .w_full()
                .h(px(6.0))
                .overflow_hidden()
                .child(
                    div()
                        .w(px(fill_w))
                        .h_full()
                        .rounded(px(999.0))
                        .bg(linear_gradient(
                            90.0,
                            linear_color_stop(theme.sapphire_top, 0.0),
                            linear_color_stop(theme.accent, 1.0),
                        )),
                ),
        )
        .child(
            div()
                .absolute()
                .top(px(2.0))
                .left(px(thumb_left))
                .w(px(14.0))
                .h(px(14.0))
                .rounded(px(999.0))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(hexa(0xffffffff), 0.0),
                    linear_color_stop(hexa(0xd8e4f5ff), 1.0),
                ))
                .border_1()
                .border_color(theme.sapphire_rim)
                .shadow(vec![BoxShadow {
                    color: hexa(0x00000066),
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(6.0),
                    spread_radius: px(0.0),
                    inset: false,
                }]),
        )
}

/// Semantic chip tone for `badge_chip`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipTone {
    Neutral,
    /// Brand `#f7d417` yellow fill paired with fixed `#121212` ink (`theme.on_yellow`).
    Yellow,
    Ok,
    Error,
    /// Active screen recording pill (`#f0281c` fill + `#ffffff` ink).
    Rec,
    /// Multi-agent identity badge paired with fixed `#121212` ink (`theme.on_who`).
    Agent(usize),
}

/// Standard topbar / toolbar worded pill button (`BTN_H = 34px`, Tahoe Liquid Glass).
pub fn top_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let tone = if active {
        CrystalTone::Sapphire
    } else {
        CrystalTone::Neutral
    };
    crystal_button(id, label, tone, Geometry::BTN_H, theme)
}

/// Compact worded button for inline actions (`BTN_COMPACT_H = 32px`, Liquid Glass pill).
pub fn compact_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let border = if active {
        theme.sapphire_rim
    } else {
        theme.glass_rim
    };
    let bg = if active {
        linear_gradient(
            180.0,
            linear_color_stop(theme.sapphire_top, 0.0),
            linear_color_stop(theme.sapphire_bottom, 1.0),
        )
    } else {
        linear_gradient(
            180.0,
            linear_color_stop(theme.glass_top, 0.0),
            linear_color_stop(theme.glass_bottom, 1.0),
        )
    };
    let fg = if active { theme.sapphire_ink } else { theme.fg0 };

    div()
        .id(id)
        .h(px(Geometry::BTN_COMPACT_H))
        .px(px(12.0))
        .rounded(px(999.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(Geometry::GAP))
        .bg(bg)
        .border_1()
        .border_color(border)
        .shadow(glass_shadows(
            active.then_some(theme.sapphire_glow),
            false,
            theme,
        ))
        .text_color(fg)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|s| s.opacity(0.92))
        .active(|s| s.opacity(0.82))
        .child(label.into())
}

/// Optical sapphire crystal primary action button (`Export`, `New video`, `Send`, `Create link`).
/// Never uses flat stark white fills.
pub fn solid_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let height = if primary {
        Geometry::BTN_PRIMARY_H
    } else {
        Geometry::BTN_H
    };
    crystal_button(id, label, CrystalTone::Sapphire, height, theme)
}

/// Brand yellow CTA button (`Pick A`, highlighted confirm). Always pairs `#f7d417` with fixed `#121212` ink.
pub fn yellow_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let height = if primary {
        Geometry::BTN_PRIMARY_H
    } else {
        Geometry::BTN_H
    };

    div()
        .id(id)
        .h(px(height))
        .px(px(15.0))
        .rounded(px(Geometry::RADIUS_CHROME))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(Geometry::GAP))
        .bg(theme.yellow)
        .border_1()
        .border_color(theme.yellow)
        .text_color(theme.on_yellow)
        .text_size(px(Geometry::TEXT_BODY))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|s| s.opacity(0.92))
        .active(|s| s.opacity(0.82))
        .child(label.into())
}

/// Topbar icon-only glass button (`ICON_BTN_W` responsive width x `BTN_H = 34px`).
pub fn icon_button(
    id: impl Into<ElementId>,
    glyph: impl Into<SharedString>,
    active: bool,
    window_w: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let border = if active {
        theme.cta_sapphire_border
    } else {
        theme.tahoe_glass_border
    };
    let bg = if active {
        theme.dock_pill_active
    } else {
        theme.tahoe_glass_bg
    };
    let hover_bg = if active {
        theme.dock_pill_active
    } else {
        theme.tahoe_glass_hover
    };

    div()
        .id(id)
        .w(px(Geometry::icon_btn_w_for_width(window_w)))
        .h(px(Geometry::BTN_H))
        .rounded(px(Geometry::RADIUS_PILL))
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_color(theme.fg0)
        .text_size(px(Geometry::TEXT_BODY))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .active(|s| s.opacity(0.82))
        .child(glyph.into())
}

/// Single option inside `segmented_control`. Uses calm smoked optical crystal pill (never flat white).
pub fn segment_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let fg = if active { theme.fg0 } else { theme.fg1 };

    let mut el = div()
        .id(id)
        .h_full()
        .px(px(12.0))
        .rounded(px(999.0))
        .flex()
        .items_center()
        .justify_center()
        .text_color(fg)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .whitespace_nowrap()
        .cursor_pointer()
        .child(label.into());

    if active {
        el = el
            .bg(linear_gradient(
                180.0,
                linear_color_stop(theme.glass_top, 0.0),
                linear_color_stop(theme.glass_bottom, 1.0),
            ))
            .border_1()
            .border_color(theme.glass_rim)
            .shadow(glass_shadows(Some(theme.sapphire_glow.opacity(0.45)), false, theme));
    } else {
        let hover_bg = theme.dock_pill_bg;
        el = el.hover(move |s| s.bg(hover_bg));
    }

    el
}

/// Recessed brushed-obsidian metal segmented switcher (`Mine | Tests | Trash`, `Library | References`).
/// Zero 1px internal dividers.
pub fn segmented_control(items: Vec<Stateful<Div>>, theme: &KinoTheme) -> Div {
    let mut container = machined_well(theme, 999.0)
        .h(px(Geometry::BTN_H))
        .p(px(3.0))
        .gap(px(2.0))
        .flex()
        .flex_row()
        .items_center();

    for item in items {
        container = container.child(item);
    }

    container
}

/// Standard open Settings row (`SETTINGS_ROW_MIN_H = 48px`, label left, control right, zero 1px divider).
///
/// Never stacks an eyebrow label above the title; avoids noisy subtitles and stacked boxes.
pub fn setting_row(
    label: impl Into<SharedString>,
    description: Option<SharedString>,
    control: impl IntoElement,
    theme: &KinoTheme,
) -> Div {
    let mut left = div()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(Geometry::TEXT_ROW_TITLE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg0)
                .child(label.into()),
        );

    if let Some(desc) = description
        && !desc.is_empty()
    {
        left = left.child(
            div()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .text_color(theme.fg1)
                .child(desc),
        );
    }

    div()
        .w_full()
        .min_h(px(Geometry::SETTINGS_ROW_MIN_H))
        .py(px(8.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(24.0))
        .child(left)
        .child(div().flex_shrink_0().child(control))
}

/// Compact status chip using `DM Mono` (`11px`). Styled as refined frosted crystal pills.
pub fn badge_chip(
    label: impl Into<SharedString>,
    tone: ChipTone,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let (bg, fg, border, agent_bar) = match tone {
        ChipTone::Neutral => (theme.bg1, theme.fg1, theme.line_soft, None),
        ChipTone::Yellow => {
            let fg = if theme.mode == ThemeMode::Dark {
                theme.redo_ink
            } else {
                theme.needs_orange
            };
            (theme.redo_glow, fg, theme.redo_rim, None)
        }
        ChipTone::Ok => (theme.lock_glow.opacity(0.45), theme.ok, theme.lock_rim, None),
        ChipTone::Error => (theme.bg1, theme.err, theme.err, None),
        ChipTone::Rec => (theme.rec, theme.on_rec, theme.rec, None),
        ChipTone::Agent(idx) => (
            theme.glass_top,
            theme.fg0,
            theme.glass_rim,
            Some(theme.agent_color(idx)),
        ),
    };

    let mut chip = div()
        .px(px(8.0))
        .py(px(2.5))
        .rounded(px(Geometry::RADIUS_PILL))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .font_family(fonts.mono.clone())
        .text_size(px(Geometry::TEXT_MONO_CHIP))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .whitespace_nowrap();

    if let Some(bar_color) = agent_bar {
        chip = chip.child(
            div()
                .w(px(2.5))
                .h(px(9.0))
                .rounded(px(999.0))
                .bg(bar_color),
        );
    }

    chip.child(label.into())
}

/// 1px hairline rule (horizontal or vertical) using `theme.line` or `theme.line_soft`.
pub fn hairline_divider(vertical: bool, soft: bool, theme: &KinoTheme) -> Div {
    let color = if soft { theme.line_soft } else { theme.line };
    if vertical {
        div().w(px(1.0)).h_full().flex_shrink_0().bg(color)
    } else {
        div().h(px(1.0)).w_full().flex_shrink_0().bg(color)
    }
}

/// Unified Tahoe glass / obsidian card panel (with Reduce Transparency fallback).
pub fn card_panel(theme: &KinoTheme, glass: bool) -> Div {
    if glass {
        div()
            .bg(theme.glass_surface)
            .border_1()
            .border_color(theme.glass_border)
            .rounded(px(Geometry::RADIUS_GLASS))
            .p(px(Geometry::INSET))
    } else {
        div()
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.line)
            .rounded(px(Geometry::RADIUS_CARD))
            .p(px(Geometry::INSET))
    }
}

/// Under-stage agent voice line locked strictly to the video frame's left and right edges.
///
/// Working state: yellow text in dark mode, `#121212` black text on `#f7d417` yellow fill in light mode.
/// Idle state: small, quiet `fg_mid` text with no yellow highlight box.
pub fn voice_banner(
    voice: &VoiceState,
    _window_w: f32,
    compact: bool,
    trailing: Option<AnyElement>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let min_h = if compact {
        Geometry::VOICE_MIN_H_COMPACT
    } else {
        Geometry::VOICE_MIN_H
    };

    let active_text = if let Some(render) = &voice.active_render {
        format!("Rendering {} {}%", render.format_label, render.progress_pct)
    } else if let Some(confirm) = &voice.inline_confirm_prompt {
        confirm.clone()
    } else {
        voice.headline.clone()
    };

    let is_highlighted =
        voice.working || voice.active_render.is_some() || voice.inline_confirm_prompt.is_some();

    let message_el = if is_highlighted {
        div()
            .max_w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .overflow_hidden()
            .child(
                div()
                    .w(px(2.5))
                    .h(px(14.0))
                    .flex_shrink_0()
                    .rounded(px(999.0))
                    .bg(theme.accent),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .font_family(fonts.display.clone())
                    .text_size(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.fg0)
                    .child(active_text),
            )
    } else {
        div()
            .max_w_full()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .font_family(fonts.display.clone())
            .text_size(px(Geometry::TEXT_VOICE_IDLE))
            .font_weight(FontWeight::NORMAL)
            .text_color(theme.fg_mid)
            .child(active_text)
    };

    let mut row = div()
        .w_full()
        .min_h(px(min_h))
        .pt(px(8.0))
        .pb(px(4.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_row()
                .items_center()
                .child(message_el),
        );

    if let Some(right) = trailing {
        row = row.child(div().flex_shrink_0().flex().items_center().gap(px(Geometry::GAP)).child(right));
    }

    row
}

/// Exact `18px` timeline layer row shell with sticky left name column and single hairline divider.
pub fn timeline_row_shell(
    label: impl Into<SharedString>,
    label_w: f32,
    selected: bool,
    track_content: impl IntoElement,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let name_bg = if selected { theme.bg2 } else { theme.well };
    let name_fg = if selected { theme.fg0 } else { theme.fg_mid };
    let lane_bg = if selected { theme.bg1 } else { theme.well };

    div()
        .w_full()
        .h(px(Geometry::TIMELINE_ROW_H))
        .flex()
        .flex_row()
        .items_center()
        .border_b_1()
        .border_color(theme.line_soft)
        .child(
            div()
                .w(px(label_w))
                .h_full()
                .flex_shrink_0()
                .px(px(8.0))
                .flex()
                .items_center()
                .bg(name_bg)
                .border_r_1()
                .border_color(theme.line)
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(name_fg)
                .overflow_hidden()
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(label.into()),
                ),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .relative()
                .bg(lane_bg)
                .overflow_hidden()
                .child(track_content),
        )
}

/// Horizontal `7px` duration bar placed inside `timeline_row_shell`'s track lane.
pub fn timeline_bar(
    left_px: f32,
    width_px: f32,
    active: bool,
    agent_index: Option<usize>,
    theme: &KinoTheme,
) -> Div {
    let color = if let Some(idx) = agent_index {
        theme.agent_color(idx)
    } else if active {
        theme.bar_active
    } else {
        theme.bar
    };

    div()
        .absolute()
        .top(px(Geometry::TIMELINE_BAR_TOP))
        .left(px(left_px.max(0.0)))
        .w(px(width_px.max(4.0)))
        .h(px(Geometry::TIMELINE_BAR_H))
        .rounded(px(3.0))
        .bg(color)
}

/// Frosted Tahoe Liquid Glass pill capsule used in partitioned Topbar (`34px` tall, `999px` radius).
pub fn tahoe_glass_capsule(theme: &KinoTheme) -> Div {
    liquid_glass_pod(theme, 999.0)
}

/// Custom 3-bar kinetic signal mark (replaces circular green status dots everywhere).
pub fn agent_signal_mark(color: Hsla) -> Div {
    div()
        .w(px(12.0))
        .h(px(12.0))
        .flex()
        .flex_row()
        .items_end()
        .justify_center()
        .gap(px(2.0))
        .pb(px(1.0))
        .child(div().w(px(2.0)).h(px(4.0)).rounded(px(1.0)).bg(color))
        .child(div().w(px(2.0)).h(px(7.0)).rounded(px(1.0)).bg(color))
        .child(div().w(px(2.0)).h(px(10.0)).rounded(px(1.0)).bg(color))
}

/// Custom minimal stage-frame geometric mark for the Topbar Stage Edition pill.
pub fn stage_edition_mark(color: Hsla) -> Div {
    div()
        .w(px(12.0))
        .h(px(10.0))
        .rounded(px(2.5))
        .border_1()
        .border_color(color)
        .flex()
        .items_end()
        .justify_end()
        .p(px(1.5))
        .child(div().w(px(4.0)).h(px(2.0)).rounded(px(1.0)).bg(color))
}

/// Custom minimal aspect-ratio frame mark for the New Video format picker.
pub fn aspect_icon_mark(aspect: &str, color: Hsla) -> Div {
    let (w, h) = match aspect {
        "9:16" => (8.0, 12.0),
        "1:1" => (10.0, 10.0),
        "4:5" => (9.0, 11.0),
        _ => (13.0, 9.0),
    };
    div()
        .w(px(14.0))
        .h(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w(px(w))
                .h(px(h))
                .rounded(px(2.0))
                .border_1()
                .border_color(color),
        )
}

/// Custom crisp geometric starter glyph (no Lucide/Phosphor stock icons).
pub fn starter_icon_mark(index: usize, color: Hsla) -> Div {
    let shell = div()
        .w(px(12.0))
        .h(px(12.0))
        .flex()
        .items_center()
        .justify_center();
    match index {
        // 3D scene: nested architectural cube
        0 => shell.child(
            div()
                .w(px(9.0))
                .h(px(9.0))
                .rounded(px(2.0))
                .border_1()
                .border_color(color)
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(3.5)).h(px(3.5)).bg(color)),
        ),
        // Hand-drawn: twin diagonal ink strokes
        1 => shell.child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().w(px(9.0)).h(px(1.5)).rounded(px(1.0)).bg(color))
                .child(div().w(px(6.0)).h(px(1.5)).rounded(px(1.0)).bg(color)),
        ),
        // Screen recording: nested display frame
        2 => shell.child(
            div()
                .w(px(10.0))
                .h(px(7.5))
                .rounded(px(1.5))
                .border_1()
                .border_color(color)
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(3.0)).h(px(3.0)).rounded(px(1.5)).bg(color)),
        ),
        // Subject cut-out: silhouetted foreground slab
        3 => shell.child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(1.5))
                .child(div().w(px(4.0)).h(px(4.0)).rounded(px(2.0)).bg(color))
                .child(div().w(px(8.0)).h(px(3.5)).rounded(px(1.5)).bg(color)),
        ),
        // Vector motion: three keyframe diamonds on a precision rail
        _ => shell.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(1.5))
                .child(div().w(px(2.5)).h(px(2.5)).rounded(px(1.0)).bg(color))
                .child(div().w(px(3.5)).h(px(1.5)).bg(color))
                .child(div().w(px(3.0)).h(px(3.0)).rounded(px(1.0)).bg(color)),
        ),
    }
}

/// Helper to draw crisp GPUI vector strokes inside a fixed box via `PathBuilder`.
fn vector_mark(
    w: f32,
    h: f32,
    draw: impl Fn(Point<Pixels>, &mut gpui::Window) + 'static,
) -> Div {
    div().w(px(w)).h(px(h)).relative().child(
        canvas(
            |_bounds, _window, _cx| (),
            move |bounds, (), window, _cx| {
                draw(bounds.origin, window);
            },
        )
        .size_full(),
    )
}

/// Crisp wide `9x5` geometric downward chevron drawn via `PathBuilder` (never stretched `V`).
pub fn chevron_down_mark(color: Hsla) -> Div {
    vector_mark(10.0, 6.0, move |origin, window| {
        let mut pb = PathBuilder::stroke(px(1.5));
        pb.move_to(point(origin.x + px(1.2), origin.y + px(1.2)));
        pb.line_to(point(origin.x + px(5.0), origin.y + px(4.8)));
        pb.line_to(point(origin.x + px(8.8), origin.y + px(1.2)));
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    })
}

/// Crisp wide `9x5` upward chevron for the Pull-Up Videos Vault pill.
pub fn chevron_up_mark(color: Hsla) -> Div {
    vector_mark(10.0, 6.0, move |origin, window| {
        let mut pb = PathBuilder::stroke(px(1.5));
        pb.move_to(point(origin.x + px(1.2), origin.y + px(4.8)));
        pb.line_to(point(origin.x + px(5.0), origin.y + px(1.2)));
        pb.line_to(point(origin.x + px(8.8), origin.y + px(4.8)));
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    })
}

/// Bespoke chamfered diamond shutter aperture for Start / Roll triggers (zero arrows).
pub fn start_shutter_mark(color: Hsla) -> Div {
    vector_mark(12.0, 12.0, move |origin, window| {
        let mut pb = PathBuilder::fill();
        pb.move_to(point(origin.x + px(6.0), origin.y + px(1.2)));
        pb.line_to(point(origin.x + px(10.8), origin.y + px(6.0)));
        pb.line_to(point(origin.x + px(6.0), origin.y + px(10.8)));
        pb.line_to(point(origin.x + px(1.2), origin.y + px(6.0)));
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    })
}

/// Bespoke twin chamfered pause blades (or resume prism when paused).
pub fn pause_blades_mark(color: Hsla, paused: bool) -> Div {
    vector_mark(14.0, 14.0, move |origin, window| {
        if paused {
            let mut pb = PathBuilder::fill();
            pb.move_to(point(origin.x + px(4.0), origin.y + px(2.5)));
            pb.line_to(point(origin.x + px(11.5), origin.y + px(7.0)));
            pb.line_to(point(origin.x + px(4.0), origin.y + px(11.5)));
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        } else {
            let mut left = PathBuilder::fill();
            left.move_to(point(origin.x + px(3.5), origin.y + px(2.5)));
            left.line_to(point(origin.x + px(5.8), origin.y + px(2.5)));
            left.line_to(point(origin.x + px(5.8), origin.y + px(11.5)));
            left.line_to(point(origin.x + px(3.5), origin.y + px(11.5)));
            left.close();
            if let Ok(path) = left.build() {
                window.paint_path(path, color);
            }
            let mut right = PathBuilder::fill();
            right.move_to(point(origin.x + px(8.2), origin.y + px(2.5)));
            right.line_to(point(origin.x + px(10.5), origin.y + px(2.5)));
            right.line_to(point(origin.x + px(10.5), origin.y + px(11.5)));
            right.line_to(point(origin.x + px(8.2), origin.y + px(11.5)));
            right.close();
            if let Ok(path) = right.build() {
                window.paint_path(path, color);
            }
        }
    })
}

/// Bespoke four-corner magnetic framing reticle for `Follow edits`.
pub fn follow_reticle_mark(color: Hsla, active: bool) -> Div {
    vector_mark(14.0, 14.0, move |origin, window| {
        let mut pb = PathBuilder::stroke(px(1.4));
        // Top-left bracket
        pb.move_to(point(origin.x + px(2.0), origin.y + px(5.0)));
        pb.line_to(point(origin.x + px(2.0), origin.y + px(2.0)));
        pb.line_to(point(origin.x + px(5.0), origin.y + px(2.0)));
        // Top-right bracket
        pb.move_to(point(origin.x + px(9.0), origin.y + px(2.0)));
        pb.line_to(point(origin.x + px(12.0), origin.y + px(2.0)));
        pb.line_to(point(origin.x + px(12.0), origin.y + px(5.0)));
        // Bottom-right bracket
        pb.move_to(point(origin.x + px(12.0), origin.y + px(9.0)));
        pb.line_to(point(origin.x + px(12.0), origin.y + px(12.0)));
        pb.line_to(point(origin.x + px(9.0), origin.y + px(12.0)));
        // Bottom-left bracket
        pb.move_to(point(origin.x + px(5.0), origin.y + px(12.0)));
        pb.line_to(point(origin.x + px(2.0), origin.y + px(12.0)));
        pb.line_to(point(origin.x + px(2.0), origin.y + px(9.0)));
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
        if active {
            let mut center = PathBuilder::fill();
            center.move_to(point(origin.x + px(7.0), origin.y + px(4.8)));
            center.line_to(point(origin.x + px(9.2), origin.y + px(7.0)));
            center.line_to(point(origin.x + px(7.0), origin.y + px(9.2)));
            center.line_to(point(origin.x + px(4.8), origin.y + px(7.0)));
            center.close();
            if let Ok(path) = center.build() {
                window.paint_path(path, color);
            }
        }
    })
}

/// Bespoke precision timeline tracks + playhead needle mark for `Open timeline`.
pub fn timeline_tracks_mark(color: Hsla) -> Div {
    vector_mark(14.0, 14.0, move |origin, window| {
        let mut pb = PathBuilder::stroke(px(1.5));
        pb.move_to(point(origin.x + px(1.5), origin.y + px(3.5)));
        pb.line_to(point(origin.x + px(9.5), origin.y + px(3.5)));
        pb.move_to(point(origin.x + px(4.5), origin.y + px(7.0)));
        pb.line_to(point(origin.x + px(12.5), origin.y + px(7.0)));
        pb.move_to(point(origin.x + px(2.5), origin.y + px(10.5)));
        pb.line_to(point(origin.x + px(11.0), origin.y + px(10.5)));
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
        let mut needle = PathBuilder::stroke(px(1.4));
        needle.move_to(point(origin.x + px(6.5), origin.y + px(1.5)));
        needle.line_to(point(origin.x + px(6.5), origin.y + px(12.5)));
        if let Ok(path) = needle.build() {
            window.paint_path(path, color);
        }
    })
}

/// Bespoke director slate mark for `Show notes` drawer toggle.
pub fn director_notes_mark(color: Hsla) -> Div {
    vector_mark(14.0, 14.0, move |origin, window| {
        let mut frame = PathBuilder::stroke(px(1.4));
        frame.move_to(point(origin.x + px(2.0), origin.y + px(2.5)));
        frame.line_to(point(origin.x + px(12.0), origin.y + px(2.5)));
        frame.line_to(point(origin.x + px(12.0), origin.y + px(11.5)));
        frame.line_to(point(origin.x + px(2.0), origin.y + px(11.5)));
        frame.close();
        if let Ok(path) = frame.build() {
            window.paint_path(path, color);
        }
        let mut bar = PathBuilder::stroke(px(1.4));
        bar.move_to(point(origin.x + px(8.2), origin.y + px(2.5)));
        bar.line_to(point(origin.x + px(8.2), origin.y + px(11.5)));
        if let Ok(path) = bar.build() {
            window.paint_path(path, color);
        }
    })
}

/// Bespoke faceted diamond beat-lock clamp mark for `Lock <time>`.
pub fn lock_clamp_mark(color: Hsla, locked: bool) -> Div {
    vector_mark(13.0, 13.0, move |origin, window| {
        let mut pb = if locked {
            PathBuilder::fill()
        } else {
            PathBuilder::stroke(px(1.5))
        };
        pb.move_to(point(origin.x + px(6.5), origin.y + px(1.5)));
        pb.line_to(point(origin.x + px(11.5), origin.y + px(6.5)));
        pb.line_to(point(origin.x + px(6.5), origin.y + px(11.5)));
        pb.line_to(point(origin.x + px(1.5), origin.y + px(6.5)));
        pb.close();
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    })
}

/// Bespoke twin stepped rewind prism mark for `Redo beat` (zero cliché circular arrows).
pub fn redo_prism_mark(color: Hsla) -> Div {
    vector_mark(14.0, 13.0, move |origin, window| {
        let mut p1 = PathBuilder::fill();
        p1.move_to(point(origin.x + px(2.0), origin.y + px(6.5)));
        p1.line_to(point(origin.x + px(7.0), origin.y + px(2.6)));
        p1.line_to(point(origin.x + px(7.0), origin.y + px(10.4)));
        p1.close();
        if let Ok(path) = p1.build() {
            window.paint_path(path, color);
        }
        let mut p2 = PathBuilder::fill();
        p2.move_to(point(origin.x + px(7.0), origin.y + px(6.5)));
        p2.line_to(point(origin.x + px(12.0), origin.y + px(2.6)));
        p2.line_to(point(origin.x + px(12.0), origin.y + px(10.4)));
        p2.close();
        if let Ok(path) = p2.build() {
            window.paint_path(path, color);
        }
    })
}

/// Bespoke sculpted play jewel / pause blades for the C2 stage transport button.
pub fn play_prism_mark(color: Hsla, playing: bool) -> Div {
    pause_blades_mark(color, !playing)
}

/// Bespoke cinema aperture export gate mark (zero generic download arrows).
pub fn export_gate_mark(color: Hsla) -> Div {
    vector_mark(13.0, 13.0, move |origin, window| {
        let mut gate = PathBuilder::stroke(px(1.4));
        gate.move_to(point(origin.x + px(2.0), origin.y + px(7.5)));
        gate.line_to(point(origin.x + px(2.0), origin.y + px(11.0)));
        gate.line_to(point(origin.x + px(11.0), origin.y + px(11.0)));
        gate.line_to(point(origin.x + px(11.0), origin.y + px(7.5)));
        if let Ok(path) = gate.build() {
            window.paint_path(path, color);
        }
        let mut beam = PathBuilder::fill();
        beam.move_to(point(origin.x + px(6.5), origin.y + px(1.5)));
        beam.line_to(point(origin.x + px(9.8), origin.y + px(5.8)));
        beam.line_to(point(origin.x + px(3.2), origin.y + px(5.8)));
        beam.close();
        if let Ok(path) = beam.build() {
            window.paint_path(path, color);
        }
    })
}

/// Mathematical easing curve preview rendered via `PathBuilder` exclusively for `Studio` specimens.
pub fn easing_curve_canvas(kind: usize, color: Hsla, w: f32, h: f32) -> Div {
    vector_mark(w, h, move |origin, window| {
        let pad_x = 6.0;
        let pad_y = 6.0;
        let x0 = origin.x + px(pad_x);
        let y0 = origin.y + px(h - pad_y);
        let x1 = origin.x + px(w - pad_x);
        let y1 = origin.y + px(pad_y);
        let span_x = (w - pad_x * 2.0).max(8.0);
        let span_y = (h - pad_y * 2.0).max(8.0);

        let mut pb = PathBuilder::stroke(px(1.8));
        pb.move_to(point(x0, y0));
        match kind % 4 {
            // Snappy spring overshoot
            0 => {
                let mid_x = x0 + px(span_x * 0.56);
                let over_y = y1 - px(span_y * 0.14);
                pb.cubic_bezier_to(
                    point(mid_x, over_y),
                    point(x0 + px(span_x * 0.16), y0 - px(span_y * 0.96)),
                    point(x0 + px(span_x * 0.34), over_y),
                );
                pb.cubic_bezier_to(
                    point(x1, y1),
                    point(x0 + px(span_x * 0.72), over_y),
                    point(x0 + px(span_x * 0.84), y1),
                );
            }
            // Smooth cinematic S-curve
            1 => pb.cubic_bezier_to(
                point(x1, y1),
                point(x0 + px(span_x * 0.50), y0),
                point(x0 + px(span_x * 0.50), y1),
            ),
            // Two-stage stepped hold ramp
            2 => {
                let p1 = point(x0 + px(span_x * 0.36), y0 - px(span_y * 0.52));
                let p2 = point(x0 + px(span_x * 0.64), y0 - px(span_y * 0.52));
                pb.cubic_bezier_to(
                    p1,
                    point(x0 + px(span_x * 0.16), y0),
                    point(x0 + px(span_x * 0.22), y0 - px(span_y * 0.52)),
                );
                pb.line_to(p2);
                pb.cubic_bezier_to(
                    point(x1, y1),
                    point(x0 + px(span_x * 0.78), y0 - px(span_y * 0.52)),
                    point(x0 + px(span_x * 0.84), y1),
                );
            }
            // Fast exponential whip-in
            _ => pb.cubic_bezier_to(
                point(x1, y1),
                point(x0 + px(span_x * 0.76), y0 - px(span_y * 0.05)),
                point(x0 + px(span_x * 0.86), y0 - px(span_y * 0.82)),
            ),
        }
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    })
}

/// Custom optical half-moon theme mark (no nested square blocks).
pub fn theme_half_mark(color: Hsla) -> Div {
    div()
        .w(px(13.0))
        .h(px(13.0))
        .rounded(px(999.0))
        .border_1()
        .border_color(color)
        .overflow_hidden()
        .flex()
        .flex_row()
        .child(div().w(px(6.0)).h_full().bg(color))
}

/// Custom two-track settings sliders mark.
pub fn settings_sliders_mark(color: Hsla) -> Div {
    div()
        .w(px(13.0))
        .h(px(12.0))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(3.0))
        .child(
            div()
                .w_full()
                .h(px(2.0))
                .relative()
                .flex()
                .items_center()
                .child(div().w_full().h(px(1.2)).bg(color).opacity(0.6))
                .child(
                    div()
                        .absolute()
                        .left(px(2.5))
                        .w(px(3.5))
                        .h(px(3.5))
                        .rounded(px(999.0))
                        .bg(color),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(2.0))
                .relative()
                .flex()
                .items_center()
                .child(div().w_full().h(px(1.2)).bg(color).opacity(0.6))
                .child(
                    div()
                        .absolute()
                        .right(px(2.5))
                        .w(px(3.5))
                        .h(px(3.5))
                        .rounded(px(999.0))
                        .bg(color),
                ),
        )
}

/// Five distinct dimensional optical launch CTA buttons for New Video docks.
/// Zero yellow (`#f7d417`), zero flat white, zero arrows/triangles/sparkles.
pub fn optical_cta_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    layout: DockLayout,
    enabled: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let (bg, border, fg, radius, show_slit, show_keycap) = match layout {
        DockLayout::TahoeGlass => (
            theme.cta_sapphire_bg,
            theme.cta_sapphire_border,
            theme.cta_sapphire_fg,
            999.0,
            false,
            false,
        ),
        DockLayout::SplitIslands => (
            theme.cta_mercury_bg,
            theme.cta_mercury_border,
            theme.cta_mercury_fg,
            999.0,
            true,
            false,
        ),
        DockLayout::TwoTierConsole => (
            theme.cta_cobalt_bg,
            theme.cta_cobalt_border,
            theme.cta_cobalt_fg,
            12.0,
            false,
            false,
        ),
        DockLayout::SculptedCradle => (
            theme.cta_obsidian_bg,
            theme.cta_obsidian_border,
            theme.cta_obsidian_fg,
            12.0,
            false,
            true,
        ),
        DockLayout::WhisperRail => (
            theme.cta_slate_bg,
            theme.cta_slate_border,
            theme.cta_slate_fg,
            999.0,
            false,
            true,
        ),
    };

    let mut btn = div()
        .id(id)
        .h(px(Geometry::BTN_PRIMARY_H))
        .px(px(18.0))
        .rounded(px(radius))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(bg, 0.0),
            linear_color_stop(theme.sapphire_bottom, 1.0),
        ))
        .border_1()
        .border_color(border)
        .shadow(glass_shadows(Some(theme.sapphire_glow), false, theme))
        .text_color(fg)
        .text_size(px(Geometry::TEXT_BODY))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .cursor_pointer();

    if !enabled {
        btn = btn.opacity(0.76);
    } else {
        btn = btn.hover(|s| s.opacity(0.94));
    }

    let _ = show_slit;
    btn = btn.child(start_shutter_mark(fg));

    btn = btn.child(label.into());

    if show_keycap {
        btn = btn.child(
            div()
                .px(px(5.0))
                .py(px(1.5))
                .rounded(px(5.0))
                .bg(hsla(0.0, 0.0, 1.0, 0.12))
                .border_1()
                .border_color(hsla(0.0, 0.0, 1.0, 0.16))
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child("⌘↩"),
        );
    }

    btn
}
