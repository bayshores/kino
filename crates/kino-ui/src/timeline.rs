//! Expanded `18px` TimelineDock and folded compact ShotStrip locked to the video frame edges.
//!
//! Enforces kino's Screening timeline geometry:
//! - One crisp `1px solid theme.line` hairline outer frame around the open timeline.
//! - One continuous `1px solid theme.line` vertical hairline between layer names and tracks.
//! - Exact `TIMELINE_ROW_H` (`18px`) rows filled cleanly to the bottom border.
//! - Yellow span highlight whenever a Decision or Try targets a time range.

use gpui::{AnyElement, Div, FontWeight, SharedString, Stateful, div, prelude::*, px};

use crate::components::{timeline_bar, timeline_row_shell};
use crate::state::{AppState, LayerKind, TimelineLayer, format_short_time, format_timecode};
use crate::theme::{BundledFonts, Geometry, KinoTheme};

/// Renders the expanded `18px` timeline when `state.timeline_open` is true,
/// or the compact folded shot strip otherwise.
pub fn render_timeline(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    available_w: f32,
    window_w: f32,
    window_h: f32,
) -> AnyElement {
    if state.timeline_open {
        render_open_timeline(state, theme, fonts, available_w, window_w, window_h)
    } else {
        render_shot_strip(state, theme, fonts, available_w)
    }
}

fn render_open_timeline(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    available_w: f32,
    window_w: f32,
    window_h: f32,
) -> AnyElement {
    let total_h = Geometry::timeline_height_for_window(window_h);
    let duration = state.project.duration_secs.max(0.1);
    let label_w =
        Geometry::timeline_label_w_for_width(window_w).min((available_w * 0.34).max(108.0));
    let track_w = (available_w - label_w - 3.0).max(120.0);
    let playhead_ratio = (state.playhead_secs / duration).clamp(0.0, 1.0) as f32;
    let playhead_x = (playhead_ratio * track_w).clamp(0.0, (track_w - 2.0).max(0.0));
    let decision_span = active_decision_span(state, duration, track_w);

    let header = render_timeline_header(state, label_w, theme, fonts);
    let ruler = render_timeline_ruler(
        state,
        label_w,
        track_w,
        duration,
        playhead_x,
        decision_span,
        theme,
        fonts,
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

    for layer in &state.layers {
        rows_scroll = rows_scroll.child(render_layer_row(
            layer, label_w, track_w, duration, playhead_x, theme, fonts,
        ));
    }

    // Fill remaining room with 18px empty lanes so the vertical column hairline reaches the bottom.
    for _ in 0..filler_rows {
        rows_scroll = rows_scroll.child(render_empty_filler_row(label_w, playhead_x, theme));
    }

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
                    .flex_1()
                    .h_full()
                    .relative()
                    .bg(theme.well)
                    .overflow_hidden()
                    .child(playhead_line(playhead_x, theme)),
            ),
    );

    div()
        .w_full()
        .h(px(total_h))
        .flex_shrink_0()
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

fn render_timeline_header(
    state: &AppState,
    label_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let layer_summary = match state.layers.len() {
        0 => "Layers".to_string(),
        1 => "1 layer".to_string(),
        n => format!("{n} layers"),
    };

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
                        .font_family(fonts.mono.clone())
                        .text_size(px(Geometry::TEXT_MONO_CHIP))
                        .text_color(theme.fg2)
                        .child(format_short_time(state.project.duration_secs)),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .child(zoom_chip("timeline-zoom-out", "-", theme, fonts))
                        .child(zoom_chip("timeline-zoom-in", "+", theme, fonts))
                        .child(zoom_chip("timeline-zoom-fit", "Fit", theme, fonts)),
                ),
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
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.bg1)
        .border_1()
        .border_color(theme.line_soft)
        .font_family(fonts.mono.clone())
        .text_size(px(Geometry::TEXT_MONO_CHIP))
        .text_color(theme.fg_mid)
        .cursor_pointer()
        .hover(|s| s.bg(theme.bg2))
        .child(label)
}

