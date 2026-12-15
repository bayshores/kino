//! `G10` Monochrome Precision NLE Timeline and compact folded ShotStrip.
//!
//! Design contract:
//! - ZERO squiggly bezier curve lines on motion layers.
//! - Brushed dark obsidian metal recessed tray with calm monochrome smoked-glass layer clips,
//!   subtle left/right trim grip notches, and crisp micro diamond keyframe markers.
//! - High-density razor-fine silver hairline audio waveform drawn via GPUI `canvas()` + `PathBuilder`.
//! - Sea-glass beat-lock pins for `state.locked_beats` and sculpted convex sapphire playhead cap + needle.

use std::sync::{Arc, Mutex};

use gpui::{
    AnyElement, App, Bounds, Div, FontWeight, Hsla, MouseButton, MouseDownEvent, PathBuilder,
    Pixels, SharedString, Stateful, Window, canvas, div, linear_color_stop, linear_gradient, point,
    prelude::*, px,
};

use crate::components::{glass_shadows, machined_well};
use crate::state::{AppState, LayerKind, TimelineLayer, format_short_time, format_timecode};
use crate::theme::{BundledFonts, Geometry, KinoTheme};

/// Interactive events emitted by the TimelineDock and folded ShotStrip.
#[derive(Clone, Debug, PartialEq)]
pub enum TimelineEvent {
    SeekTo(f64),
    ZoomIn,
    ZoomOut,
    ZoomFit,
    SelectLayer(String),
    SelectShot(usize),
    MarkSeen,
}

/// Renders the expanded `G10` timeline when `state.timeline_open` is true,
/// or the compact folded shot strip otherwise (default `1.0x` zoom, no callbacks).
pub fn render_timeline(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    available_w: f32,
    window_w: f32,
    window_h: f32,
) -> AnyElement {
    render_timeline_with(
        state,
        theme,
        fonts,
        available_w,
        window_w,
        window_h,
        1.0,
        |_, _, _| {},
    )
}

/// Renders the expanded `G10` timeline or folded shot strip with scrubbing and zoom controls.
#[allow(clippy::too_many_arguments)]
pub fn render_timeline_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    available_w: f32,
    window_w: f32,
    window_h: f32,
    zoom: f32,
    on_event: F,
) -> AnyElement
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    if state.timeline_open {
        render_open_timeline(
            state,
            theme,
            fonts,
            available_w,
            window_w,
            window_h,
            zoom.clamp(1.0, 32.0),
            on_event,
        )
    } else {
        render_shot_strip(state, theme, fonts, available_w, on_event)
    }
}

/// Visible `(window_start_secs, window_duration_secs)` for the given zoom factor centered on playhead.
pub fn visible_time_window(duration: f64, playhead_secs: f64, zoom: f32) -> (f64, f64) {
    let safe_dur = duration.max(0.1);
    let z = (zoom.clamp(1.0, 32.0)) as f64;
    if z <= 1.001 {
        return (0.0, safe_dur);
    }
    let visible = (safe_dur / z).max(0.1);
    let half = visible * 0.5;
    let start = (playhead_secs - half).clamp(0.0, (safe_dur - visible).max(0.0));
    (start, visible)
}

fn scrub_time_from_click(
    ev: &MouseDownEvent,
    bounds_slot: &Arc<Mutex<Option<Bounds<Pixels>>>>,
    view_start: f64,
    view_dur: f64,
    fallback_w: f32,
) -> f64 {
    let (origin_x, width) = bounds_slot
        .lock()
        .ok()
        .and_then(|g| *g)
        .map(|b| (f32::from(b.origin.x), f32::from(b.size.width).max(1.0)))
        .unwrap_or((0.0, fallback_w.max(1.0)));
    let local_x = f32::from(ev.position.x) - origin_x;
    let ratio = (local_x / width).clamp(0.0, 1.0) as f64;
    (view_start + ratio * view_dur).max(0.0)
}

fn bounds_tracker(slot: Arc<Mutex<Option<Bounds<Pixels>>>>) -> impl IntoElement {
    canvas(
        move |bounds, _window, _cx| {
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(bounds);
            }
        },
        |_bounds, _state, _window, _cx| {},
    )
    .absolute()
    .inset_0()
}

