//! Partitioned Floating Tahoe Liquid Glass Topbar (`TOPBAR_H = 52px`).
//!
//! No continuous full-width bar, no `alpha v...` clutter, no shifting utility icons:
//! - Left (pixel-locked across all screens): Traffic-light glass capsule + `[kino  Context  v]` pod.
//! - Center (Your Video only): Floating Liquid Glass pod (`h=44px`) with 4 bespoke geometric
//!   `34x34` jewel controls (`Pause agent`, `Follow edits`, `Show timeline`, `Show notes`).
//!   Pause agent shows its words; the others keep their width and show theirs in a tag below
//!   on hover, so the row never shifts under the pointer.
//! - Right (pixel-locked): `[Stage Edition]` on Home or `[Export]` on Your Video +
//!   pixel-locked `[Settings]` glass pod on every screen.

use gpui::{
    AnyElement, App, Div, FontWeight, Hsla, MouseButton, Stateful, Window, deferred, div, hsla,
    prelude::*, px, relative,
};

use crate::components::{
    CrystalTone, OpticalMaterial, chevron_down_mark, crystal_button, crystal_button_words,
    director_notes_mark, export_gate_mark, follow_reticle_mark, liquid_glass_pod,
    liquid_glass_stage_pod, morphing_glass_control, optical_drop_shadows, optical_surface_backdrop,
    page_shelter, pause_blades_mark, settings_sliders_mark, stage_edition_mark,
    timeline_tracks_mark,
};
use crate::motion::{
    SizeAxis, ease_size, key_fade, mix, presence_keep, presence_w, text_swap, tween, tween_on,
};
use crate::new_video::load_stage_theme_assets_by_id;
use crate::state::{
    ActiveRender, AppScreen, AppState, GoProjects, GoSettings, GoYourVideo, OverlayState,
    StageBackgroundMode, StageMode, StartRender, ToggleDrawer, ToggleFollowAgent, ToggleTimeline,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, hex, hexa};

/// Standard floating pod height matching Pen Final App v3 (`h=38px` inside `TOPBAR_H=52px`).
const POD_H: f32 = 38.0;
/// Your Video center pod height housing `34x34` circular jewel controls (`px=5, gap=5`).
const CENTER_POD_H: f32 = 44.0;
/// Width of the idle Export pod, so it can ease to the progress pod's width.
const EXPORT_IDLE_W: f32 = 100.0;

/// Adaptive ink palette for topbar pods so Home over dark stage footage uses smoked crystal
/// with crisp luminous ink in both Dark and Light modes, while editing/secondary screens use
/// theme-matched frosted crystal.
#[derive(Clone, Copy)]
struct PodPalette {
    over_stage: bool,
    /// The pods sit on a dark surface (dark theme, or glass over the stage in any theme).
    dark_surface: bool,
    fg0: Hsla,
    fg_mid: Hsla,
    fg1: Hsla,
    active_bg: Hsla,
}

impl PodPalette {
    fn for_surface(over_stage: bool, theme: &KinoTheme) -> Self {
        if over_stage {
            Self {
                over_stage: true,
                dark_surface: true,
                fg0: hex(0xf3f5f9),
                fg_mid: hexa(0xeef2f8d8),
                fg1: hexa(0xd0d8e8a8),
                active_bg: hexa(0x58b2ff42),
            }
        } else {
            Self {
                over_stage: false,
                dark_surface: theme.mode == crate::theme::ThemeMode::Dark,
                fg0: theme.fg0,
                fg_mid: theme.fg_mid,
                fg1: theme.fg1,
                active_bg: theme.dock_pill_active,
            }
        }
    }

    /// A pod whose glass cross-fades (over `STATE_TONE`) between the stage glass and the plain
    /// glass when Home's photo is covered or uncovered. `id` must differ for each pod.
    fn pod(&self, theme: &KinoTheme, id: &'static str) -> Div {
        let theme = *theme;
        div()
            .h(px(POD_H))
            .rounded(px(999.0))
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .px(px(6.0))
            .child(tween_on(id, self.over_stage, move |t| pod_glass(t, &theme)))
    }

    /// Animated hover and press layer in the right tone for this surface.
    fn wash(&self, radius: f32) -> crate::motion::HoverWash {
        crate::motion::hover_wash(
            "wash",
            radius,
            crate::motion::WashTone::neutral(self.dark_surface),
        )
    }
}

