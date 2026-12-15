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
    AnyElement, App, BorderStyle, Bounds, Corners, Div, Edges, FontWeight, Hsla, MouseButton,
    MouseDownEvent, PaintQuad, PathBuilder, Pixels, SharedString, Stateful, Window, canvas, div,
    point, prelude::*, px, size, transparent_black,
};

use crate::components::{
    CrystalTone, OpticalMaterial, lock_clamp_mark, machined_well, optical_drop_shadows,
    optical_surface_backdrop, paint_optical_surface,
};
use crate::state::{AppState, LayerKind, TimelineLayer, format_short_time, format_timecode};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};

/// Interactive events emitted by the TimelineDock and folded ShotStrip.
#[derive(Clone, Debug, PartialEq)]
pub enum TimelineEvent {
    SeekTo(f64),
    ZoomIn,
    ZoomOut,
    ZoomFit,
    PanBy(f64),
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
    let playhead_x = (playhead_ratio * track_w).clamp(1.0, (track_w - 2.0).max(1.0));
    let decision_span = active_decision_span(state, view_start, view_dur, track_w);

    let header = render_timeline_header(state, label_w, zoom, theme, fonts, on_event.clone());
    let ruler = render_timeline_ruler(
        state,
        label_w,
        track_w,
        view_start,
        view_dur,
        playhead_x,
        decision_span,
        zoom,
        theme,
        fonts,
        on_event.clone(),
    );

    let row_h = 32.0_f32;
    let row_gap = 3.0_f32;
    let rows_area_h = (total_h - 30.0 - 28.0 - 4.0).max(72.0);
    let visible_slots = (rows_area_h / (row_h + row_gap)).ceil() as usize;
    let filler_rows = visible_slots.saturating_sub(state.layers.len());

    let mut rows_scroll = div()
        .id("timeline-rows-scroll")
        .size_full()
        .overflow_y_scroll()
        .py(px(2.0))
        .flex()
        .flex_col()
        .gap(px(row_gap));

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

    // Quiet empty track slots fill the entire vertical bed so clicking anywhere seeks cleanly.
    for idx in 0..filler_rows.max(if state.layers.is_empty() { 4 } else { 0 }) {
        rows_scroll = rows_scroll.child(render_empty_lane_row(
            idx,
            label_w,
            track_w,
            view_start,
            view_dur,
            on_event.clone(),
        ));
    }

    // Continuous full-height playhead needle + vertical sea-glass beat-lock guides painted in ONE
    // non-interactive canvas overlay spanning 100% of the track body (never dashed, never cut short).
    let view_end = view_start + view_dur;
    let lock_xs: Vec<f32> = state
        .locked_beats
        .iter()
        .filter(|&&bt| bt >= view_start && bt <= view_end)
        .map(|&bt| (((bt - view_start) / view_dur) as f32 * track_w).clamp(1.0, track_w - 1.0))
        .collect();
    let needle_color = if theme.mode == ThemeMode::Dark {
        hexa(0xffffffdd)
    } else {
        hexa(0x1b5698ee)
    };
    let beat_guide_color = if theme.mode == ThemeMode::Dark {
        hexa(0x52e0b066)
    } else {
        hexa(0x13885c55)
    };
    let divider_color = if theme.mode == ThemeMode::Dark {
        hexa(0xffffff14)
    } else {
        hexa(0x12161f16)
    };