#[allow(clippy::too_many_arguments)]
fn render_open_timeline<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    available_w: f32,
    window_w: f32,
    window_h: f32,
    zoom: f32,
    on_event: F,
) -> AnyElement
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let total_h = Geometry::timeline_height_for_window(window_h);
    let duration = state.project.duration_secs.max(0.1);
    let (view_start, view_dur) = visible_time_window(duration, state.playhead_secs, zoom);
    let label_w =
        Geometry::timeline_label_w_for_width(window_w).min((available_w * 0.28).max(112.0));
    let track_w = (available_w - label_w - 4.0).max(120.0);
    let playhead_ratio = ((state.playhead_secs - view_start) / view_dur).clamp(0.0, 1.0) as f32;
    let playhead_x = (playhead_ratio * track_w).clamp(0.0, (track_w - 2.0).max(0.0));
    let decision_span = active_decision_span(state, view_start, view_dur, track_w);

    let header = render_timeline_header(state, label_w, theme, fonts, on_event.clone());
    let ruler = render_timeline_ruler(
        state,
        label_w,
        track_w,
        view_start,
        view_dur,
        playhead_x,
        decision_span,
        theme,
        fonts,
        on_event.clone(),
    );

    let row_h = 30.0_f32;
    let rows_area_h = (total_h - 32.0 - 28.0 - 4.0).max(60.0);
    let visible_slots = (rows_area_h / row_h).ceil() as usize;
    let filler_rows = visible_slots.saturating_sub(state.layers.len());

    let mut rows_scroll = div()
        .id("timeline-rows-scroll")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scroll()
        .py(px(4.0))
        .flex()
        .flex_col()
        .gap(px(4.0));

    for (idx, layer) in state.layers.iter().enumerate() {
        rows_scroll = rows_scroll.child(render_g10_layer_row(
            idx,
            layer,
            label_w,
            track_w,
            view_start,
            view_dur,
            playhead_x,
            &state.locked_beats,
            theme,
            fonts,
            on_event.clone(),
        ));
    }

    // Quiet empty track slots so the brushed-metal timeline bed feels structured without clutter.
    for idx in 0..filler_rows.min(4) {
        rows_scroll = rows_scroll.child(render_empty_lane_row(
            idx,
            label_w,
            track_w,
            view_start,
            view_dur,
            playhead_x,
            theme,
            on_event.clone(),
        ));
    }

    machined_well(theme, 18.0)
        .w_full()
        .h(px(total_h))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(header)
        .child(ruler)
        .child(rows_scroll)
        .into_any_element()
}

fn render_timeline_header<F>(
    state: &AppState,
    label_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let layer_summary = match state.layers.len() {
        0 => "Tracks".to_string(),
        1 => "1 track".to_string(),
        n => format!("{n} tracks"),
    };

    let on_out = on_event.clone();
    let on_in = on_event.clone();
    let on_fit = on_event.clone();
    let on_seen = on_event;

    let mut right_tools = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0));

    if state.unread_changes_count > 0 {
        let label = format!("{} new", state.unread_changes_count);
        right_tools = right_tools.child(
            div()
                .id("timeline-mark-seen")
                .h(px(20.0))
                .px(px(8.0))
                .rounded(px(999.0))
                .bg(theme.sapphire_top)
                .border_1()
                .border_color(theme.sapphire_rim)
                .text_color(theme.sapphire_ink)
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .flex()
                .items_center()
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    on_seen(TimelineEvent::MarkSeen, window, cx);
                })
                .child(label),
        );
    }

    right_tools = right_tools
        .child(
            zoom_chip("timeline-zoom-out", "-", theme, fonts).on_click(move |_, window, cx| {
                on_out(TimelineEvent::ZoomOut, window, cx);
            }),
        )
        .child(
            zoom_chip("timeline-zoom-in", "+", theme, fonts).on_click(move |_, window, cx| {
                on_in(TimelineEvent::ZoomIn, window, cx);
            }),
        )
        .child(
            zoom_chip("timeline-zoom-fit", "Fit", theme, fonts).on_click(move |_, window, cx| {
                on_fit(TimelineEvent::ZoomFit, window, cx);
            }),
        );

    let selected_info = state.layers.iter().find(|l| l.selected).map(|l| {
        format!(
            "{} ({} - {})",
            l.name,
            format_short_time(l.start_secs),
            format_short_time(l.end_secs)
        )
    });

    div()
        .w_full()
        .h(px(30.0))
        .flex_shrink_0()
        .px(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .w(px((label_w - 10.0).max(80.0)))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg1)
                        .child(layer_summary),
                )
                .children(selected_info.map(|info| {
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.fg_mid)
                        .child(info)
                })),
        )
        .child(right_tools)
}