/// Rounds an eased amount that is a hair from either end to that end, so resting looks stay exact.
fn settle(t: f32) -> f32 {
    if t < 0.01 {
        0.0
    } else if t > 0.99 {
        1.0
    } else {
        t
    }
}

/// The glass behind a pod at `over_stage` amount `t` (0 = plain glass, 1 = stage glass).
fn pod_glass(t: f32, theme: &KinoTheme) -> Div {
    let t = settle(t);
    let layer = |pod: Div, amount: f32| {
        pod.absolute()
            .inset_0()
            .size_full()
            .px(px(0.0))
            .when(amount < 1.0, |d| d.opacity(amount))
    };
    let mut glass = div().absolute().inset_0();
    if t < 1.0 {
        glass = glass.child(layer(liquid_glass_pod(theme, 999.0), 1.0 - t));
    }
    if t > 0.0 {
        glass = glass.child(layer(liquid_glass_stage_pod(theme, 999.0), t));
    }
    glass
}

/// Live animated hover-morph weights `[0.0, 1.0]` for the 4 center controls on `Your Video`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TopbarHoverState {
    pub pause: f32,
    pub follow: f32,
    pub timeline: f32,
    pub notes: f32,
}

/// Interactive events emitted by clickable/hoverable controls inside the Topbar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TopbarEvent {
    GoYourVideo,
    /// The kino name in the corner: always the Home screen.
    GoHome,
    ToggleProjectSwitcher,
    ToggleTimeline,
    ToggleDrawer,
    ToggleFollowAgent,
    ToggleHold,
    ToggleShare,
    OpenSettings,
    OpenAppearanceSettings,
    CycleStageEdition,
    OpenUpdates,
    OpenCrewActivity,
    ToggleRenderMenu,
    OpenRenders,
    StopRecording,
    OpenNeeds,
    HoverControl(&'static str, bool),
}

/// Renders the fixed-height (`52px`) topbar with macOS traffic-light clearance.
pub fn render_topbar(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
) -> AnyElement {
    render_topbar_with_fullscreen(state, theme, fonts, window_w, false)
}

/// Renders the fixed-height (`52px`) topbar with explicit fullscreen clearance control
/// and default GPUI action dispatch.
pub fn render_topbar_with_fullscreen(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    fullscreen: bool,
) -> AnyElement {
    render_topbar_with(
        state,
        theme,
        fonts,
        window_w,
        fullscreen,
        |event, window, cx| match event {
            TopbarEvent::GoYourVideo => window.dispatch_action(Box::new(GoYourVideo), cx),
            TopbarEvent::GoHome | TopbarEvent::ToggleProjectSwitcher => {
                window.dispatch_action(Box::new(GoProjects), cx);
            }
            TopbarEvent::ToggleTimeline => window.dispatch_action(Box::new(ToggleTimeline), cx),
            TopbarEvent::ToggleDrawer
            | TopbarEvent::OpenCrewActivity
            | TopbarEvent::OpenNeeds
            | TopbarEvent::OpenRenders => {
                window.dispatch_action(Box::new(ToggleDrawer), cx);
            }
            TopbarEvent::ToggleFollowAgent => {
                window.dispatch_action(Box::new(ToggleFollowAgent), cx);
            }
            TopbarEvent::OpenSettings
            | TopbarEvent::OpenAppearanceSettings
            | TopbarEvent::OpenUpdates => {
                window.dispatch_action(Box::new(GoSettings), cx);
            }
            TopbarEvent::ToggleRenderMenu => window.dispatch_action(Box::new(StartRender), cx),
            TopbarEvent::ToggleHold
            | TopbarEvent::ToggleShare
            | TopbarEvent::CycleStageEdition
            | TopbarEvent::StopRecording
            | TopbarEvent::HoverControl(_, _) => {}
        },
    )
}

/// Renders the fixed-height (`52px`) partitioned topbar routing clicks through `on_event`.
pub fn render_topbar_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    fullscreen: bool,
    on_event: F,
) -> AnyElement
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    render_topbar_interactive(
        state,
        theme,
        fonts,
        window_w,
        fullscreen,
        TopbarHoverState::default(),
        on_event,
    )
}

