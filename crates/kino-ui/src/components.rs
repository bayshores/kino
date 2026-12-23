//! Reusable GPUI UI primitives enforcing kino's exact shared geometry and color tokens.
//!
//! Screen modules should compose these helpers instead of inventing ad-hoc pixel heights,
//! border weights, or theme-dependent ink colors.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, BorderStyle, Bounds, BoxShadow, Corners, Div, Edges, ElementId, FontWeight, Hsla,
    MouseButton, PaintQuad, PathBuilder, Pixels, Point, Role, SharedString, Stateful, Window,
    canvas, div, hsla, point, prelude::*, px, size, transparent_black,
};

use crate::motion::{HoverWash, MotionSpec, Tween, WashTone, hover_wash, mix, tween_on};
use crate::reach::Reach;
use crate::state::VoiceState;
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hexa};

/// What a surface is made of (`paint_optical_surface`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpticalMaterial {
    /// `sheet`: a floating menu or popover. `over_stage`: it stands on the film or a photo, so it
    /// is dark in both themes. Neither: only an outline, under "Increase contrast".
    LiquidGlass { sheet: bool, over_stage: bool },
    /// What is picked: a quiet fill in the ink of the page.
    AuroFlow,
    /// A groove or a well.
    BrushedMetal,
    /// The thumb of a slider.
    SoftCapLens,
}

/// The shadow a material casts: only floating sheets (menus, popovers) have one. Attach it to the
/// outer `Div` (with `.shadow(...)`) when that hides what runs over its edge.
pub fn optical_drop_shadows(material: OpticalMaterial, theme: &KinoTheme) -> Vec<BoxShadow> {
    if !matches!(material, OpticalMaterial::LiquidGlass { sheet: true, .. }) {
        return Vec::new();
    }
    let strength = if theme.mode.is_dark() { 0.45 } else { 0.18 };
    vec![BoxShadow {
        color: hsla(0.0, 0.0, 0.0, strength),
        offset: point(px(0.0), px(12.0)),
        blur_radius: px(32.0),
        spread_radius: px(-6.0),
        inset: false,
    }]
}

/// Paints one material into `window` at `bounds`: one flat fill at most. Plain controls paint
/// nothing at rest; their hover wash is the only shape. Tone lives in the text color, not in a
/// filled pill. Used by `optical_surface_backdrop` and inside canvases (sliders, bars).
pub fn paint_optical_surface(
    bounds: Bounds<Pixels>,
    radius: f32,
    material: OpticalMaterial,
    paint_drop_shadow: bool,
    theme: &KinoTheme,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 0.5 || h <= 0.5 {
        return;
    }

    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    if paint_drop_shadow {
        let drops = optical_drop_shadows(material, theme);
        if !drops.is_empty() {
            window.paint_drop_shadows(bounds, Corners::all(px(r)), &drops);
        }
    }

    let clear = transparent_black();
    let circle = (w - h).abs() < 1.0 && r >= h * 0.5 - 0.5;
    let (fill, rim) = match material {
        // Surfaces over the stage photo are dark in both themes: their ink is light.
        OpticalMaterial::LiquidGlass {
            sheet: true,
            over_stage: true,
        } => (hexa(0x0c1012f2), theme.line),
        OpticalMaterial::LiquidGlass { sheet: true, .. } => (theme.boxes.sheet, theme.line),
        OpticalMaterial::LiquidGlass {
            over_stage: true, ..
        } => (hexa(0x0c1012e0), theme.line),
        OpticalMaterial::LiquidGlass { .. } => (clear, theme.line),
        OpticalMaterial::AuroFlow => (theme.fg0.opacity(0.14), theme.line),
        OpticalMaterial::BrushedMetal => (theme.fg0.opacity(0.08), theme.line),
        OpticalMaterial::SoftCapLens => (theme.fg0, clear),
    };
    if fill.a <= 0.0 && rim.a <= 0.0 {
        return;
    }
    let cap = if circle {
        r
    } else {
        crate::theme::matte_radius(r, h)
    };
    window.paint_quad(PaintQuad {
        bounds,
        corner_radii: Corners::all(px(cap)),
        background: fill.into(),
        border_widths: Edges::all(px(if rim.a > 0.0 { 1.0 } else { 0.0 })),
        border_color: rim,
        border_style: BorderStyle::Solid,
    });
}