fn zoom_chip(
    id: &'static str,
    label: &'static str,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(20.0))
        .min_w(px(24.0))
        .px(px(7.0))
        .rounded(px(999.0))
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.glass_top.opacity(0.65))
        .border_1()
        .border_color(theme.metal_rim)
        .font_family(fonts.mono.clone())
        .text_size(px(10.5))
        .text_color(theme.fg_mid)
        .cursor_pointer()
        .hover(|s| s.bg(theme.dock_pill_hover))
        .child(label)
}

#[allow(clippy::too_many_arguments)]
fn render_timeline_ruler<F>(
    state: &AppState,
    label_w: f32,
    track_w: f32,
    view_start: f64,
    view_dur: f64,
    playhead_x: f32,
    decision_span: Option<(f32, f32)>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let step = choose_tick_step(view_dur, track_w);
    let ruler_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let ruler_bounds_click = Arc::clone(&ruler_bounds);

    let mut lane = div()
        .id("timeline-ruler-lane")
        .flex_1()
        .h_full()
        .relative()
        .overflow_hidden()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let t = scrub_time_from_click(ev, &ruler_bounds_click, view_start, view_dur, track_w);
            on_event(TimelineEvent::SeekTo(t), window, cx);
        })
        .child(bounds_tracker(ruler_bounds));

    let first_tick = (view_start / step).ceil() * step;
    let view_end = view_start + view_dur;
    let mut t = first_tick;
    while t <= view_end + 1e-6 {
        let x = (((t - view_start) / view_dur) as f32 * track_w).clamp(0.0, track_w);
        let label = if view_dur < 3.0 {
            format!("{t:.1}s")
        } else {
            format_short_time(t)
        };
        let label_left = if x > track_w - 34.0 {
            (x - 30.0).max(2.0)
        } else {
            x + 4.0
        };

        lane = lane
            .child(
                div()
                    .absolute()
                    .left(px(x))
                    .bottom(px(0.0))
                    .w(px(1.0))
                    .h(px(7.0))
                    .bg(theme.fg2.opacity(0.45)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(label_left))
                    .top(px(5.0))
                    .font_family(fonts.mono.clone())
                    .text_size(px(10.0))
                    .text_color(theme.fg2)
                    .whitespace_nowrap()
                    .child(label),
            );
        t += step;
    }

    // Sea-glass beat-lock diamonds along the ruler
    for beat_t in &state.locked_beats {
        if *beat_t >= view_start && *beat_t <= view_end {
            let bx = (((*beat_t - view_start) / view_dur) as f32 * track_w)
                .clamp(2.0, (track_w - 8.0).max(2.0));
            lane = lane.child(
                div()
                    .absolute()
                    .left(px(bx - 3.0))
                    .bottom(px(2.0))
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded(px(1.5))
                    .bg(theme.ok),
            );
        }
    }

    if let Some((span_left, span_w)) = decision_span {
        lane = lane.child(
            div()
                .absolute()
                .left(px(span_left))
                .bottom(px(0.0))
                .w(px(span_w))
                .h(px(3.0))
                .rounded(px(2.0))
                .bg(theme.needs_orange),
        );
    }

    // Sculpted convex sapphire playhead cap + needle
    let cap_left = (playhead_x - 5.0).clamp(0.0, (track_w - 11.0).max(0.0));
    lane = lane.child(playhead_line(playhead_x, theme)).child(
        div()
            .absolute()
            .left(px(cap_left))
            .top(px(1.0))
            .w(px(11.0))
            .h(px(9.0))
            .rounded(px(4.0))
            .bg(linear_gradient(
                180.0,
                linear_color_stop(theme.accent, 0.0),
                linear_color_stop(theme.sapphire_top, 1.0),
            ))
            .border_1()
            .border_color(theme.sapphire_rim)
            .shadow(glass_shadows(Some(theme.sapphire_glow), false, theme)),
    );

    div()
        .w_full()
        .h(px(26.0))
        .flex_shrink_0()
        .bg(theme.bg0.opacity(0.45))
        .flex()
        .flex_row()
        .items_center()
        .child(
            div()
                .w(px(label_w))
                .h_full()
                .flex_shrink_0()
                .px(px(10.0))
                .flex()
                .items_center()
                .font_family(fonts.mono.clone())
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.accent)
                .child(format_timecode(state.playhead_secs, state.project.fps)),
        )
        .child(lane)
}