/// Renders the partitioned Floating Liquid Glass topbar with smooth morphing hover weights.
pub fn render_topbar_interactive<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    fullscreen: bool,
    hover: TopbarHoverState,
    on_event: F,
) -> AnyElement
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let left_pad = Geometry::mac_left_pad_for_width(window_w, fullscreen);
    let right_pad = Geometry::page_margin_for_width(window_w);
    let tight = window_w < 1080.0;
    let compact = window_w < 920.0;
    let narrow = window_w < Geometry::BREAKPOINT_MEDIUM;
    let gap = if tight { 6.0 } else { 8.0 };

    let is_home = state.screen == AppScreen::YourVideo && state.stage_mode == StageMode::NewVideo;
    let is_secondary = state.screen != AppScreen::YourVideo;
    let over_stage = is_home
        && state.settings.stage_mode != StageBackgroundMode::Plain
        && !state.home_vault_open;
    let palette = PodPalette::for_surface(over_stage, theme);

    let left = render_left_pod(
        state,
        theme,
        fonts,
        narrow,
        compact,
        is_home,
        palette,
        on_event.clone(),
    );

    let center = if !is_home && !is_secondary {
        Some(render_editing_center_pod(
            state,
            theme,
            fonts,
            tight,
            hover,
            on_event.clone(),
        ))
    } else {
        None
    };

    let right = if is_home {
        render_home_right_pods(state, theme, narrow, gap, palette, on_event)
    } else if is_secondary {
        render_secondary_right_pods(state, theme, tight, narrow, gap, palette, on_event)
    } else {
        render_editing_right_pods(state, theme, fonts, tight, gap, palette, on_event)
    };

    // Transparent floating lane: zero continuous full-width bar, no clipping of cast glass shadows.
    let mut bar = div()
        .relative()
        .w_full()
        .h(px(Geometry::TOPBAR_H))
        .flex_shrink_0()
        .pl(px(left_pad))
        .pr(px(right_pad))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(if tight { 8.0 } else { 12.0 }));

    // Separate macOS Tahoe Liquid Glass traffic-light capsule behind native macOS window controls.
    // It starts on the page margin, so it lines up with the panels below it.
    if !fullscreen {
        bar = bar.child(
            palette
                .pod(theme, "pod-traffic")
                .absolute()
                .left(px(Geometry::page_margin_for_width(window_w)))
                .top(px((Geometry::TOPBAR_H - POD_H) * 0.5))
                .w(px(Geometry::TRAFFIC_POD_W))
                .px(px(0.0)),
        );
    }

    bar = bar.child(left);

    // The center pod is placed on the window's middle, outside the row, so it stays put however
    // wide the pills on either side get (Needs you, REC, Export). The wrapper holds no handlers,
    // so it takes no clicks.
    if let Some(center_el) = center {
        bar = bar.child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .right_0()
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .child(center_el),
        );
    }

    bar.child(right).into_any_element()
}

/// Left floating Liquid Glass pod: `[kino   Context  v]` (pixel-locked across every screen).
#[allow(clippy::too_many_arguments)]
fn render_left_pod<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    narrow: bool,
    compact: bool,
    is_home: bool,
    palette: PodPalette,
    on_event: F,
) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let context_label = match state.screen {
        AppScreen::YourVideo if is_home => {
            if state.home_vault_open {
                "Videos".to_string()
            } else {
                "Home".to_string()
            }
        }
        AppScreen::YourVideo => state.project.title.clone(),
        AppScreen::Projects => "Videos".to_string(),
        AppScreen::Settings(_) => "Settings".to_string(),
    };

    let max_w = if narrow {
        98.0
    } else if compact {
        130.0
    } else {
        184.0
    };

    let on_brand = on_event.clone();
    let allow_switcher = !is_home && state.screen != AppScreen::Projects;
    let switcher_active = allow_switcher && matches!(state.overlay, OverlayState::ProjectSwitcher);

    let pod = palette
        .pod(theme, "pod-left")
        .px(px(12.0))
        .gap(px(6.0))
        .flex_shrink_0()
        .child(
            div()
                .id("topbar-brand")
                .font_family(fonts.display.clone())
                .text_size(px(14.0))
                .font_weight(FontWeight::BOLD)
                .text_color(palette.fg0)
                .whitespace_nowrap()
                .cursor_pointer()
                .child(palette.wash(999.0))
                .on_click(move |_, window, cx| on_brand(TopbarEvent::GoHome, window, cx))
                .child("kino"),
        );

    if allow_switcher {
        pod.child(render_context_switcher(
            context_label,
            max_w,
            switcher_active,
            palette,
            on_event,
        ))
    } else {
        pod.child(render_static_context_label(context_label, max_w, palette))
    }
}

