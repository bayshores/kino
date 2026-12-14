//! Full-width Reference Follow view for `StageMode::Reference`.
//!
//! Uses the full useful stage width to present a sound or reference the agent is inspecting:
//! crisp audio waveform bars, peak line, beat markers, plain words, and a worded preview
//! button. Never shows a stock video thumbnail and never crowds content into a side margin.

use gpui::{AnyElement, Div, FontWeight, div, prelude::*, px};

use crate::components::{
    ChipTone, badge_chip, compact_button, hairline_divider, solid_button, yellow_button,
};
use crate::stage::{StageEvent, StageEventHandler};
use crate::state::{AppState, GoYourVideo, ReferencePayload, format_short_time};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode};

/// Renders the full-width Reference Follow view inside `(stage_w, stage_h)`.
pub fn render_reference(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    stage_w: f32,
    stage_h: f32,
    on_event: Option<&StageEventHandler>,
) -> AnyElement {
    let return_cb = on_event.cloned();
    let return_btn = compact_button("ref-return", "Your video", false, theme).on_click(
        move |_ev, window, cx| {
            window.dispatch_action(Box::new(GoYourVideo), cx);
            if let Some(handler) = &return_cb {
                handler(StageEvent::ReturnToYourVideo);
            }
        },
    );

    let Some(reference) = &state.reference else {
        return div()
            .w(px(stage_w))
            .h(px(stage_h))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(return_btn)
                    .child(
                        div()
                            .text_size(px(Geometry::TEXT_BODY))
                            .text_color(theme.fg_mid)
                            .child("Agent is checking a reference..."),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .rounded(px(Geometry::RADIUS_CARD))
                    .bg(theme.well)
                    .border_1()
                    .border_color(theme.line)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .font_family(fonts.display.clone())
                            .text_size(px(Geometry::TEXT_CHOICE_TITLE))
                            .text_color(theme.fg1)
                            .child("Waiting for reference details."),
                    ),
            )
            .into_any_element();
    };

    let status_phrase = if reference.waveform_peaks.is_empty() {
        "Agent is checking..."
    } else {
        "Agent is listening to..."
    };

    let header = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(return_btn)
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_BODY))
                        .text_color(theme.fg_mid)
                        .child(status_phrase),
                ),
        )
        .child(badge_chip(
            reference.source_label.clone(),
            ChipTone::Neutral,
            theme,
            fonts,
        ));

    let waveform_w = (stage_w - 40.0).max(200.0);
    let waveform_h = (stage_h - 210.0).clamp(110.0, 220.0);

    let play_cb = on_event.cloned();
    let play_label = if reference.playing {
        "Pause preview"
    } else {
        "Play preview"
    };
    let preview_btn = if reference.playing {
        yellow_button("ref-play-preview", play_label, false, theme)
    } else {
        solid_button("ref-play-preview", play_label, false, theme)
    }
    .on_click(move |_ev, _window, _cx| {
        if let Some(handler) = &play_cb {
            handler(StageEvent::ToggleReferencePreview);
        }
    });

    let mut meta_chips = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(Geometry::GAP))
        .child(badge_chip(
            format_short_time(reference.duration_secs),
            ChipTone::Neutral,
            theme,
            fonts,
        ));

    if !reference.tempo_label.trim().is_empty() {
        meta_chips = meta_chips.child(badge_chip(
            reference.tempo_label.clone(),
            ChipTone::Neutral,
            theme,
            fonts,
        ));
    }
    if !reference.mood_label.trim().is_empty() {
        meta_chips = meta_chips.child(badge_chip(
            reference.mood_label.clone(),
            ChipTone::Neutral,
            theme,
            fonts,
        ));
    }

    let hero_card = div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .rounded(px(Geometry::RADIUS_CARD))
        .bg(theme.well)
        .border_1()
        .border_color(theme.line)
        .p(px(20.0))
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(14.0))
        .overflow_hidden()
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(Geometry::TEXT_SECTION))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.fg0)
                        .child(reference.title.clone()),
                )
                .child(meta_chips),
        )
        .child(render_waveform_panel(
            reference,
            waveform_w,
            waveform_h,
            theme,
            fonts,
        ))
        .child(hairline_divider(false, true, theme))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(16.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(Geometry::TEXT_BODY))
                        .text_color(theme.fg_mid)
                        .child(reference.reason.clone()),
                )
                .child(preview_btn),
        );

    div()
        .w(px(stage_w))
        .h(px(stage_h))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .overflow_hidden()
        .child(header)
        .child(hero_card)
        .into_any_element()
}