/// Renders one `G10` monochrome smoked-glass NLE track row (ZERO squiggly curve lines).
#[allow(clippy::too_many_arguments)]
fn render_g10_layer_row<F>(
    idx: usize,
    layer: &TimelineLayer,
    label_w: f32,
    track_w: f32,
    view_start: f64,
    view_dur: f64,
    playhead_x: f32,
    locked_beats: &[f64],
    theme: &KinoTheme,
    _fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let start_ratio = ((layer.start_secs - view_start) / view_dur).clamp(0.0, 1.0) as f32;
    let end_ratio =
        ((layer.end_secs - view_start) / view_dur).clamp(start_ratio as f64, 1.0) as f32;
    let left_px = start_ratio * track_w;
    let width_px = ((end_ratio - start_ratio) * track_w).max(26.0);

    let clip_el = if layer.kind == LayerKind::Audio {
        render_g10_audio_clip(layer, left_px, width_px, theme)
    } else {
        render_g10_glass_clip(layer, left_px, width_px, theme)
    };

    let lane_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let lane_bounds_click = Arc::clone(&lane_bounds);
    let layer_id = layer.id.clone();

    let mut lane = div()
        .id(SharedString::from(format!("timeline-lane-{idx}")))
        .flex_1()
        .h_full()
        .relative()
        .overflow_hidden()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let t = scrub_time_from_click(ev, &lane_bounds_click, view_start, view_dur, track_w);
            on_event(TimelineEvent::SelectLayer(layer_id.clone()), window, cx);
            on_event(TimelineEvent::SeekTo(t), window, cx);
        })
        .child(bounds_tracker(lane_bounds))
        .child(clip_el);

    // Subtle vertical sea-glass beat-lock ticks across lanes
    let view_end = view_start + view_dur;
    for beat_t in locked_beats {
        if *beat_t >= view_start && *beat_t <= view_end {
            let bx = (((*beat_t - view_start) / view_dur) as f32 * track_w).clamp(0.0, track_w);
            lane = lane.child(
                div()
                    .absolute()
                    .left(px(bx))
                    .top_0()
                    .bottom_0()
                    .w(px(1.0))
                    .bg(theme.ok.opacity(0.22)),
            );
        }
    }

    lane = lane.child(playhead_line(playhead_x, theme));

    let name_fg = if layer.selected {
        theme.fg0
    } else {
        theme.fg1
    };

    div()
        .w_full()
        .h(px(28.0))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .child(
            div()
                .w(px(label_w))
                .h_full()
                .flex_shrink_0()
                .px(px(10.0))
                .flex()
                .items_center()
                .text_size(px(11.5))
                .font_weight(if layer.selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(name_fg)
                .overflow_hidden()
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(layer.name.clone()),
                ),
        )
        .child(lane)
}