#[allow(clippy::too_many_arguments)]
fn render_timeline_ruler(
    state: &AppState,
    label_w: f32,
    track_w: f32,
    duration: f64,
    playhead_x: f32,
    decision_span: Option<(f32, f32)>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let step = choose_tick_step(duration, track_w);
    let mut lane = div()
        .flex_1()
        .h_full()
        .relative()
        .bg(theme.bg0)
        .overflow_hidden();

    let mut t = 0.0;
    while t <= duration + 1e-6 {
        let x = ((t / duration) as f32 * track_w).clamp(0.0, track_w);
        let label = if duration < 3.0 {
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

fn render_layer_row(
    layer: &TimelineLayer,
    label_w: f32,
    track_w: f32,
    duration: f64,
    playhead_x: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let start_ratio = (layer.start_secs / duration).clamp(0.0, 1.0) as f32;
    let end_ratio = (layer.end_secs / duration).clamp(start_ratio as f64, 1.0) as f32;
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

    let lane_overlay = div()
        .size_full()
        .relative()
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

fn render_empty_filler_row(label_w: f32, playhead_x: f32, theme: &KinoTheme) -> Div {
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
                .flex_1()
                .h_full()
                .relative()
                .bg(theme.well)
                .overflow_hidden()
                .child(playhead_line(playhead_x, theme)),
        )
}

// ============================================================================
// Folded compact shot strip mode (when full timeline is collapsed)
// ============================================================================

fn render_shot_strip(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    available_w: f32,
) -> AnyElement {
    let duration = state.project.duration_secs.max(0.1);
    let inner_w = (available_w - 2.0).max(120.0);
    let playhead_ratio = (state.playhead_secs / duration).clamp(0.0, 1.0) as f32;
    let playhead_x = (playhead_ratio * inner_w).clamp(0.0, (inner_w - 2.0).max(0.0));
    let decision_span = active_decision_span(state, duration, inner_w);
    let has_audio = state.layers.iter().any(|l| l.kind == LayerKind::Audio);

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

        for (idx, shot) in state.storyboard.iter().enumerate() {
            let seg_w = ((shot.duration_secs.max(0.1) / total_secs) as f32 * inner_w).max(32.0);
            let bg = if shot.selected { theme.bg2 } else { theme.bg1 };
            let fg = if shot.selected {
                theme.fg0
            } else {
                theme.fg_mid
            };

            let mut seg = div()
                .id(SharedString::from(format!("shot-strip-{}", shot.id)))
                .w(px(seg_w))
                .h_full()
                .px(px(8.0))
                .bg(bg)
                .flex()
                .items_center()
                .overflow_hidden()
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

    let mut audio_lane = div()
        .w_full()
        .mt(px(Geometry::SHOT_STRIP_AUDIO_TOP))
        .h(px(Geometry::SHOT_STRIP_AUDIO_H))
        .bg(theme.bg0)
        .border_t_1()
        .border_color(theme.line_soft)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .px(px(6.0))
        .overflow_hidden();

    let bar_count = ((inner_w / 14.0).floor() as usize).clamp(12, 64);
    for i in 0..bar_count {
        let level = if has_audio {
            let wave = ((i as f32 * 0.65).sin().abs() * 0.7 + 0.25).clamp(0.2, 0.95);
            (wave * (Geometry::SHOT_STRIP_AUDIO_H - 2.0)).max(2.0)
        } else {
            2.0
        };
        audio_lane = audio_lane.child(div().w(px(2.0)).h(px(level)).bg(if has_audio {
            theme.bar_active
        } else {
            theme.line
        }));
    }

    let mut strip = div()
        .w_full()
        .relative()
        .bg(theme.well)
        .border_1()
        .border_color(theme.line)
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

fn active_decision_span(state: &AppState, duration: f64, track_w: f32) -> Option<(f32, f32)> {
    let decision = state.decision.as_ref()?;
    let start = decision.span_start_secs?;
    let end = decision.span_end_secs?;
    if end <= start {
        return None;
    }
    let left = ((start / duration).clamp(0.0, 1.0) as f32) * track_w;
    let right = ((end / duration).clamp(0.0, 1.0) as f32) * track_w;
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
        let (left, width) = active_decision_span(&state, 18.0, 720.0).expect("span present");
        assert!((left - 0.0).abs() < 1e-3);
        assert!((width - 180.0).abs() < 1e-3);
    }
}
