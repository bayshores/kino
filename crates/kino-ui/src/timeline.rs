//! Expanded `18px` TimelineDock and folded compact ShotStrip locked to the video frame edges.
//!
//! Enforces kino's Screening timeline geometry:
//! - One crisp `1px solid theme.line` hairline outer frame around the open timeline.
//! - One continuous `1px solid theme.line` vertical hairline between layer names and tracks.
//! - Exact `TIMELINE_ROW_H` (`18px`) rows filled cleanly to the bottom border.
//! - Yellow span highlight whenever a Decision or Try targets a time range.

use std::sync::{Arc, Mutex};

use gpui::{
    AnyElement, App, Bounds, Div, FontWeight, MouseButton, MouseDownEvent, Pixels, SharedString,
    Stateful, Window, canvas, div, prelude::*, px,
};

use crate::components::{timeline_bar, timeline_row_shell};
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

/// Renders the expanded `18px` timeline when `state.timeline_open` is true,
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

/// Renders the expanded timeline or folded shot strip with interactive scrubbing and zoom controls.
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
        Geometry::timeline_label_w_for_width(window_w).min((available_w * 0.34).max(108.0));
    let track_w = (available_w - label_w - 3.0).max(120.0);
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

    let rows_area_h =
        (total_h - Geometry::TIMELINE_HEADER_H - Geometry::TIMELINE_RULER_H - 2.0).max(36.0);
    let visible_slots = (rows_area_h / Geometry::TIMELINE_ROW_H).ceil() as usize;
    let filler_rows = visible_slots.saturating_sub(state.layers.len());

    let mut rows_scroll = div()
        .id("timeline-rows-scroll")
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scroll()
        .bg(theme.well)
        .flex()
        .flex_col();

    for (idx, layer) in state.layers.iter().enumerate() {
        rows_scroll = rows_scroll.child(render_layer_row(
            idx,
            layer,
            label_w,
            track_w,
            view_start,
            view_dur,
            playhead_x,
            theme,
            fonts,
            on_event.clone(),
        ));
    }

    // Fill remaining room with 18px empty lanes so the vertical column hairline reaches the bottom.
    for idx in 0..filler_rows {
        rows_scroll = rows_scroll.child(render_empty_filler_row(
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

    let tail_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let tail_bounds_click = Arc::clone(&tail_bounds);
    let on_tail_scrub = on_event;
    rows_scroll = rows_scroll.child(
        div()
            .flex_1()
            .w_full()
            .flex()
            .flex_row()
            .child(
                div()
                    .w(px(label_w))
                    .h_full()
                    .flex_shrink_0()
                    .bg(theme.well)
                    .border_r_1()
                    .border_color(theme.line),
            )
            .child(
                div()
                    .id("timeline-tail-lane")
                    .flex_1()
                    .h_full()
                    .relative()
                    .bg(theme.well)
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                        let t = scrub_time_from_click(
                            ev,
                            &tail_bounds_click,
                            view_start,
                            view_dur,
                            track_w,
                        );
                        on_tail_scrub(TimelineEvent::SeekTo(t), window, cx);
                    })
                    .child(bounds_tracker(tail_bounds))
                    .child(playhead_line(playhead_x, theme)),
            ),
    );

    div()
        .w_full()
        .h(px(total_h))
        .flex_shrink_0()
        .rounded(px(Geometry::RADIUS_CARD))
        .bg(theme.well)
        .border_1()
        .border_color(theme.line)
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
        0 => "Layers".to_string(),
        1 => "1 layer".to_string(),
        n => format!("{n} layers"),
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
        let label = format!("{} new since you looked", state.unread_changes_count);
        right_tools = right_tools.child(
            div()
                .id("timeline-mark-seen")
                .h(px(18.0))
                .px(px(8.0))
                .rounded(px(Geometry::RADIUS_PILL))
                .bg(theme.yellow)
                .text_color(theme.on_yellow)
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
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
        .h(px(Geometry::TIMELINE_HEADER_H))
        .flex_shrink_0()
        .bg(theme.well)
        .border_b_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_row()
        .items_center()
        .child(
            div()
                .w(px(label_w))
                .h_full()
                .flex_shrink_0()
                .px(px(8.0))
                .flex()
                .items_center()
                .border_r_1()
                .border_color(theme.line)
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(theme.fg1)
                .child(layer_summary),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .px(px(8.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .font_family(fonts.mono.clone())
                                .text_size(px(Geometry::TEXT_MONO_CHIP))
                                .text_color(theme.fg2)
                                .child(format_short_time(state.project.duration_secs)),
                        )
                        .children(selected_info.map(|info| {
                            div()
                                .font_family(fonts.mono.clone())
                                .text_size(px(Geometry::TEXT_MONO_CHIP))
                                .text_color(theme.fg1)
                                .child(info)
                        })),
                )
                .child(right_tools),
        )
}

fn zoom_chip(
    id: &'static str,
    label: &'static str,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(18.0))
        .min_w(px(22.0))
        .px(px(6.0))
        .rounded(px(7.0))
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.dock_pill_bg)
        .border_1()
        .border_color(theme.line_soft)
        .font_family(fonts.mono.clone())
        .text_size(px(Geometry::TEXT_MONO_CHIP))
        .text_color(theme.fg_mid)
        .cursor_pointer()
        .hover(|s| s.bg(theme.dock_pill_active))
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
        .bg(theme.bg0)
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
                    .h(px(10.0))
                    .bg(theme.line),
            )
            .child(
                div()
                    .absolute()
                    .left(px(label_left))
                    .top(px(6.0))
                    .font_family(fonts.mono.clone())
                    .text_size(px(Geometry::TEXT_MONO_CHIP))
                    .text_color(theme.fg1)
                    .whitespace_nowrap()
                    .child(label),
            );
        t += step;
    }

    if let Some((span_left, span_w)) = decision_span {
        lane = lane.child(
            div()
                .absolute()
                .left(px(span_left))
                .bottom(px(0.0))
                .w(px(span_w))
                .h(px(Geometry::SHOT_STRIP_AGENT_LINE_H))
                .bg(theme.yellow),
        );
    }

    let cap_left = (playhead_x - 3.5).clamp(0.0, (track_w - 9.0).max(0.0));
    lane = lane.child(playhead_line(playhead_x, theme)).child(
        div()
            .absolute()
            .left(px(cap_left))
            .top(px(0.0))
            .w(px(9.0))
            .h(px(7.0))
            .rounded(px(3.0))
            .bg(theme.accent),
    );

    div()
        .w_full()
        .h(px(Geometry::TIMELINE_RULER_H))
        .flex_shrink_0()
        .border_b_1()
        .border_color(theme.line)
        .flex()
        .flex_row()
        .items_center()
        .child(
            div()
                .w(px(label_w))
                .h_full()
                .flex_shrink_0()
                .px(px(8.0))
                .flex()
                .items_center()
                .bg(theme.well)
                .border_r_1()
                .border_color(theme.line)
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg0)
                .child(format_timecode(state.playhead_secs, state.project.fps)),
        )
        .child(lane)
}