fn render_static_context_label(title: String, max_w: f32, palette: PodPalette) -> Stateful<Div> {
    let matte = crate::theme::matte_look();
    let radius = if matte { 7.0 } else { 999.0 };
    div()
        .id("topbar-context-label")
        .h(px(28.0))
        .max_w(px(max_w))
        .px(px(9.0))
        .rounded(px(radius))
        .flex()
        .flex_row()
        .items_center()
        .text_color(palette.fg_mid)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(text_swap("switcher-words", title)),
        )
}

fn render_context_switcher<F>(
    title: String,
    max_w: f32,
    active: bool,
    palette: PodPalette,
    on_event: F,
) -> Stateful<Div>
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    crate::ui_rules::claim_control(
        crate::ui_rules::ControlRole::ProjectPicker,
        "topbar-project-switcher",
    );
    let matte = crate::theme::matte_look();
    let lit_bg = if matte {
        // Matte look: the open menu's button is a quiet neutral block, not a blue pill.
        palette.fg0.opacity(0.10)
    } else {
        palette.active_bg
    };
    let radius = if matte { 7.0 } else { 999.0 };
    // The words: one plain line at rest; while they change, the old words fade out over the
    // new ones and the button eases to the new width.
    let words = div()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
        .child(text_swap("switcher-words", title));

    div()
        .id("topbar-project-switcher")
        .h(px(28.0))
        .max_w(px(max_w))
        .px(px(9.0))
        .rounded(px(radius))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .text_color(palette.fg_mid)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .child(tween_on("switcher-lit", active, move |t| {
            let (t, fill) = (settle(t), div().absolute().inset_0().rounded(px(radius)));
            if t > 0.0 {
                fill.bg(mix(hsla(0.0, 0.0, 0.0, 0.0), lit_bg, t))
            } else {
                fill
            }
        }))
        .child(palette.wash(999.0))
        .on_click(move |_, window, cx| on_event(TopbarEvent::ToggleProjectSwitcher, window, cx))
        .child(words)
        .child(chevron_down_mark(palette.fg1))
}