    let overlay_guides = canvas(
        |_bounds, _window, _cx| (),
        move |bounds, (), window, _cx| {
            let top_y = bounds.origin.y;
            let bot_y = bounds.origin.y + bounds.size.height;
            let base_x = bounds.origin.x + px(label_w);

            // Subtle vertical column separator between track labels and clip lanes
            let mut sep = PathBuilder::stroke(px(1.0));
            sep.move_to(point(base_x, top_y));
            sep.line_to(point(base_x, bot_y));
            if let Ok(path) = sep.build() {
                window.paint_path(path, divider_color);
            }

            // Continuous full-height sea-glass beat-lock guides
            if !lock_xs.is_empty() {
                let mut guides = PathBuilder::stroke(px(1.5));
                for &bx in &lock_xs {
                    let x = base_x + px(bx);
                    guides.move_to(point(x, top_y));
                    guides.line_to(point(x, bot_y));
                }
                if let Ok(path) = guides.build() {
                    window.paint_path(path, beat_guide_color);
                }
            }

            // Continuous full-height high-clarity playhead needle
            let mut needle = PathBuilder::stroke(px(1.5));
            let nx = base_x + px(playhead_x);
            needle.move_to(point(nx, top_y));
            needle.line_to(point(nx, bot_y));
            if let Ok(path) = needle.build() {
                window.paint_path(path, needle_color);
            }
        },
    )
    .absolute()
    .inset_0();

    let rows_container = div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .relative()
        .overflow_hidden()
        .child(rows_scroll)
        .child(overlay_guides);

    machined_well(theme, 20.0)
        .w_full()
        .h(px(total_h))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(header)
        .child(ruler)
        .child(rows_container)
        .into_any_element()
}