/// Calm monochrome smoked-glass clip with trim grip notches and micro keyframe diamonds (ZERO curves).
fn render_g10_glass_clip(
    layer: &TimelineLayer,
    left_px: f32,
    width_px: f32,
    theme: &KinoTheme,
) -> Div {
    let selected = layer.selected;
    let border = if selected {
        theme.sapphire_rim
    } else {
        theme.glass_rim.opacity(0.65)
    };
    let top_col = if selected {
        theme.glass_top
    } else {
        theme.glass_top.opacity(0.74)
    };
    let bot_col = if selected {
        theme.glass_bottom
    } else {
        theme.glass_bottom.opacity(0.78)
    };

    let mut clip = div()
        .absolute()
        .top(px(2.0))
        .left(px(left_px.max(0.0)))
        .w(px(width_px))
        .h(px(24.0))
        .rounded(px(7.0))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(top_col, 0.0),
            linear_color_stop(bot_col, 1.0),
        ))
        .border_1()
        .border_color(border)
        .px(px(8.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .overflow_hidden()
        .when(layer.muted, |el| el.opacity(0.42))
        // Left trim grip notch
        .child(
            div()
                .absolute()
                .left(px(3.0))
                .top(px(6.0))
                .w(px(2.0))
                .h(px(10.0))
                .rounded(px(1.0))
                .bg(if selected {
                    theme.accent
                } else {
                    theme.fg2.opacity(0.55)
                }),
        )
        // Clip title
        .child(
            div()
                .pl(px(4.0))
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if selected { theme.fg0 } else { theme.fg_mid })
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(layer.name.clone()),
        )
        // Right trim grip notch
        .child(
            div()
                .absolute()
                .right(px(3.0))
                .top(px(6.0))
                .w(px(2.0))
                .h(px(10.0))
                .rounded(px(1.0))
                .bg(if selected {
                    theme.accent
                } else {
                    theme.fg2.opacity(0.55)
                }),
        );

    // Subtle micro keyframe diamonds along the bottom edge for motion/title/3D clips (NO curves)
    if width_px >= 90.0
        && matches!(
            layer.kind,
            LayerKind::Text | LayerKind::VectorRig | LayerKind::Scene3D | LayerKind::Shape
        )
    {
        for frac in [0.18_f32, 0.52, 0.84] {
            let kx = (width_px * frac).round();
            clip = clip.child(
                div()
                    .absolute()
                    .left(px(kx))
                    .bottom(px(2.0))
                    .w(px(4.0))
                    .h(px(4.0))
                    .rounded(px(1.0))
                    .bg(if selected {
                        theme.accent.opacity(0.9)
                    } else {
                        theme.fg1.opacity(0.55)
                    }),
            );
        }
    }

    clip
}

/// High-density razor-fine silver hairline audio waveform (`G10`) drawn via GPUI `canvas()`.
fn render_g10_audio_clip(
    layer: &TimelineLayer,
    left_px: f32,
    width_px: f32,
    theme: &KinoTheme,
) -> Div {
    let seed: u64 = layer
        .id
        .bytes()
        .fold(0x9e37_79b9_u64, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u64));
    let stroke_color: Hsla = if layer.selected {
        theme.accent.opacity(0.88)
    } else {
        theme.fg_mid.opacity(0.62)
    };

    div()
        .absolute()
        .top(px(2.0))
        .left(px(left_px.max(0.0)))
        .w(px(width_px))
        .h(px(24.0))
        .rounded(px(7.0))
        .bg(theme.bg0.opacity(0.55))
        .border_1()
        .border_color(if layer.selected {
            theme.sapphire_rim
        } else {
            theme.metal_rim
        })
        .overflow_hidden()
        .when(layer.muted, |el| el.opacity(0.38))
        .child(
            canvas(
                |_bounds, _window, _cx| (),
                move |bounds, (), window, _cx| {
                    let w = f32::from(bounds.size.width).max(8.0);
                    let h = f32::from(bounds.size.height).max(8.0);
                    let mid_y = bounds.origin.y + px(h * 0.5);
                    let step = 2.5_f32;
                    let count = ((w - 8.0) / step).clamp(8.0, 220.0) as usize;
                    let mut pb = PathBuilder::stroke(px(1.0));
                    for i in 0..count {
                        let x = bounds.origin.x + px(4.0 + i as f32 * step);
                        let t = i as f32 / (count.max(1) as f32);
                        // Musical phrasing envelope with natural transients (never chunky uniform bars)
                        let s = (seed.wrapping_add((i as u64).wrapping_mul(2654435761)) >> 16)
                            as f32;
                        let pseudo = ((s * 0.017).sin() * 0.5 + 0.5)
                            * ((t * 19.0).sin().abs() * 0.65 + 0.35);
                        let amp = (pseudo * (h * 0.40)).clamp(1.2, h * 0.42);
                        pb.move_to(point(x, mid_y - px(amp)));
                        pb.line_to(point(x, mid_y + px(amp)));
                    }
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, stroke_color);
                    }
                },
            )
            .size_full(),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_empty_lane_row<F>(
    idx: usize,
    label_w: f32,
    track_w: f32,
    view_start: f64,
    view_dur: f64,
    playhead_x: f32,
    theme: &KinoTheme,
    on_event: F,
) -> Div
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let bounds_slot: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let bounds_click = Arc::clone(&bounds_slot);

    div()
        .w_full()
        .h(px(26.0))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .child(div().w(px(label_w)).h_full().flex_shrink_0())
        .child(
            div()
                .id(SharedString::from(format!("timeline-filler-{idx}")))
                .flex_1()
                .h_full()
                .relative()
                .overflow_hidden()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    let t = scrub_time_from_click(ev, &bounds_click, view_start, view_dur, track_w);
                    on_event(TimelineEvent::SeekTo(t), window, cx);
                })
                .child(bounds_tracker(bounds_slot))
                .child(playhead_line(playhead_x, theme)),
        )
}