/// Center floating Liquid Glass pod on `Your Video` (`h=44px`, `px=5px`, `gap=5px`):
/// Houses `34x34` circular jewel controls; hovered words show in a tag below, never by widening.
fn render_editing_center_pod<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    tight: bool,
    hover: TopbarHoverState,
    on_event: F,
) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let pause_label = if state.held {
        "Resume agent"
    } else {
        "Pause agent"
    };
    let pause_tone = if state.held {
        CrystalTone::Amber
    } else {
        CrystalTone::Neutral
    };
    let pause_icon_color = if state.held {
        theme.redo_ink
    } else if hover.pause > 0.05 {
        theme.fg0
    } else {
        theme.fg_mid
    };
    let on_pause_click = on_event.clone();
    let on_pause_hover = on_event.clone();
    // The pause control always shows its words: it is the one action here that changes what
    // the agent does, so it is never an unlabeled icon. Tight windows fall back to the icon.
    let pause_morph = if state.held || !tight { 1.0 } else { 0.0 };
    let pause_tag = if pause_morph < 1.0 { hover.pause } else { 0.0 };
    let pause_icon_color = if !state.held && !tight {
        theme.fg0
    } else {
        pause_icon_color
    };
    // The words slide open and shut with the window size or the held state, not in one jump.
    let (held, theme_pause) = (state.held, *theme);
    let pause_btn = tween("topbar-hold-morph", pause_morph, move |morph| {
        morphing_glass_control(
            "topbar-hold",
            pause_blades_mark(pause_icon_color, held).into_any_element(),
            pause_label,
            morph,
            held,
            pause_tone,
            82.0,
            &theme_pause,
        )
        .h(px(34.0))
        .min_w(px(34.0))
        .on_hover(move |hovered, window, cx| {
            on_pause_hover(TopbarEvent::HoverControl("pause", *hovered), window, cx);
        })
        .on_click(move |_, window, cx| on_pause_click(TopbarEvent::ToggleHold, window, cx))
    });

    // Active Follow edits paints AuroFlow(Sapphire) behind the icon, so ink must be sapphire_ink
    // (crisp white in both Dark and Light modes, never dark accent blue on blue).
    let follow_icon_color = if state.follow_agent {
        theme.sapphire_ink
    } else if hover.follow > 0.05 {
        theme.fg0
    } else {
        theme.fg_mid
    };
    let on_follow_click = on_event.clone();
    let on_follow_hover = on_event.clone();
    let follow_btn = morphing_glass_control(
        "topbar-follow-agent",
        follow_reticle_mark(follow_icon_color, state.follow_agent).into_any_element(),
        "Follow edits",
        0.0,
        state.follow_agent,
        CrystalTone::Sapphire,
        74.0,
        theme,
    )
    .h(px(34.0))
    .min_w(px(34.0))
    .on_hover(move |hovered, window, cx| {
        on_follow_hover(TopbarEvent::HoverControl("follow", *hovered), window, cx);
    })
    .on_click(move |_, window, cx| on_follow_click(TopbarEvent::ToggleFollowAgent, window, cx));

    let timeline_ready = state.timeline_ready();
    let timeline_hover = if timeline_ready { hover.timeline } else { 0.0 };
    let timeline_icon_color = if state.timeline_open || timeline_hover > 0.05 {
        theme.fg0
    } else {
        theme.fg_mid
    };
    let timeline_label = if state.timeline_open {
        "Hide timeline"
    } else {
        "Show timeline"
    };
    let on_timeline_click = on_event.clone();
    let on_timeline_hover = on_event.clone();
    let timeline_btn = morphing_glass_control(
        "topbar-timeline",
        timeline_tracks_mark(timeline_icon_color).into_any_element(),
        timeline_label,
        0.0,
        state.timeline_open,
        CrystalTone::Neutral,
        82.0,
        theme,
    )
    .h(px(34.0))
    .min_w(px(34.0))
    .on_hover(move |hovered, window, cx| {
        on_timeline_hover(TopbarEvent::HoverControl("timeline", *hovered), window, cx);
    })
    .on_click(move |_, window, cx| on_timeline_click(TopbarEvent::ToggleTimeline, window, cx));

    let notes_active = state.drawer_open && !state.drawer_idle_rail;
    let notes_icon_color = if notes_active || hover.notes > 0.05 {
        theme.fg0
    } else {
        theme.fg_mid
    };
    let notes_label = if notes_active {
        "Hide notes"
    } else {
        "Show notes"
    };
    let on_notes_click = on_event.clone();
    let on_notes_hover = on_event.clone();
    let notes_btn = morphing_glass_control(
        "topbar-chat",
        director_notes_mark(notes_icon_color).into_any_element(),
        notes_label,
        0.0,
        notes_active,
        CrystalTone::Neutral,
        70.0,
        theme,
    )
    .h(px(34.0))
    .min_w(px(34.0))
    .on_hover(move |hovered, window, cx| {
        on_notes_hover(TopbarEvent::HoverControl("notes", *hovered), window, cx);
    })
    .on_click(move |_, window, cx| on_notes_click(TopbarEvent::ToggleDrawer, window, cx));

    // Who is working is shown in Director notes, not as name chips in the topbar.
    let _ = fonts;
    crate::ui_rules::claim_control(crate::ui_rules::ControlRole::PauseAgent, "topbar-hold");
    crate::ui_rules::claim_control(
        crate::ui_rules::ControlRole::FollowAgent,
        "topbar-follow-agent",
    );
    if timeline_ready {
        crate::ui_rules::claim_control(
            crate::ui_rules::ControlRole::ToggleTimeline,
            "topbar-timeline",
        );
    }
    crate::ui_rules::claim_control(crate::ui_rules::ControlRole::ToggleNotes, "topbar-chat");
    let theme_timeline = *theme;
    div().flex().flex_row().items_center().child(
        liquid_glass_pod(theme, 999.0)
            .h(px(CENTER_POD_H))
            .px(px(5.0))
            .gap(px(5.0))
            .child(with_hover_tag(pause_btn, pause_label, pause_tag, theme))
            .child(with_hover_tag(
                follow_btn,
                "Follow edits",
                hover.follow,
                theme,
            ))
            .child(presence_w("topbar-timeline-in", timeline_ready, move |t| {
                with_hover_tag(
                    timeline_btn,
                    timeline_label,
                    timeline_hover,
                    &theme_timeline,
                )
                .when(t < 1.0, |el| el.opacity(t))
            }))
            .child(with_hover_tag(notes_btn, notes_label, hover.notes, theme)),
    )
}