fn render_timeline_header<F>(
    state: &AppState,
    label_w: f32,
    zoom: f32,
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

    let on_pan_l = on_event.clone();
    let on_pan_r = on_event.clone();
    let on_out = on_event.clone();
    let on_in = on_event.clone();
    let on_fit = on_event.clone();
    let on_seen = on_event;
    let pan_step = (state.project.duration_secs / (zoom.max(1.0) as f64) * 0.35).max(0.25);

    let mut right_tools = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0));

    if state.unread_changes_count > 0 {
        let label = format!("{} new", state.unread_changes_count);
        let mat = OpticalMaterial::AuroFlow(CrystalTone::Sapphire);
        right_tools = right_tools.child(
            div()
                .id("timeline-mark-seen")
                .h(px(22.0))
                .px(px(9.0))
                .rounded(px(999.0))
                .relative()
                .text_color(theme.sapphire_ink)
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .flex()
                .items_center()
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    on_seen(TimelineEvent::MarkSeen, window, cx);
                })
                .child(optical_surface_backdrop(mat, 999.0, theme))
                .child(label),
        );
    }

    if zoom > 1.05 {
        right_tools = right_tools
            .child(
                zoom_chip("timeline-pan-left", "‹", theme, fonts).on_click(move |_, window, cx| {
                    on_pan_l(TimelineEvent::PanBy(-pan_step), window, cx);
                }),
            )
            .child(
                zoom_chip("timeline-pan-right", "›", theme, fonts).on_click(move |_, window, cx| {
                    on_pan_r(TimelineEvent::PanBy(pan_step), window, cx);
                }),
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
        .px(px(12.0))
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
                        .w(px((label_w - 12.0).max(80.0)))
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
    let mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };
    div()
        .id(id)
        .h(px(22.0))
        .min_w(px(24.0))
        .px(px(7.0))
        .rounded(px(999.0))
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .font_family(fonts.mono.clone())
        .text_size(px(10.5))
        .text_color(theme.fg_mid)
        .cursor_pointer()
        .hover(|s| s.opacity(0.88))
        .child(optical_surface_backdrop(mat, 999.0, theme))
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
    zoom: f32,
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

    // Sculpted 58x22 SoftCapLens(Sapphire) playhead timecode pill bounds (computed first so
    // tick labels and beat-lock pills never collide with it!).
    let pill_w = 58.0_f32;
    let pill_left = (playhead_x - pill_w * 0.5).clamp(2.0, (track_w - pill_w - 2.0).max(2.0));
    let pill_right = pill_left + pill_w;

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

    // Pre-compute sea-glass beat-lock pill spans so tick text labels never collide with them!
    let view_end = view_start + view_dur;
    let mut lock_pill_spans: Vec<(f32, f32)> = Vec::new();
    let mut lock_items: Vec<(usize, f64, f32, Option<f32>)> = Vec::new();
    for (bidx, &beat_t) in state.locked_beats.iter().enumerate() {
        if beat_t >= view_start && beat_t <= view_end {
            let bx = (((beat_t - view_start) / view_dur) as f32 * track_w)
                .clamp(4.0, (track_w - 4.0).max(4.0));
            let lock_w = 56.0_f32;
            let lock_left = (bx - lock_w * 0.5).clamp(2.0, (track_w - lock_w - 2.0).max(2.0));
            let lock_right = lock_left + lock_w;
            let hits_playhead = lock_left < pill_right + 4.0 && lock_right > pill_left - 4.0;
            let hits_prev_lock = lock_pill_spans
                .iter()
                .any(|&(l, r)| lock_left < r + 4.0 && lock_right > l - 4.0);
            if !hits_playhead && !hits_prev_lock {
                lock_pill_spans.push((lock_left, lock_right));
                lock_items.push((bidx, beat_t, bx, Some(lock_left)));
            } else {
                lock_items.push((bidx, beat_t, bx, None));
            }
        }
    }

    let first_tick = (view_start / step).ceil() * step;
    let mut t = first_tick;
    while t <= view_end + 1e-6 {
        let x = (((t - view_start) / view_dur) as f32 * track_w).clamp(1.0, track_w - 1.0);
        let label = if view_dur < 3.0 {
            format!("{t:.1}s")
        } else {
            format_short_time(t)
        };
        let label_w_est = 30.0_f32;
        let label_left = if x > track_w - 36.0 {
            (x - label_w_est).max(4.0)
        } else {
            x + 4.0
        };
        let label_right = label_left + label_w_est;
        let overlaps_playhead_pill =
            label_left < pill_right + 5.0 && label_right > pill_left - 5.0;
        let overlaps_lock_pill = lock_pill_spans
            .iter()
            .any(|&(l, r)| label_left < r + 5.0 && label_right > l - 5.0);

        lane = lane.child(
            div()
                .absolute()
                .left(px(x))
                .bottom(px(0.0))
                .w(px(1.0))
                .h(px(6.0))
                .bg(theme.fg2.opacity(0.45)),
        );

        if !overlaps_playhead_pill && !overlaps_lock_pill {
            lane = lane.child(
                div()
                    .absolute()
                    .left(px(label_left))
                    .top(px(7.0))
                    .font_family(fonts.mono.clone())
                    .text_size(px(10.0))
                    .text_color(theme.fg2)
                    .whitespace_nowrap()
                    .child(label),
            );
        }
        t += step;
    }

    // Sea-glass beat-lock pills (`56x20`) or compact diamonds when close to the playhead pill
    let lock_pill_mat = OpticalMaterial::AuroFlow(CrystalTone::SeaGlass);
    for (bidx, beat_t, bx, pill_x_opt) in lock_items {
        if let Some(lock_left) = pill_x_opt {
            lane = lane.child(
                div()
                    .id(("ruler-lock-pill", bidx))
                    .absolute()
                    .left(px(lock_left))
                    .top(px(4.0))
                    .w(px(56.0))
                    .h(px(20.0))
                    .px(px(6.0))
                    .rounded(px(999.0))
                    .shadow(optical_drop_shadows(lock_pill_mat, false, theme))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(4.0))
                    .font_family(fonts.mono.clone())
                    .text_size(px(9.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.lock_ink)
                    .child(optical_surface_backdrop(lock_pill_mat, 999.0, theme))
                    .child(lock_clamp_mark(theme.lock_ink, true))
                    .child(format_short_time(beat_t)),
            );
        } else {
            let lock_col = theme.ok;
            lane = lane.child(
                canvas(
                    |_b, _w, _cx| (),
                    move |bounds, (), window, _cx| {
                        let cx_px = bounds.origin.x + px(bx);
                        let cy_px = bounds.origin.y + px(22.0);
                        let r = px(3.5);
                        let mut pb = PathBuilder::fill();
                        pb.move_to(point(cx_px, cy_px - r));
                        pb.line_to(point(cx_px + r, cy_px));
                        pb.line_to(point(cx_px, cy_px + r));
                        pb.line_to(point(cx_px - r, cy_px));
                        pb.close();
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, lock_col);
                        }
                    },
                )
                .absolute()
                .inset_0(),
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
                .bg(theme.accent),
        );
    }

    // Playhead needle stub inside ruler + sculpted 58x22 SoftCapLens(Sapphire) timecode pill
    let playhead_mat = OpticalMaterial::SoftCapLens { sapphire: true };
    let tc_text = format_timecode(state.playhead_secs, state.project.fps);
    lane = lane
        .child(playhead_line(playhead_x, theme))
        .child(
            div()
                .absolute()
                .left(px(pill_left))
                .top(px(3.0))
                .w(px(pill_w))
                .h(px(22.0))
                .rounded(px(999.0))
                .shadow(optical_drop_shadows(playhead_mat, false, theme))
                .flex()
                .items_center()
                .justify_center()
                .font_family(fonts.mono.clone())
                .text_size(px(10.0))
                .font_weight(FontWeight::BOLD)
                .text_color(hex(0xffffff))
                .whitespace_nowrap()
                .child(optical_surface_backdrop(playhead_mat, 999.0, theme))
                .child(tc_text),
        );

    let left_meta = if zoom > 1.05 {
        format!("{zoom:.1}x")
    } else {
        format!("{} fps", state.project.fps)
    };

    div()
        .w_full()
        .h(px(28.0))
        .flex_shrink_0()
        .bg(if theme.mode == ThemeMode::Dark {
            hexa(0x06080e55)
        } else {
            hexa(0x12161f0a)
        })
        .border_b_1()
        .border_color(if theme.mode == ThemeMode::Dark {
            hexa(0xffffff12)
        } else {
            hexa(0x12161f14)
        })
        .flex()
        .flex_row()
        .items_center()
        .child(
            div()
                .w(px(label_w))
                .h_full()
                .flex_shrink_0()
                .px(px(12.0))
                .flex()
                .items_center()
                .font_family(fonts.mono.clone())
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg2)
                .child(left_meta),
        )
        .child(lane)
}