#[allow(clippy::too_many_arguments)]
fn render_layer_row<F>(
    idx: usize,
    layer: &TimelineLayer,
    label_w: f32,
    track_w: f32,
    view_start: f64,
    view_dur: f64,
    playhead_x: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let start_ratio = ((layer.start_secs - view_start) / view_dur).clamp(0.0, 1.0) as f32;
    let end_ratio = ((layer.end_secs - view_start) / view_dur).clamp(start_ratio as f64, 1.0) as f32;
    let left_px = start_ratio * track_w;
    let width_px = ((end_ratio - start_ratio) * track_w).max(6.0);

    let mut bar = timeline_bar(
        left_px,
        width_px,
        layer.selected,
        layer.active_agent_index,
        theme,
    );
    if layer.muted {
        bar = bar.opacity(0.45);
    }

    let lane_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let lane_bounds_click = Arc::clone(&lane_bounds);
    let layer_id = layer.id.clone();

    let lane_overlay = div()
        .id(SharedString::from(format!("timeline-lane-{idx}")))
        .size_full()
        .relative()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let t = scrub_time_from_click(ev, &lane_bounds_click, view_start, view_dur, track_w);
            on_event(TimelineEvent::SelectLayer(layer_id.clone()), window, cx);
            on_event(TimelineEvent::SeekTo(t), window, cx);
        })
        .child(bounds_tracker(lane_bounds))
        .child(bar)
        .child(playhead_line(playhead_x, theme));

    timeline_row_shell(
        layer.name.clone(),
        label_w,
        layer.selected,
        lane_overlay,
        theme,
        fonts,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_empty_filler_row<F>(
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
        .h(px(Geometry::TIMELINE_ROW_H))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .border_b_1()
        .border_color(theme.line_soft)
        .child(
            div()
                .w(px(label_w))
                .h_full()
                .flex_shrink_0()
                .bg(theme.well)
                .border_r_1()
                .border_color(theme.line),
        )
        .child(
            div()
                .id(SharedString::from(format!("timeline-filler-{idx}")))
                .flex_1()
                .h_full()
                .relative()
                .bg(theme.well)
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
        .overflow_hidden();

    if state.storyboard.is_empty() {
        shots_row = shots_row.child(
            div()
                .flex_1()
                .h_full()
                .px(px(8.0))
                .flex()
                .items_center()
                .justify_between()
                .bg(theme.bg1)
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(theme.fg1)
                .child(state.project.title.clone())
                .child(format_short_time(state.project.duration_secs)),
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
            let seg_w = ((shot.duration_secs.max(0.1) / total_secs) as f32 * inner_w).max(32.0);
            let bg = if shot.selected { theme.bg2 } else { theme.bg1 };
            let fg = if shot.selected {
                theme.fg0
            } else {
                theme.fg_mid
            };
            let shot_start = cursor;
            cursor += shot.duration_secs.max(0.1);
            let on_shot = on_event.clone();

            let mut seg = div()
                .id(SharedString::from(format!("shot-strip-{}", shot.id)))
                .w(px(seg_w))
                .h_full()
                .px(px(8.0))
                .bg(bg)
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
                        .font_family(fonts.mono.clone())
                        .text_size(px(Geometry::TEXT_MONO_CHIP))
                        .text_color(fg)
                        .child(shot.title.clone()),
                );

            if idx > 0 {
                seg = seg.border_l_1().border_color(theme.line);
            }
            shots_row = shots_row.child(seg);
        }
    }

    let audio_layers: Vec<&TimelineLayer> = state
        .layers
        .iter()
        .filter(|l| l.kind == LayerKind::Audio && !l.muted)
        .collect();

    let mut audio_lane = div()
        .w_full()
        .mt(px(Geometry::SHOT_STRIP_AUDIO_TOP))
        .h(px(Geometry::SHOT_STRIP_AUDIO_H))
        .relative()
        .bg(theme.bg0)
        .border_t_1()
        .border_color(theme.line_soft)
        .overflow_hidden();

    if audio_layers.is_empty() {
        audio_lane = audio_lane.child(
            div()
                .absolute()
                .left(px(6.0))
                .right(px(6.0))
                .top(px((Geometry::SHOT_STRIP_AUDIO_H * 0.5).floor()))
                .h(px(1.0))
                .bg(theme.line_soft),
        );
    } else {
        for layer in audio_layers {
            let start_frac = (layer.start_secs / duration).clamp(0.0, 1.0) as f32;
            let end_frac = (layer.end_secs / duration).clamp(start_frac as f64, 1.0) as f32;
            let left_px = (start_frac * inner_w).round();
            let bar_w = ((end_frac - start_frac) * inner_w).max(6.0).round();
            audio_lane = audio_lane.child(
                div()
                    .absolute()
                    .left(px(left_px))
                    .top(px(3.0))
                    .w(px(bar_w))
                    .h(px((Geometry::SHOT_STRIP_AUDIO_H - 6.0).max(4.0)))
                    .rounded(px(2.0))
                    .bg(theme.bar_active),
            );
        }
    }

    let strip_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let strip_bounds_click = Arc::clone(&strip_bounds);

    let mut strip = div()
        .id("shot-strip-scrub")
        .w_full()
        .relative()
        .rounded(px(Geometry::RADIUS_CARD))
        .bg(theme.well)
        .border_1()
        .border_color(theme.line)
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
                .h(px(Geometry::SHOT_STRIP_AGENT_LINE_H))
                .bg(theme.yellow),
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
        .w(px(2.0))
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