/// Width of the box a hover tag is centered in, wider than any tag's words.
const HOVER_TAG_BOX_W: f32 = 160.0;

/// A toolbar button with its words in a small tag under it while hovered (`t` 0 to 1).
/// The button never changes width, so nothing in the row moves under the pointer. The tag is
/// painted after the page, so the stage below never covers it, and it takes no clicks.
fn with_hover_tag(button: impl IntoElement, label: &'static str, t: f32, theme: &KinoTheme) -> Div {
    let t = settle(t);
    let wrap = div().relative().flex_shrink_0().child(button);
    if t <= 0.0 {
        return wrap;
    }
    let tag = div()
        .px(px(8.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .bg(theme.bg2)
        .border_1()
        .border_color(theme.line)
        .text_color(theme.fg0)
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(label);
    wrap.child(
        deferred(
            div()
                .absolute()
                .top(px(40.0 - 4.0 * (1.0 - t)))
                .left(px(17.0 - HOVER_TAG_BOX_W * 0.5))
                .w(px(HOVER_TAG_BOX_W))
                .flex()
                .justify_center()
                .opacity(t)
                .child(tag),
        )
        .with_priority(2),
    )
}

/// Pixel-locked right utility capsule (`[Settings]`) present on EVERY screen.
/// Fixed `38x38px` (`px=5`) housing a `28x28` circular button so the active Sapphire
/// Settings ring always has 5px breathing margin.
fn render_utility_capsule<F>(
    settings_active: bool,
    palette: PodPalette,
    theme: &KinoTheme,
    on_event: F,
) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    crate::ui_rules::claim_control(
        crate::ui_rules::ControlRole::SettingsAccess,
        "topbar-settings",
    );
    let mut settings_btn = div()
        .id("topbar-settings")
        .relative()
        .w(px(28.0))
        .h(px(28.0))
        .rounded(px(999.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .on_click(move |_, window, cx| on_event(TopbarEvent::OpenSettings, window, cx));

    // The sapphire disc and the ink ease in and out when Settings opens or closes.
    let theme_c = *theme;
    let (quiet_ink, lit_ink) = (palette.fg0, theme.sapphire_ink);
    settings_btn = settings_btn
        .child(tween_on("settings-lit", settings_active, move |t| {
            let t = settle(t);
            let mut disc = div().absolute().inset_0();
            if t > 0.0 {
                disc = disc.child(div().absolute().inset_0().opacity(t).child(
                    optical_surface_backdrop(
                        OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
                        999.0,
                        &theme_c,
                    ),
                ));
            }
            disc
        }))
        .when(!settings_active, |btn| btn.child(palette.wash(999.0)))
        .child(tween_on("settings-ink", settings_active, move |t| {
            settings_sliders_mark(mix(quiet_ink, lit_ink, settle(t)))
        }));

    palette
        .pod(theme, "pod-utility")
        .w(px(POD_H))
        .px(px(5.0))
        .justify_center()
        .flex_shrink_0()
        .child(settings_btn)
}

/// Right pods on Unified Home: `[Stage Edition] [Settings]`.
fn render_home_right_pods<F>(
    state: &AppState,
    theme: &KinoTheme,
    narrow: bool,
    gap: f32,
    palette: PodPalette,
    on_event: F,
) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let settings_active = matches!(state.screen, AppScreen::Settings(_));
    let mut right = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(gap))
        .flex_shrink_0();

    if state.settings.stage_mode != StageBackgroundMode::Plain {
        crate::ui_rules::claim_control(
            crate::ui_rules::ControlRole::StageBackdrop,
            "topbar-stage-edition",
        );
        let assets = load_stage_theme_assets_by_id(&state.settings.stage_theme_id);
        let on_cycle = on_event.clone();
        let on_right_click = on_event.clone();
        let mut edition_pod = palette
            .pod(theme, "pod-edition")
            .id("topbar-stage-edition")
            .px(px(if narrow { 0.0 } else { 12.0 }))
            .gap(px(6.0))
            .justify_center()
            .text_color(palette.fg0)
            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .cursor_pointer()
            .child(palette.wash(999.0))
            .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                on_right_click(TopbarEvent::OpenAppearanceSettings, window, cx);
            })
            .on_click(move |ev, window, cx| {
                if ev.modifiers().alt {
                    on_cycle(TopbarEvent::OpenAppearanceSettings, window, cx);
                } else {
                    on_cycle(TopbarEvent::CycleStageEdition, window, cx);
                }
            })
            .child(stage_edition_mark(palette.fg_mid));

        if narrow {
            edition_pod = edition_pod.w(px(POD_H));
        } else {
            edition_pod = edition_pod.child(text_swap("topbar-edition-name", assets.name));
        }

        right = right.child(edition_pod);
    }

    right.child(render_utility_capsule(
        settings_active,
        palette,
        theme,
        on_event,
    ))
}