/// Renders one `G10` monochrome smoked-glass NLE track row (`36px` tall, ZERO squiggly curves).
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
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let start_ratio = ((layer.start_secs - view_start) / view_dur).clamp(0.0, 1.0) as f32;
    let end_ratio =
        ((layer.end_secs - view_start) / view_dur).clamp(start_ratio as f64, 1.0) as f32;
    let left_px = start_ratio * track_w;
    let width_px = ((end_ratio - start_ratio) * track_w).max(28.0);

    let clip_el = if layer.kind == LayerKind::Audio {
        let local_playhead_x = playhead_x - left_px;
        let local_locks: Vec<f32> = locked_beats
            .iter()
            .filter(|&&bt| bt >= view_start && bt <= view_start + view_dur)
            .map(|&bt| (((bt - view_start) / view_dur) as f32 * track_w) - left_px)
            .collect();
        render_g10_audio_clip(layer, left_px, width_px, local_playhead_x, local_locks, theme)
    } else {
        render_g10_glass_clip(layer, left_px, width_px, theme, fonts)
    };

    let lane_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let lane_bounds_click = Arc::clone(&lane_bounds);
    let layer_id = layer.id.clone();

    let lane = div()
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

    let name_fg = if layer.selected {
        theme.fg0
    } else {
        theme.fg1
    };

    div()
        .w_full()
        .h(px(32.0))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .child(
            div()
                .w(px(label_w))
                .h_full()
                .flex_shrink_0()
                .px(px(12.0))
                .flex()
                .items_center()
                .text_size(px(12.0))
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

/// Calm monochrome `LiquidGlass` clip (`h=32, r=9`) with top specular strip, inset trim grip
/// notches, right-aligned muted duration, bright sapphire rim when selected, and real rotated
/// `7x7` diamond keyframe markers drawn via `PathBuilder` (ZERO squiggly curves).
fn render_g10_glass_clip(
    layer: &TimelineLayer,
    left_px: f32,
    width_px: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let selected = layer.selected;
    let theme_copy = *theme;
    let has_keyframes = width_px >= 96.0
        && matches!(
            layer.kind,
            LayerKind::Text | LayerKind::VectorRig | LayerKind::Scene3D | LayerKind::Shape
        );
    let dur_secs = (layer.end_secs - layer.start_secs).max(0.1);
    let dur_label = format!("{dur_secs:.1}s");

    let clip_canvas = canvas(
        |_bounds, _window, _cx| (),
        move |bounds, (), window, _cx| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            if w <= 4.0 || h <= 4.0 {
                return;
            }
            let r = 9.0_f32;
            let corners = Corners::all(px(r));

            // 1. LiquidGlass smoked optical body
            paint_optical_surface(
                bounds,
                r,
                OpticalMaterial::LiquidGlass {
                    sheet: false,
                    over_stage: false,
                },
                false,
                &theme_copy,
                window,
            );

            // 2. Crisp 1.5px top specular edge strip
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(
                    point(bounds.origin.x + px(4.0), bounds.origin.y + px(0.5)),
                    size(px((w - 8.0).max(2.0)), px(1.5)),
                ),
                corner_radii: Corners::all(px(1.0)),
                background: if theme_copy.mode == ThemeMode::Dark {
                    hexa(0xffffff40)
                } else {
                    hexa(0xffffffcc)
                }
                .into(),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });

            // 3. Bright sapphire outer rim when selected
            if selected {
                window.paint_quad(PaintQuad {
                    bounds,
                    corner_radii: corners,
                    background: transparent_black().into(),
                    border_widths: Edges::all(px(1.5)),
                    border_color: if theme_copy.mode == ThemeMode::Dark {
                        hexa(0x84ccffcc)
                    } else {
                        theme_copy.sapphire_rim
                    },
                    border_style: BorderStyle::Solid,
                });
            }

            // 4. Inset left/right 1.5x12 trim grip notches (5px from edges)
            let grip_col = if selected {
                theme_copy.accent
            } else if theme_copy.mode == ThemeMode::Dark {
                hexa(0xffffff55)
            } else {
                hexa(0x12161f44)
            };
            let grip_h = 12.0_f32;
            let grip_y = bounds.origin.y + px((h - grip_h) * 0.5);
            for gx in [5.0_f32, (w - 6.5).max(5.0)] {
                window.paint_quad(PaintQuad {
                    bounds: Bounds::new(
                        point(bounds.origin.x + px(gx), grip_y),
                        size(px(1.5), px(grip_h)),
                    ),
                    corner_radii: Corners::all(px(1.0)),
                    background: grip_col.into(),
                    border_widths: Edges::all(px(0.0)),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
            }

            // 5. Real 7x7 rotated diamond keyframe markers along the bottom edge
            if has_keyframes {
                let kf_col = if theme_copy.mode == ThemeMode::Dark {
                    if selected {
                        hex(0xdce6f6)
                    } else {
                        hexa(0xdce6f699)
                    }
                } else if selected {
                    hex(0x1b5698)
                } else {
                    hexa(0x1b569899)
                };
                let cy = bounds.origin.y + px(h - 5.5);
                let rad = px(3.5);
                for frac in [0.20_f32, 0.52, 0.82] {
                    let cx_px = bounds.origin.x + px((w * frac).clamp(16.0, (w - 16.0).max(16.0)));
                    let mut pb = PathBuilder::fill();
                    pb.move_to(point(cx_px, cy - rad));
                    pb.line_to(point(cx_px + rad, cy));
                    pb.line_to(point(cx_px, cy + rad));
                    pb.line_to(point(cx_px - rad, cy));
                    pb.close();
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, kf_col);
                    }
                }
            }
        },
    )
    .absolute()
    .inset_0();

    let mut clip = div()
        .absolute()
        .top(px(1.5))
        .left(px(left_px.max(0.0)))
        .w(px(width_px))
        .h(px(29.0))
        .rounded(px(8.0))
        .pl(px(14.0))
        .pr(px(14.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .overflow_hidden()
        .when(layer.muted, |el| el.opacity(0.42))
        .child(clip_canvas)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(11.5))
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if selected { theme.fg0 } else { theme.fg_mid })
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(layer.name.clone()),
        );

    if width_px >= 120.0 {
        clip = clip.child(
            div()
                .flex_shrink_0()
                .font_family(fonts.mono.clone())
                .text_size(px(10.0))
                .text_color(theme.fg2)
                .whitespace_nowrap()
                .child(dur_label),
        );
    }

    clip
}