// ============================================================================
// Folded compact shot strip mode (when full timeline is collapsed)
// ============================================================================

fn render_shot_strip<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    available_w: f32,
    on_event: F,
) -> AnyElement
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let duration = state.project.duration_secs.max(0.1);
    let inner_w = (available_w - 2.0).max(120.0);
    let playhead_ratio = (state.playhead_secs / duration).clamp(0.0, 1.0) as f32;
    let playhead_x = (playhead_ratio * inner_w).clamp(0.0, (inner_w - 2.0).max(0.0));
    let decision_span = active_decision_span(state, 0.0, duration, inner_w);

    let mut shots_row = div()
        .w_full()
        .h(px(28.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .px(px(2.0))
        .overflow_hidden();

    if state.storyboard.is_empty() {
        shots_row = shots_row.child(
            div()
                .flex_1()
                .h(px(24.0))
                .px(px(10.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .bg(theme.glass_top.opacity(0.65))
                .text_size(px(11.5))
                .text_color(theme.fg_mid)
                .child(state.project.title.clone())
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(10.5))
                        .text_color(theme.fg1)
                        .child(format_short_time(state.project.duration_secs)),
                ),
        );
    } else {
        let total_secs: f64 = state
            .storyboard
            .iter()
            .map(|s| s.duration_secs.max(0.1))
            .sum::<f64>()
            .max(0.1);

        let mut cursor = 0.0_f64;
        for (idx, shot) in state.storyboard.iter().enumerate() {
            let seg_w = ((shot.duration_secs.max(0.1) / total_secs) as f32 * inner_w).max(36.0);
            let bg = if shot.selected {
                theme.glass_top
            } else {
                theme.glass_top.opacity(0.55)
            };
            let fg = if shot.selected {
                theme.fg0
            } else {
                theme.fg_mid
            };
            let shot_start = cursor;
            cursor += shot.duration_secs.max(0.1);
            let on_shot = on_event.clone();

            shots_row = shots_row.child(
                div()
                    .id(SharedString::from(format!("shot-strip-{}", shot.id)))
                    .w(px(seg_w))
                    .h(px(24.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(bg)
                    .border_1()
                    .border_color(if shot.selected {
                        theme.sapphire_rim
                    } else {
                        theme.metal_rim
                    })
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        on_shot(TimelineEvent::SelectShot(idx), window, cx);
                        on_shot(TimelineEvent::SeekTo(shot_start.min(duration)), window, cx);
                    })
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(11.0))
                            .text_color(fg)
                            .child(shot.title.clone()),
                    ),
            );
        }
    }

    let strip_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let strip_bounds_click = Arc::clone(&strip_bounds);

    let stroke_color = theme.fg_mid.opacity(0.5);
    let audio_lane = div()
        .w_full()
        .h(px(16.0))
        .relative()
        .overflow_hidden()
        .child(
            canvas(
                |_bounds, _window, _cx| (),
                move |bounds, (), window, _cx| {
                    let w = f32::from(bounds.size.width).max(16.0);
                    let h = f32::from(bounds.size.height).max(8.0);
                    let mid_y = bounds.origin.y + px(h * 0.5);
                    let step = 3.0_f32;
                    let count = ((w - 8.0) / step).clamp(10.0, 220.0) as usize;
                    let mut pb = PathBuilder::stroke(px(1.0));
                    for i in 0..count {
                        let x = bounds.origin.x + px(4.0 + i as f32 * step);
                        let t = i as f32 / (count.max(1) as f32);
                        let amp = (((t * 23.0).sin().abs() * 0.7 + 0.3) * (h * 0.34))
                            .clamp(1.0, h * 0.38);
                        pb.move_to(point(x, mid_y - px(amp)));
                        pb.line_to(point(x, mid_y + px(amp)));
                    }
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, stroke_color);
                    }
                },
            )
            .size_full(),
        );

    let mut strip = machined_well(theme, 12.0)
        .id("shot-strip-scrub")
        .w_full()
        .py(px(2.0))
        .relative()
        .flex()
        .flex_col()
        .overflow_hidden()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let t = scrub_time_from_click(ev, &strip_bounds_click, 0.0, duration, inner_w);
            on_event(TimelineEvent::SeekTo(t), window, cx);
        })
        .child(bounds_tracker(strip_bounds))
        .child(shots_row)
        .child(audio_lane);

    if let Some((span_left, span_w)) = decision_span {
        strip = strip.child(
            div()
                .absolute()
                .left(px(span_left))
                .top(px(0.0))
                .w(px(span_w))
                .h(px(3.0))
                .bg(theme.needs_orange),
        );
    }

    strip
        .child(playhead_line(playhead_x, theme))
        .into_any_element()
}