/// Right pods on Secondary screens (`Settings`, `Projects`):
/// Keeps `[Settings]` pixel-locked on the far right, ALWAYS keeps `"Back to stage"`
/// reachable (even while an export is running), and shows active render progress alongside it.
#[allow(clippy::too_many_arguments)]
fn render_secondary_right_pods<F>(
    state: &AppState,
    theme: &KinoTheme,
    tight: bool,
    narrow: bool,
    gap: f32,
    palette: PodPalette,
    on_event: F,
) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let settings_active = matches!(state.screen, AppScreen::Settings(_));
    let mut right = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(gap))
        .flex_shrink_0();

    // The progress pod eases in and out, so Back to video slides instead of jumping.
    let (pod_tight, pod_theme, on_pod) = (tight || narrow, *theme, on_event.clone());
    right = right.child(presence_keep(
        "topbar-render-in",
        state.voice.active_render.clone(),
        move |render, t| {
            ease_size(
                "presence-size",
                SizeAxis::Width,
                t,
                render_export_pod(Some(&render), pod_tight, &pod_theme, on_pod),
            )
        },
    ));

    let on_back = on_event.clone();
    let back_label = if narrow { "Video" } else { "Back to video" };
    right = right.child(
        palette
            .pod(theme, "pod-back")
            .id("topbar-your-video")
            .px(px(if narrow { 11.0 } else { 14.0 }))
            .justify_center()
            .text_color(palette.fg0)
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .cursor_pointer()
            .child(palette.wash(999.0))
            .child(back_label)
            .on_click(move |_, window, cx| on_back(TopbarEvent::GoYourVideo, window, cx)),
    );

    right.child(render_utility_capsule(
        settings_active,
        palette,
        theme,
        on_event,
    ))
}

/// Right pods on `Your Video`: optional Needs / Rec pill + AuroFlow Sapphire `[Export]` + `[Settings]`.
fn render_editing_right_pods<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    tight: bool,
    gap: f32,
    palette: PodPalette,
    on_event: F,
) -> Div
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    let settings_active = matches!(state.screen, AppScreen::Settings(_));
    let mut right = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(gap))
        .flex_shrink_0();

    let needs_count = if !state.needs_items.is_empty() {
        state.needs_items.len()
    } else if state.decision.is_some() {
        1
    } else {
        0
    };
    // The Needs you and REC pills fade in when they appear and out when they go. A leaving
    // Needs you pill shows its plain label.
    let on_needs = on_event.clone();
    let label = if needs_count > 1 {
        format!("Needs you ({needs_count})")
    } else {
        "Needs you".to_string()
    };
    let needs = crystal_button("topbar-needs-bar", label, CrystalTone::Amber, POD_H, theme)
        .on_click(move |_, window, cx| on_needs(TopbarEvent::OpenNeeds, window, cx));
    right = right.child(presence_w("topbar-needs-in", needs_count > 0, move |t| {
        needs.when(t < 1.0, |pill| pill.opacity(t))
    }));

    let on_stop_rec = on_event.clone();
    let mins = state.recording_elapsed_secs / 60;
    let secs = state.recording_elapsed_secs % 60;
    // The clock ticks every second, so it sits in a box that holds its room instead of
    // cross-fading or nudging the words beside it.
    let rec_words = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .child("REC")
        .child(
            div()
                .min_w(px(42.0))
                .flex()
                .justify_center()
                .child(format!("{mins:02}:{secs:02}")),
        )
        .child("Stop");
    let rec = crystal_button_words(
        "topbar-recording-stop",
        rec_words,
        CrystalTone::Crimson,
        POD_H,
        theme,
    )
    .font_family(fonts.display.clone())
    .on_click(move |_, window, cx| on_stop_rec(TopbarEvent::StopRecording, window, cx));
    right = right.child(presence_w("topbar-rec-in", state.recording, move |t| {
        rec.when(t < 1.0, |pill| pill.opacity(t))
    }));

    right
        .child(render_export_pod(
            state.voice.active_render.as_ref(),
            tight,
            theme,
            on_event.clone(),
        ))
        .child(render_utility_capsule(
            settings_active,
            palette,
            theme,
            on_event,
        ))
}