/// A material that fills its parent.
///
/// Place as the first child of a `.relative()` container so foreground content renders cleanly on top.
pub fn optical_surface_backdrop(
    material: OpticalMaterial,
    radius: f32,
    theme: &KinoTheme,
) -> AnyElement {
    let theme_copy = *theme;
    canvas(
        |_bounds, _window, _cx| (),
        move |bounds, (), window, _cx| {
            paint_optical_surface(bounds, radius, material, true, &theme_copy, window);
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Internal variant that skips outer drop shadows because the wrapping `Div` applies
/// `optical_drop_shadows(...)` directly (so shadows survive `.overflow_hidden()` on the outer `Div`).
fn optical_surface_backdrop_inner(
    material: OpticalMaterial,
    radius: f32,
    theme: &KinoTheme,
) -> AnyElement {
    let theme_copy = *theme;
    canvas(
        |_bounds, _window, _cx| (),
        move |bounds, (), window, _cx| {
            paint_optical_surface(bounds, radius, material, false, &theme_copy, window);
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// A card that is part of a page (a choice, a shot tray, a reference): a translucent block, so the
/// page reads as text and space instead of boxes.
pub fn page_card(theme: &KinoTheme, radius: f32) -> Div {
    div()
        .rounded(px(radius.min(16.0)))
        .relative()
        .bg(theme.boxes.veil)
        .border_1()
        .border_color(theme.line)
}

/// A floating sheet with a shadow (menus and popovers).
pub fn liquid_glass_sheet(theme: &KinoTheme, radius: f32) -> Div {
    let mat = OpticalMaterial::LiquidGlass {
        sheet: true,
        over_stage: false,
    };
    div()
        .rounded(px(radius))
        .relative()
        .shadow(optical_drop_shadows(mat, theme))
        .child(optical_surface_backdrop_inner(mat, radius, theme))
}

/// Brushed obsidian/anodized metal recessed well (segmented tracks, machined composers, timeline tray).
pub fn machined_well(theme: &KinoTheme, radius: f32) -> Div {
    let mat = OpticalMaterial::BrushedMetal;
    div()
        .rounded(px(radius))
        .relative()
        .child(optical_surface_backdrop_inner(mat, radius, theme))
}

/// Animated hover and press layer for a button or chip. Add it as a child of the clickable
/// element, after its backdrop and before its label. `tinted` is for filled colored controls.
pub fn control_wash(radius: f32, tinted: bool, theme: &KinoTheme) -> HoverWash {
    let tone = if tinted {
        WashTone::tinted()
    } else {
        WashTone::neutral(theme.mode == ThemeMode::Dark)
    };
    hover_wash("wash", radius, tone)
}

/// A two-state control's words: while `active` changes, the ink mixes from `off_ink` to
/// `on_ink` and the weight switches halfway, without changing the words' width. At rest the
/// words take the control's own ink.
pub fn state_label(
    label: SharedString,
    active: bool,
    ink: (Hsla, Hsla),
    weight: (FontWeight, FontWeight),
) -> Tween {
    tween_on("state-ink", active, move |t| {
        let mut words = steady_words(label, picked_weight(t, weight), weight.1);
        if t > 0.001 && t < 0.999 {
            words = words.text_color(mix(ink.0, ink.1, t));
        }
        words
    })
}

/// The weight of words `t` of the way to picked: the light one until halfway, then the heavy.
pub fn picked_weight(t: f32, (light, heavy): (FontWeight, FontWeight)) -> FontWeight {
    if t >= 0.5 { heavy } else { light }
}

/// Content whose weight changes (picked words turn bold) without its box changing width: an
/// invisible copy built in the heaviest weight holds the room, and the shown copy sits over it,
/// held to its left edge. `build` makes the content and is called twice. Every menu option,
/// chip and tab whose weight follows a state uses this (checked by `ui_rules`).
pub fn steady_weight<E: IntoElement>(
    weight: FontWeight,
    heaviest: FontWeight,
    build: impl Fn() -> E,
) -> Div {
    // Each copy gets its own id, so stateful content (a text swap) keeps one state per copy.
    div()
        .relative()
        .child(
            div()
                .id("steady-room")
                .font_weight(heaviest)
                .opacity(0.0)
                .child(build()),
        )
        .child(
            div()
                .id("steady-shown")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .font_weight(weight)
                .child(build()),
        )
}

/// Words in `weight` that take the room they would in `heaviest` (see `steady_weight`).
pub fn steady_words(
    text: impl Into<SharedString>,
    weight: FontWeight,
    heaviest: FontWeight,
) -> Div {
    let text: SharedString = text.into();
    steady_weight(weight, heaviest, move || {
        div().whitespace_nowrap().child(text.clone())
    })
}

/// An outline over its parent that fades in when `on` and out when not. It takes no room, so a
/// selected card or a focused field never shifts by the border's width. The parent must be
/// `relative()`; `id` keeps the fade apart from other rims in the same parent.
pub fn steady_rim(id: impl Into<ElementId>, on: bool, radius: f32, color: Hsla) -> Tween {
    tween_on(id, on, move |t| {
        div()
            .absolute()
            .inset_0()
            .rounded(px(radius))
            .border_1()
            .border_color(color.opacity(color.a * t))
    })
}

/// Quieter animated hover layer for a card or a list row.
pub fn surface_wash(radius: f32, theme: &KinoTheme) -> HoverWash {
    hover_wash(
        "wash",
        radius,
        WashTone::surface(theme.mode == ThemeMode::Dark),
    )
}

/// Paints a slider: its groove (`10px`), the filled part (nothing at `frac == 0.0`) and the
/// `34x24` thumb.
fn paint_optical_slider_track(
    bounds: Bounds<Pixels>,
    frac: f32,
    theme: &KinoTheme,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 12.0 || h <= 4.0 {
        return;
    }

    let frac = frac.clamp(0.0, 1.0);
    let groove_h = 10.0_f32;
    let groove_y = (h - groove_h) * 0.5;
    let groove_bounds = Bounds::new(
        point(bounds.origin.x, bounds.origin.y + px(groove_y)),
        size(px(w), px(groove_h)),
    );

    // 1. 10px BrushedMetal recessed groove
    paint_optical_surface(
        groove_bounds,
        999.0,
        OpticalMaterial::BrushedMetal,
        false,
        theme,
        window,
    );

    // 2. Luminous sapphire continuous rail (exact 0.0 width when frac == 0, zero phantom fill)
    if frac > 0.001 {
        let thumb_w = 34.0_f32.min(w * 0.45);
        let travel = (w - thumb_w).max(0.0);
        let thumb_center_x = thumb_w * 0.5 + travel * frac;
        let fill_w = (thumb_center_x - 1.0).clamp(4.0, (w - 2.0).max(4.0));
        let rail_h = 8.0_f32;
        let rail_bounds = Bounds::new(
            point(
                bounds.origin.x + px(1.0),
                bounds.origin.y + px(groove_y + 1.0),
            ),
            size(px(fill_w), px(rail_h)),
        );
        window.paint_quad(PaintQuad {
            bounds: rail_bounds,
            corner_radii: Corners::all(px(rail_h * 0.5)),
            background: theme.fg0.opacity(0.9).into(),
            border_widths: Edges::all(px(0.0)),
            border_color: transparent_black(),
            border_style: BorderStyle::Solid,
        });
    }

    // 3. The thumb
    let thumb_w = 34.0_f32.min(w * 0.45);
    let thumb_h = 24.0_f32.min(h);
    let thumb_left = (w - thumb_w).max(0.0) * frac;
    let thumb_top = (h - thumb_h) * 0.5;
    let thumb_bounds = Bounds::new(
        point(
            bounds.origin.x + px(thumb_left),
            bounds.origin.y + px(thumb_top),
        ),
        size(px(thumb_w), px(thumb_h)),
    );
    paint_optical_surface(
        thumb_bounds,
        999.0,
        OpticalMaterial::SoftCapLens,
        true,
        theme,
        window,
    );
}

/// Computes normalized `[0.0, 1.0]` slider fraction from a pointer x coordinate inside `bounds`.
#[inline]
fn slider_fraction_for_pointer(bounds: Bounds<Pixels>, pointer_x: Pixels) -> f32 {
    let w = f32::from(bounds.size.width);
    let thumb_w = 34.0_f32.min(w * 0.45);
    let travel = (w - thumb_w).max(1.0);
    let rel_x = f32::from(pointer_x) - f32::from(bounds.origin.x) - thumb_w * 0.5;
    (rel_x / travel).clamp(0.0, 1.0)
}

/// What is being dragged while a slider's thumb is held: the slider's id, so only that slider
/// follows the pointer.
struct SliderDrag(ElementId);

/// A slider with both instant click-to-seek and smooth
/// pointer drag scrubbing. A drag that starts on the slider keeps following the pointer until the
/// button is released, also when the pointer leaves the track. Pass `width: None` to stretch
/// responsively to `w_full()`.
pub fn optical_glass_slider_interactive(
    id: impl Into<ElementId>,
    value_fraction: f32,
    width: Option<f32>,
    theme: &KinoTheme,
    on_change: impl Fn(f32, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let id: ElementId = id.into();
    let drag_id = id.clone();
    let frac = value_fraction.clamp(0.0, 1.0);
    let theme_copy = *theme;
    let last_bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
    let on_change = Rc::new(on_change);

    let paint_bounds = Rc::clone(&last_bounds);
    let down_bounds = Rc::clone(&last_bounds);
    let down_cb = Rc::clone(&on_change);
    let move_cb = Rc::clone(&on_change);

    let step_cb = Rc::clone(&on_change);
    let slider = crate::reach::slider(
        div().id(id.clone()),
        "Amount",
        format!("{:.0}%", frac * 100.0),
        move |up, window, cx| {
            let by = if up { 0.05 } else { -0.05 };
            step_cb((frac + by).clamp(0.0, 1.0), window, cx);
        },
    );
    let mut container = slider
        .h(px(28.0))
        .relative()
        // reach: allow (a slider)
        .cursor_pointer()
        .child(crate::components::control_wash(8.0, false, theme))
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            if let Some(bounds) = down_bounds.get() {
                let next = slider_fraction_for_pointer(bounds, event.position.x);
                down_cb(next, window, cx);
            }
        })
        .on_drag(SliderDrag(id), |_, _, _, cx| cx.new(|_| gpui::Empty))
        .on_drag_move::<SliderDrag>(move |drag, window, cx| {
            if drag.drag(cx).0 == drag_id {
                let next = slider_fraction_for_pointer(drag.bounds, drag.event.position.x);
                move_cb(next, window, cx);
            }
        })
        .child(
            canvas(
                move |bounds, _window, _cx| {
                    paint_bounds.set(Some(bounds));
                },
                move |bounds, (), window, _cx| {
                    paint_optical_slider_track(bounds, frac, &theme_copy, window);
                },
            )
            .size_full(),
        );

    container = match width {
        Some(w) => container.w(px(w.max(72.0))),
        None => container.w_full().min_w(px(96.0)),
    };

    container
}

/// Single option inside `segmented_control`; the active one has a fill and bold words.
pub fn segment_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    // The chosen item sits on a quiet fill, so its text is the normal ink.
    let on_fg = theme.fg0;
    let fg = if active { on_fg } else { theme.fg1 };
    let off_fg = theme.fg1;
    let label: SharedString = label.into();

    let mut el = div()
        .id(id)
        .control(Role::RadioButton, label.clone(), theme)
        .aria_selected(active)
        .h_full()
        .px(px(12.0))
        .rounded(px(999.0))
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .text_color(fg)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer();

    if active {
        // Inside `segmented_control` the control's sliding pill is drawn instead of this one.
        el = el.child(crate::motion::slide_probe(
            selection_pill(999.0, theme).absolute().inset_0(),
        ));
    } else {
        let hover_fg = theme.fg0;
        el = el
            .hover(move |s| s.text_color(hover_fg))
            .child(control_wash(999.0, false, theme));
    }

    // The words change ink and weight along with the sliding pill.
    el.child(
        state_label(
            label,
            active,
            (off_fg, on_fg),
            (FontWeight::MEDIUM, FontWeight::BOLD),
        )
        .duration(MotionSpec::SELECT_SLIDE),
    )
}

/// Recessed brushed-obsidian metal segmented switcher (`Mine | Tests | Trash`, `Library | References`).
/// Zero 1px internal dividers.
pub fn segmented_control(items: Vec<Stateful<Div>>, theme: &KinoTheme) -> Div {
    // No track around the choices; only the chosen one has a quiet fill.
    let mut container = div()
        .relative()
        .h(px(Geometry::BTN_H))
        .p(px(3.0))
        .gap(px(2.0))
        .flex()
        .flex_row()
        .items_center();

    let (thumb, collector) = sliding_selection(999.0, theme);
    container = container.child(thumb);
    for item in items {
        container = container.child(item);
    }

    container.child(collector)
}

/// The two ends of a sliding selection pill for a hand-built group of `segment_item`s: add the
/// first as the group's first child (after its backdrop) and the second as its last child.
pub fn sliding_selection(
    radius: f32,
    theme: &KinoTheme,
) -> (crate::motion::SlideThumb, crate::motion::SlideCollector) {
    let pill_theme = *theme;
    crate::motion::sliding_thumb("selection-thumb", move |size| {
        selection_pill(radius, &pill_theme)
            .w(size.width)
            .h(size.height)
            .into_any_element()
    })
}

/// The sapphire pill behind the picked option of a segmented control or a sidebar list.
pub fn selection_pill(radius: f32, theme: &KinoTheme) -> Div {
    div()
        .relative()
        .rounded(px(radius))
        .child(optical_surface_backdrop_inner(
            OpticalMaterial::AuroFlow,
            radius,
            theme,
        ))
}

/// Compact status words (`11px`).
pub fn badge_chip(label: impl Into<SharedString>, theme: &KinoTheme, fonts: &BundledFonts) -> Div {
    div()
        // The room a one pixel edge would take, so the words stay where they were.
        .px(px(1.0))
        .py(px(3.5))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .font_family(fonts.display.clone())
        .text_size(px(Geometry::TEXT_MONO_CHIP))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.fg1)
        .whitespace_nowrap()
        .child(label.into())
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

/// Under-stage agent voice line locked strictly to the video frame's left and right edges.
///
/// Working state: clearer responsive headline (`15-17px` semibold/bold via `window_w`) with a
/// sapphire accent bar.
/// Idle state: quiet and smaller (`13px`) `fg1` text with no highlight bar.
pub fn voice_banner(
    voice: &VoiceState,
    window_w: f32,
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
        let base_size = Geometry::voice_working_size_for_width(window_w);
        let working_size = if compact {
            (base_size - 1.0).max(15.0)
        } else {
            base_size
        };
        div()
            .max_w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(9.0))
            .overflow_hidden()
            .child(
                div()
                    .w(px(3.0))
                    .h(px(working_size))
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
                    .text_size(px(working_size))
                    .font_weight(FontWeight::SEMIBOLD)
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
            .text_color(theme.fg1)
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
        row = row.child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(Geometry::GAP))
                .child(right),
        );
    }

    row
}

/// One `14x14` mark per agent app in the New Video agent menu, so each row shows what it
/// starts: a four-point spark for Auto (kino picks), a ray burst for Claude Code, a terminal
/// prompt for Codex and a lifting arch for Antigravity.
pub fn agent_app_mark(app: &str, color: Hsla) -> Div {
    let app = app.to_ascii_lowercase();
    vector_mark(14.0, 14.0, move |origin, window| {
        let at = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
        match app.as_str() {
            "claude code" => {
                // Ten rays of uneven length around an open middle.
                let mut rays = PathBuilder::stroke(px(1.3));
                for i in 0..10 {
                    let angle = (i as f32 * 36.0 - 78.0).to_radians();
                    let reach = if i % 2 == 0 { 6.0 } else { 5.0 };
                    let (dx, dy) = (angle.cos(), angle.sin());
                    rays.move_to(at(7.0 + dx * 1.5, 7.0 + dy * 1.5));
                    rays.line_to(at(7.0 + dx * reach, 7.0 + dy * reach));
                }
                if let Ok(path) = rays.build() {
                    window.paint_path(path, color);
                }
            }
            "codex" => {
                let mut prompt = PathBuilder::stroke(px(1.5));
                prompt.move_to(at(2.2, 3.4));
                prompt.line_to(at(6.2, 7.0));
                prompt.line_to(at(2.2, 10.6));
                prompt.move_to(at(7.6, 10.9));
                prompt.line_to(at(12.2, 10.9));
                if let Ok(path) = prompt.build() {
                    window.paint_path(path, color);
                }
            }
            "antigravity" => {
                let mut arch = PathBuilder::stroke(px(1.7));
                arch.move_to(at(1.6, 12.2));
                arch.cubic_bezier_to(at(7.0, 2.0), at(4.6, 11.4), at(4.9, 2.0));
                arch.cubic_bezier_to(at(12.4, 12.2), at(9.1, 2.0), at(9.4, 11.4));
                if let Ok(path) = arch.build() {
                    window.paint_path(path, color);
                }
            }
            _ => {
                // Four points with hollowed sides: each side bends in toward the middle.
                let mut spark = PathBuilder::fill();
                spark.move_to(at(7.0, 0.8));
                spark.cubic_bezier_to(at(13.2, 7.0), at(7.0, 4.9), at(9.1, 7.0));
                spark.cubic_bezier_to(at(7.0, 13.2), at(9.1, 7.0), at(7.0, 9.1));
                spark.cubic_bezier_to(at(0.8, 7.0), at(7.0, 9.1), at(4.9, 7.0));
                spark.cubic_bezier_to(at(7.0, 0.8), at(4.9, 7.0), at(7.0, 4.9));
                spark.close();
                if let Ok(path) = spark.build() {
                    window.paint_path(path, color);
                }
            }
        }
    })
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

/// Helper to draw crisp GPUI vector strokes inside a fixed box via `PathBuilder`.
fn vector_mark(w: f32, h: f32, draw: impl Fn(Point<Pixels>, &mut gpui::Window) + 'static) -> Div {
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

/// `lock_clamp_mark` whose shackle drops shut (and lifts open), whose body fills in, and
/// whose ink mixes from `off` to `on` over `STATE_TONE` when `locked` changes.
pub fn lock_clamp_mark_glide(id: impl Into<ElementId>, off: Hsla, on: Hsla, locked: bool) -> Div {
    div()
        .w(px(14.0))
        .h(px(14.0))
        .relative()
        .child(crate::motion::glide_canvas(
            id,
            if locked { 1.0 } else { 0.0 },
            MotionSpec::STATE_TONE,
            move |bounds, t, window| {
                paint_padlock(bounds.origin, t, mix(off, on, t), window);
            },
        ))
}

/// A 14 px padlock; `shut` runs from 0 (shackle lifted, one leg free, body outlined) to 1
/// (shackle down in the body, body filled).
fn paint_padlock(origin: Point<Pixels>, shut: f32, color: Hsla, window: &mut Window) {
    let shut = shut.clamp(0.0, 1.0);
    let at = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
    let lift = (1.0 - shut) * 1.6;
    let shoulder = 4.6 - lift;
    let free_leg = shoulder + 0.4 + shut * (6.6 - shoulder - 0.4);
    let mut shackle = PathBuilder::stroke(px(1.4));
    shackle.move_to(at(4.6, 6.6));
    shackle.line_to(at(4.6, shoulder));
    shackle.cubic_bezier_to(
        at(9.4, shoulder),
        at(4.6, shoulder - 3.1),
        at(9.4, shoulder - 3.1),
    );
    shackle.line_to(at(9.4, free_leg));
    if let Ok(path) = shackle.build() {
        window.paint_path(path, color);
    }
    let body = |mut pb: PathBuilder| {
        pb.move_to(at(4.0, 6.6));
        pb.line_to(at(10.0, 6.6));
        pb.cubic_bezier_to(at(11.4, 8.0), at(10.8, 6.6), at(11.4, 7.2));
        pb.line_to(at(11.4, 11.4));
        pb.cubic_bezier_to(at(10.0, 12.8), at(11.4, 12.2), at(10.8, 12.8));
        pb.line_to(at(4.0, 12.8));
        pb.cubic_bezier_to(at(2.6, 11.4), at(3.2, 12.8), at(2.6, 12.2));
        pb.line_to(at(2.6, 8.0));
        pb.cubic_bezier_to(at(4.0, 6.6), at(2.6, 7.2), at(3.2, 6.6));
        pb.close();
        pb.build()
    };
    if let Ok(path) = body(PathBuilder::stroke(px(1.4))) {
        window.paint_path(path, color);
    }
    if shut > 0.001
        && let Ok(path) = body(PathBuilder::fill())
    {
        window.paint_path(path, color.opacity(shut));
    }
}

/// Bespoke sculpted play jewel / pause blades for the C2 stage transport button.
pub fn play_prism_mark(color: Hsla, playing: bool) -> Div {
    vector_mark(14.0, 14.0, move |origin, window| {
        if !playing {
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

/// Play triangle that folds into two pause bars (and back) when `playing` changes.
pub fn play_morph_mark(id: impl Into<ElementId>, color: Hsla, playing: bool, size: f32) -> Div {
    let target = if playing { 1.0 } else { 0.0 };
    div()
        .w(px(size))
        .h(px(size))
        .relative()
        .child(crate::motion::glide_canvas(
            id,
            target,
            std::time::Duration::from_millis(200),
            move |bounds, t, window| {
                let w = size * 0.80;
                let h = size * 0.92;
                let bar = w * 0.34;
                // The triangle's visual center sits left of its box: nudge it right at rest.
                let ox = f32::from(bounds.origin.x) + (size - w) * 0.5 + (1.0 - t) * size * 0.07;
                let oy = f32::from(bounds.origin.y) + (size - h) * 0.5;
                let mix = |a: (f32, f32), b: (f32, f32)| {
                    point(
                        px(ox + a.0 + (b.0 - a.0) * t),
                        px(oy + a.1 + (b.1 - a.1) * t),
                    )
                };
                let mid = w * 0.5;
                let halves = [
                    [
                        mix((0.0, 0.0), (0.0, 0.0)),
                        // At rest the halves overlap a little so no seam shows in the triangle.
                        mix((mid + 0.8, h * 0.25), (bar, 0.0)),
                        mix((mid + 0.8, h * 0.75), (bar, h)),
                        mix((0.0, h), (0.0, h)),
                    ],
                    [
                        mix((mid, h * 0.25), (w - bar, 0.0)),
                        mix((w, h * 0.5), (w, 0.0)),
                        mix((w, h * 0.5), (w, h)),
                        mix((mid, h * 0.75), (w - bar, h)),
                    ],
                ];
                for quad in halves {
                    let mut pb = PathBuilder::fill();
                    pb.move_to(quad[0]);
                    pb.line_to(quad[1]);
                    pb.line_to(quad[2]);
                    pb.line_to(quad[3]);
                    pb.close();
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
            },
        ))
}

/// What the status meter shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeterMode {
    /// Bars step up and down while the agent works.
    Working,
    /// Two tall bars: a pause sign.
    Paused,
}

/// Height of bar `index` at meter step `step`, from 0.2 to 1.0. Same step, same heights.
pub fn meter_bar_level(step: u64, index: usize) -> f32 {
    let mut x = step
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add((index as u64 + 1).wrapping_mul(0xbf58_476d_1ce4_e5b9));
    x ^= x >> 29;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 32;
    0.2 + (x % 1000) as f32 / 1000.0 * 0.8
}

/// Smoothly interpolated bar height for `status_meter` at continuous time `t_secs`.
fn smooth_meter_level(t_secs: f32, index: usize) -> f32 {
    let step_secs = METER_STEP_MS as f32 / 1000.0;
    let pos = (t_secs / step_secs).max(0.0);
    let step = pos.floor() as u64;
    let frac = pos - pos.floor();
    // Smoothstep interpolation between deterministic steps for silky motion with zero snapping.
    let s = frac * frac * (3.0 - 2.0 * frac);
    let a = meter_bar_level(step, index);
    let b = meter_bar_level(step.wrapping_add(1), index);
    a + (b - a) * s
}

/// The agent's state as a shape instead of a colored dot in a pill: four small bars that glide
/// smoothly while it works, stand as a pause sign while held.
pub fn status_meter(mode: MeterMode, color: Hsla) -> Div {
    const BARS: usize = 4;
    const BAR_W: f32 = 2.0;
    const GAP: f32 = 2.0;
    const H: f32 = 11.0;
    let w = BARS as f32 * BAR_W + (BARS as f32 - 1.0) * GAP;
    vector_mark(w, H, move |origin, window| {
        let t_secs = animation_clock_secs();
        for i in 0..BARS {
            let level = match mode {
                MeterMode::Working => smooth_meter_level(t_secs, i),
                MeterMode::Paused => {
                    if i == 1 || i == 2 {
                        1.0
                    } else {
                        0.0
                    }
                }
            };
            if level <= 0.0 {
                continue;
            }
            let bar_h = (H * level).max(2.0);
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(
                    point(
                        origin.x + px(i as f32 * (BAR_W + GAP)),
                        origin.y + px(H - bar_h),
                    ),
                    size(px(BAR_W), px(bar_h)),
                ),
                corner_radii: Corners::all(px(1.0)),
                background: color.into(),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });
        }
    })
}

/// How long one step of the working meter lasts.
pub const METER_STEP_MS: u64 = 180;

/// Smooth frame tick interval (~30 fps) used strictly while the agent is working and visible.
pub const WORKING_ANIM_TICK_MS: u64 = 33;

/// Continuous elapsed seconds for live working animations (status meter, startup stage sheen,
/// active progress shimmer). Zero allocation; driven only while the workspace schedules ticks.
pub fn animation_clock_secs() -> f32 {
    crate::motion::since(meter_clock()).as_secs_f32()
}

fn meter_clock() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *START.get_or_init(crate::motion::now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_fraction_clamps_cleanly_at_endpoints() {
        let b = Bounds::new(point(px(100.0), px(20.0)), size(px(234.0), px(28.0)));
        assert_eq!(slider_fraction_for_pointer(b, px(0.0)), 0.0);
        assert_eq!(slider_fraction_for_pointer(b, px(117.0)), 0.0);
        assert!((slider_fraction_for_pointer(b, px(217.0)) - 0.5).abs() < 1e-4);
        assert_eq!(slider_fraction_for_pointer(b, px(317.0)), 1.0);
        assert_eq!(slider_fraction_for_pointer(b, px(500.0)), 1.0);
    }

    #[gpui::test]
    fn slider_drag_follows_the_pointer_off_the_track(cx: &mut gpui::TestAppContext) {
        struct Host(Rc<Cell<f32>>);
        impl gpui::Render for Host {
            fn render(
                &mut self,
                _window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let value = Rc::clone(&self.0);
                let host = cx.entity();
                // Track: x 100..334, y 100..128. Thumb 34 wide, so 200px of travel from x=117.
                div()
                    .size_full()
                    .p(px(100.0))
                    .child(optical_glass_slider_interactive(
                        "test-slider",
                        self.0.get(),
                        Some(234.0),
                        &KinoTheme::dark(),
                        move |frac, _window, cx| {
                            value.set(frac);
                            host.update(cx, |_, cx| cx.notify());
                        },
                    ))
            }
        }

        let value = Rc::new(Cell::new(0.0_f32));
        let held = Rc::clone(&value);
        let (_host, cx) = cx.add_window_view(|_, _| Host(held));
        let none = gpui::Modifiers::default();
        let left = MouseButton::Left;

        cx.simulate_mouse_down(point(px(167.0), px(114.0)), left, none);
        assert!((value.get() - 0.25).abs() < 1e-3, "a press seeks");
        cx.simulate_mouse_move(point(px(187.0), px(114.0)), left, none);
        cx.simulate_mouse_move(point(px(217.0), px(300.0)), left, none);
        assert!(
            (value.get() - 0.5).abs() < 1e-3,
            "the drag goes on below the track"
        );
        cx.simulate_mouse_up(point(px(217.0), px(300.0)), left, none);
        cx.simulate_mouse_move(point(px(317.0), px(114.0)), None, none);
        assert!(
            (value.get() - 0.5).abs() < 1e-3,
            "a released pointer moves nothing"
        );
    }

    #[test]
    fn only_floating_sheets_cast_a_shadow() {
        let dark = KinoTheme::dark();
        let dark_rt = KinoTheme::for_mode(ThemeMode::Dark, true);
        let sheet = OpticalMaterial::LiquidGlass {
            sheet: true,
            over_stage: false,
        };
        let pod = OpticalMaterial::LiquidGlass {
            sheet: false,
            over_stage: false,
        };
        assert!(optical_drop_shadows(OpticalMaterial::BrushedMetal, &dark).is_empty());
        assert!(optical_drop_shadows(pod, &dark).is_empty());
        assert_eq!(optical_drop_shadows(sheet, &dark).len(), 1);
        assert_eq!(optical_drop_shadows(sheet, &dark_rt).len(), 1);
    }

    #[test]
    fn status_meter_bars_stay_in_range_and_change_with_the_step() {
        let levels: Vec<f32> = (0..4).map(|i| meter_bar_level(7, i)).collect();
        assert!(levels.iter().all(|l| (0.2..=1.0).contains(l)));
        assert_ne!(
            levels,
            (0..4).map(|i| meter_bar_level(8, i)).collect::<Vec<_>>()
        );
    }
}