fn render_waveform_panel(
    reference: &ReferencePayload,
    width: f32,
    height: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let duration = reference.duration_secs.max(0.1);
    let playhead_frac = (reference.playhead_secs / duration).clamp(0.0, 1.0) as f32;

    // Resample peak data to fill the full useful width cleanly with equal 3px gaps.
    let bar_pitch = 9.0;
    let bar_count = ((width / bar_pitch).floor() as usize).clamp(24, 96);
    let samples = resample_peaks(&reference.waveform_peaks, bar_count);
    let peak_level = samples.iter().copied().fold(0.0_f32, f32::max).clamp(0.2, 1.0);
    let peak_y = ((1.0 - peak_level) * 0.5 * height).max(6.0);

    let played_color = match theme.mode {
        ThemeMode::Dark => theme.yellow,
        ThemeMode::Light => theme.fg0,
    };
    let unplayed_color = theme.bar;
    let playhead_color = theme.yellow;
    let beat_color = match theme.mode {
        ThemeMode::Dark => theme.yellow,
        ThemeMode::Light => theme.accent,
    };

    let bars_row = div()
        .size_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(3.0))
        .children(samples.into_iter().enumerate().map(|(idx, amp)| {
            let frac = (idx as f32 + 0.5) / (bar_count as f32);
            let bar_h = (amp.clamp(0.08, 1.0) * (height - 20.0)).max(6.0);
            let color = if frac <= playhead_frac {
                played_color
            } else {
                unplayed_color
            };

            div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .child(div().w_full().h(px(bar_h)).rounded(px(2.0)).bg(color))
        }));

    let mut wave_box = div()
        .w_full()
        .h(px(height))
        .relative()
        .rounded(px(10.0))
        .bg(theme.bg0)
        .border_1()
        .border_color(theme.line_soft)
        .px(px(10.0))
        .overflow_hidden()
        // Centerline baseline
        .child(
            div()
                .absolute()
                .left(px(0.0))
                .right(px(0.0))
                .top(px(height * 0.5))
                .h(px(1.0))
                .bg(theme.line_soft),
        )
        // Peak level reference line
        .child(
            div()
                .absolute()
                .left(px(0.0))
                .right(px(0.0))
                .top(px(peak_y))
                .h(px(1.0))
                .bg(theme.line),
        )
        .child(bars_row)
        // Beat markers along bottom rail
        .children(reference.beat_markers.iter().map(|marker| {
            let pos = marker.clamp(0.0, 1.0);
            div()
                .absolute()
                .bottom(px(0.0))
                .left(gpui::relative(pos))
                .w(px(2.0))
                .h(px(9.0))
                .bg(beat_color)
        }))
        // Vertical playhead line
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .left(gpui::relative(playhead_frac))
                .w(px(2.0))
                .bg(playhead_color),
        );

    // Subtle yellow highlight cap on playhead so it stands out sharply on Light theme too.
    wave_box = wave_box.child(
        div()
            .absolute()
            .top(px(0.0))
            .left(gpui::relative(playhead_frac))
            .w(px(8.0))
            .h(px(4.0))
            .bg(theme.yellow),
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(wave_box)
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_META))
                .child(
                    div()
                        .text_color(theme.fg0)
                        .child(format_short_time(reference.playhead_secs)),
                )
                .child(div().text_color(theme.fg1).child(
                    if reference.beat_markers.is_empty() {
                        String::new()
                    } else {
                        format!("{} beats marked", reference.beat_markers.len())
                    },
                ))
                .child(
                    div()
                        .text_color(theme.fg1)
                        .child(format_short_time(reference.duration_secs)),
                ),
        )
}

fn resample_peaks(peaks: &[f32], target: usize) -> Vec<f32> {
    if target == 0 {
        return Vec::new();
    }
    if peaks.is_empty() {
        return (0..target)
            .map(|i| {
                let phase = (i as f32 / target as f32) * std::f32::consts::PI * 4.0;
                0.28 + 0.24 * phase.sin().abs()
            })
            .collect();
    }
    if peaks.len() == target {
        return peaks.to_vec();
    }

    (0..target)
        .map(|i| {
            let pos = (i as f32 / (target.saturating_sub(1).max(1) as f32))
                * (peaks.len().saturating_sub(1) as f32);
            let lo = pos.floor() as usize;
            let hi = (lo + 1).min(peaks.len() - 1);
            let t = pos - lo as f32;
            peaks[lo] * (1.0 - t) + peaks[hi] * t
        })
        .collect()
}