/// The Export pod: idle glass, or the sapphire progress pod while a render runs. Its width
/// eases between the two so the pods beside it slide.
fn render_export_pod<F>(
    active_render: Option<&ActiveRender>,
    tight: bool,
    theme: &KinoTheme,
    on_event: F,
) -> crate::motion::Tween
where
    F: Fn(TopbarEvent, &mut Window, &mut App) + Clone + 'static,
{
    // Idle Export is quiet dark glass; the sapphire body appears only while a render runs.
    let mat = OpticalMaterial::AuroFlow(CrystalTone::Sapphire);
    let idle_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };

    let busy = active_render.is_some();
    crate::ui_rules::claim_control(crate::ui_rules::ControlRole::ExportVideo, "topbar-render");
    let pod = if let Some(render) = active_render {
        let pct = render.progress_pct.min(100);
        let label = if tight {
            format!("{pct}%")
        } else {
            format!("Export {pct}%")
        };
        let fill = (pct as f32 / 100.0).clamp(0.0, 1.0);
        let bar = theme.auro_sapphire_rim;

        div()
            .id("topbar-render")
            .relative()
            .h(px(POD_H))
            .px(px(14.0))
            .rounded(px(999.0))
            .shadow(optical_drop_shadows(mat, true, theme))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .text_color(theme.sapphire_ink)
            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .overflow_hidden()
            .cursor_pointer()
            .on_click(move |_, window, cx| on_event(TopbarEvent::OpenRenders, window, cx))
            .child(optical_surface_backdrop(mat, 999.0, theme))
            .child(crate::components::control_wash(999.0, true, theme))
            .child(label)
            // The bar glides between progress steps instead of jumping 1% at a time.
            .child(tween("topbar-render-fill", fill, move |fill| {
                div()
                    .absolute()
                    .left(px(0.0))
                    .bottom(px(0.0))
                    .h(px(3.0))
                    .w(relative(fill))
                    .bg(bar)
            }))
    } else {
        div()
            .id("topbar-render")
            .relative()
            .h(px(POD_H))
            .px(px(15.0))
            .rounded(px(999.0))
            .shadow(optical_drop_shadows(idle_mat, false, theme))
            .text_color(theme.fg0)
            .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(7.0))
            .cursor_pointer()
            .on_click(move |_, window, cx| on_event(TopbarEvent::ToggleRenderMenu, window, cx))
            // Matte look: the same box as the other top bar groups.
            .when(crate::theme::matte_look(), |d| {
                d.child(page_shelter(theme, 999.0))
            })
            .when(!crate::theme::matte_look(), |d| {
                d.child(optical_surface_backdrop(idle_mat, 999.0, theme))
            })
            .child(crate::components::control_wash(999.0, false, theme))
            .child(export_gate_mark(theme.fg_mid))
            .child("Export")
    };
    let width = if !busy {
        EXPORT_IDLE_W
    } else if tight {
        64.0
    } else {
        112.0
    };
    // When a render starts or ends, the new pod fades in while the width glides.
    tween("topbar-export-w", width, move |width| {
        key_fade("topbar-export-kind", busy, move |previous, _, t| {
            pod.w(px(width))
                .when(previous.is_some() && t < 1.0, |pod| pod.opacity(t))
        })
    })
}