/// High-density razor-fine vertical hairline audio waveform (`G10`) colored by played, unplayed,
/// and locked-beat peaks on a subtle baseline.
fn render_g10_audio_clip(
    layer: &TimelineLayer,
    left_px: f32,
    width_px: f32,
    local_playhead_x: f32,
    local_lock_xs: Vec<f32>,
    theme: &KinoTheme,
) -> Div {
    let seed: u64 = layer
        .id
        .bytes()
        .fold(0x9e37_79b9_u64, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u64));
    let selected = layer.selected;
    let theme_copy = *theme;

    let played_col: Hsla = match theme.mode {
        ThemeMode::Dark => hexa(0xe2eaf6aa),
        ThemeMode::Light => hexa(0x1e2a3daa),
    };
    let unplayed_col: Hsla = match theme.mode {
        ThemeMode::Dark => hexa(0x6b788e55),
        ThemeMode::Light => hexa(0x6b788e66),
    };
    let locked_peak_col: Hsla = match theme.mode {
        ThemeMode::Dark => hexa(0x58e4b5dd),
        ThemeMode::Light => hexa(0x13885cdd),
    };
    let baseline_col: Hsla = match theme.mode {
        ThemeMode::Dark => hexa(0xffffff14),
        ThemeMode::Light => hexa(0x12161f16),
    };

    div()
        .absolute()
        .top(px(1.5))
        .left(px(left_px.max(0.0)))
        .w(px(width_px))
        .h(px(29.0))
        .rounded(px(8.0))
        .overflow_hidden()
        .when(layer.muted, |el| el.opacity(0.38))
        .child(
            canvas(
                |_bounds, _window, _cx| (),
                move |bounds, (), window, _cx| {
                    let w = f32::from(bounds.size.width).max(8.0);
                    let h = f32::from(bounds.size.height).max(8.0);

                    // Smoked glass backing
                    paint_optical_surface(
                        bounds,
                        9.0,
                        OpticalMaterial::LiquidGlass {
                            sheet: false,
                            over_stage: false,
                        },
                        false,
                        &theme_copy,
                        window,
                    );

                    if selected {
                        window.paint_quad(PaintQuad {
                            bounds,
                            corner_radii: Corners::all(px(9.0)),
                            background: transparent_black().into(),
                            border_widths: Edges::all(px(1.5)),
                            border_color: theme_copy.sapphire_rim,
                            border_style: BorderStyle::Solid,
                        });
                    }

                    let mid_y = bounds.origin.y + px(h * 0.5);

                    // Subtle center baseline
                    let mut base_pb = PathBuilder::stroke(px(1.0));
                    base_pb.move_to(point(bounds.origin.x + px(4.0), mid_y));
                    base_pb.line_to(point(bounds.origin.x + px(w - 4.0), mid_y));
                    if let Ok(path) = base_pb.build() {
                        window.paint_path(path, baseline_col);
                    }

                    // Three-pass razor-fine 1.8px hairlines: played, unplayed, locked-beat peaks
                    let step = 3.0_f32;
                    let count = ((w - 10.0) / step).clamp(8.0, 260.0) as usize;
                    let mut pb_played = PathBuilder::stroke(px(1.8));
                    let mut pb_unplayed = PathBuilder::stroke(px(1.8));
                    let mut pb_locked = PathBuilder::stroke(px(1.8));
                    let mut has_played = false;
                    let mut has_unplayed = false;
                    let mut has_locked = false;

                    for i in 0..count {
                        let local_x = 5.0 + i as f32 * step;
                        let x = bounds.origin.x + px(local_x);
                        let t = i as f32 / (count.max(1) as f32);
                        let s = (seed.wrapping_add((i as u64).wrapping_mul(2654435761)) >> 16)
                            as f32;
                        let pseudo = ((s * 0.017).sin() * 0.5 + 0.5)
                            * ((t * 19.0).sin().abs() * 0.65 + 0.35);
                        let near_lock = local_lock_xs.iter().any(|&lx| (lx - local_x).abs() <= 6.0);
                        let amp = if near_lock {
                            ((pseudo * 1.25).min(1.0) * (h * 0.42)).clamp(3.0, h * 0.44)
                        } else {
                            (pseudo * (h * 0.38)).clamp(1.5, h * 0.40)
                        };

                        if near_lock {
                            pb_locked.move_to(point(x, mid_y - px(amp)));
                            pb_locked.line_to(point(x, mid_y + px(amp)));
                            has_locked = true;
                        } else if local_x <= local_playhead_x {
                            pb_played.move_to(point(x, mid_y - px(amp)));
                            pb_played.line_to(point(x, mid_y + px(amp)));
                            has_played = true;
                        } else {
                            pb_unplayed.move_to(point(x, mid_y - px(amp)));
                            pb_unplayed.line_to(point(x, mid_y + px(amp)));
                            has_unplayed = true;
                        }
                    }

                    if has_unplayed && let Ok(path) = pb_unplayed.build() {
                        window.paint_path(path, unplayed_col);
                    }
                    if has_played && let Ok(path) = pb_played.build() {
                        window.paint_path(path, played_col);
                    }
                    if has_locked && let Ok(path) = pb_locked.build() {
                        window.paint_path(path, locked_peak_col);
                    }
                },
            )
            .size_full(),
        )
}