fn playhead_line(playhead_x: f32, theme: &KinoTheme) -> Div {
    div()
        .absolute()
        .left(px(playhead_x))
        .top(px(0.0))
        .bottom(px(0.0))
        .w(px(1.5))
        .bg(theme.accent)
}

fn active_decision_span(
    state: &AppState,
    view_start: f64,
    view_dur: f64,
    track_w: f32,
) -> Option<(f32, f32)> {
    let decision = state.decision.as_ref()?;
    let start = decision.span_start_secs?;
    let end = decision.span_end_secs?;
    if end <= start {
        return None;
    }
    let left = (((start - view_start) / view_dur).clamp(0.0, 1.0) as f32) * track_w;
    let right = (((end - view_start) / view_dur).clamp(0.0, 1.0) as f32) * track_w;
    Some((left, (right - left).max(6.0)))
}

fn choose_tick_step(duration: f64, track_w: f32) -> f64 {
    let target_ticks = (track_w / 78.0).clamp(2.0, 12.0) as f64;
    let raw_step = duration / target_ticks;
    const CANDIDATES: [f64; 10] = [0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0];
    CANDIDATES
        .iter()
        .copied()
        .find(|&step| step >= raw_step)
        .unwrap_or(120.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_step_and_decision_span_math() {
        assert_eq!(choose_tick_step(1.0, 600.0), 0.25);
        assert_eq!(choose_tick_step(18.0, 600.0), 5.0);
        assert_eq!(choose_tick_step(120.0, 600.0), 30.0);

        let state = AppState::demo_decision_try();
        let (left, width) = active_decision_span(&state, 0.0, 18.0, 720.0).expect("span present");
        assert!((left - 0.0).abs() < 1e-3);
        assert!((width - 180.0).abs() < 1e-3);

        let (start, dur) = visible_time_window(20.0, 10.0, 2.0);
        assert!((start - 5.0).abs() < 1e-6);
        assert!((dur - 10.0).abs() < 1e-6);
    }
}