fn render_empty_lane_row<F>(
    idx: usize,
    label_w: f32,
    track_w: f32,
    view_start: f64,
    view_dur: f64,
    on_event: F,
) -> Div
where
    F: Fn(TimelineEvent, &mut Window, &mut App) + Clone + 'static,
{
    let bounds_slot: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let bounds_click = Arc::clone(&bounds_slot);

    div()
        .w_full()
        .h(px(32.0))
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
                .child(bounds_tracker(bounds_slot)),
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
        .gap(px(3.0))
        .px(px(3.0))
        .overflow_hidden();

    let clip_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };

    if state.storyboard.is_empty() {
        let empty_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
        let empty_bounds_click = Arc::clone(&empty_bounds);
        let on_empty = on_event.clone();
        shots_row = shots_row.child(
            div()
                .id("shot-strip-empty-row")
                .flex_1()
                .h(px(24.0))
                .px(px(10.0))
                .rounded(px(7.0))
                .relative()
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .text_size(px(11.5))
                .text_color(theme.fg_mid)
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    let t = scrub_time_from_click(ev, &empty_bounds_click, 0.0, duration, inner_w);
                    on_empty(TimelineEvent::SeekTo(t), window, cx);
                })
                .child(bounds_tracker(empty_bounds))
                .child(optical_surface_backdrop(clip_mat, 7.0, theme))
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
                    .rounded(px(7.0))
                    .relative()
                    .when(shot.selected, |el| el.border_1().border_color(theme.sapphire_rim))
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        on_shot(TimelineEvent::SelectShot(idx), window, cx);
                        on_shot(TimelineEvent::SeekTo(shot_start.min(duration)), window, cx);
                    })
                    .child(optical_surface_backdrop(clip_mat, 7.0, theme))
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(11.0))
                            .font_weight(if shot.selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(fg)
                            .child(shot.title.clone()),
                    ),
            );
        }
    }

    // Scrubbing lives on the audio waveform lane only (NOT the parent of shot buttons) so
    // clicking a shot cleanly jumps once to `shot_start` with zero double-jump.
    let audio_bounds: Arc<Mutex<Option<Bounds<Pixels>>>> = Arc::new(Mutex::new(None));
    let audio_bounds_click = Arc::clone(&audio_bounds);

    let played_col = match theme.mode {
        ThemeMode::Dark => hexa(0xe2eaf6aa),
        ThemeMode::Light => hexa(0x1e2a3daa),
    };
    let unplayed_col = match theme.mode {
        ThemeMode::Dark => hexa(0x6b788e55),
        ThemeMode::Light => hexa(0x6b788e66),
    };
    let audio_lane = div()
        .id("shot-strip-audio-scrub")
        .w_full()
        .h(px(18.0))
        .relative()
        .overflow_hidden()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            let t = scrub_time_from_click(ev, &audio_bounds_click, 0.0, duration, inner_w);
            on_event(TimelineEvent::SeekTo(t), window, cx);
        })
        .child(bounds_tracker(audio_bounds))
        .child(
            canvas(
                |_bounds, _window, _cx| (),
                move |bounds, (), window, _cx| {
                    let w = f32::from(bounds.size.width).max(16.0);
                    let h = f32::from(bounds.size.height).max(8.0);
                    let mid_y = bounds.origin.y + px(h * 0.5);
                    let step = 3.0_f32;
                    let count = ((w - 8.0) / step).clamp(10.0, 240.0) as usize;
                    let mut pb_played = PathBuilder::stroke(px(1.5));
                    let mut pb_unplayed = PathBuilder::stroke(px(1.5));
                    let mut has_p = false;
                    let mut has_u = false;
                    for i in 0..count {
                        let lx = 4.0 + i as f32 * step;
                        let x = bounds.origin.x + px(lx);
                        let t = i as f32 / (count.max(1) as f32);
                        let amp = (((t * 23.0).sin().abs() * 0.7 + 0.3) * (h * 0.34))
                            .clamp(1.2, h * 0.38);
                        if lx <= playhead_x {
                            pb_played.move_to(point(x, mid_y - px(amp)));
                            pb_played.line_to(point(x, mid_y + px(amp)));
                            has_p = true;
                        } else {
                            pb_unplayed.move_to(point(x, mid_y - px(amp)));
                            pb_unplayed.line_to(point(x, mid_y + px(amp)));
                            has_u = true;
                        }
                    }
                    if has_u && let Ok(path) = pb_unplayed.build() {
                        window.paint_path(path, unplayed_col);
                    }
                    if has_p && let Ok(path) = pb_played.build() {
                        window.paint_path(path, played_col);
                    }
                },
            )
            .size_full(),
        );

    let mut strip = machined_well(theme, 14.0)
        .w_full()
        .py(px(2.0))
        .relative()
        .flex()
        .flex_col()
        .overflow_hidden()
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
                .bg(theme.accent),
        );
    }

    strip
        .child(playhead_line(playhead_x, theme))
        .into_any_element()
}

fn playhead_line(playhead_x: f32, theme: &KinoTheme) -> Div {
    let needle = if theme.mode == ThemeMode::Dark {
        hexa(0xffffffdd)
    } else {
        hexa(0x1b5698ee)
    };
    div()
        .absolute()
        .left(px(playhead_x))
        .top(px(0.0))
        .bottom(px(0.0))
        .w(px(1.5))
        .bg(needle)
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
