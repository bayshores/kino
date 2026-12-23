//! Full-width Reference Follow view for `StageMode::Reference`.
//!
//! Uses the full useful stage width to present a sound or reference the agent is inspecting:
//! crisp audio waveform bars, peak line, beat markers, plain words, and a worded preview
//! button. Never shows a stock video thumbnail and never crowds content into a side margin.

use gpui::{
    AnyElement, Bounds, Div, FontWeight, PathBuilder, canvas, div, point, prelude::*, px, size,
};

use crate::components::{
    ChipTone, CrystalTone, OpticalMaterial, badge_chip, compact_button, crystal_button,
    hairline_divider, machined_well, page_card, paint_optical_surface, play_prism_mark,
};
use crate::reach::Reach;
use crate::stage::{StageEvent, StageEventHandler};
use crate::state::{AppState, GoYourVideo, ReferencePayload, format_short_time};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hexa};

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
            if let Some(handler) = &return_cb {
                handler(StageEvent::ReturnToYourVideo);
            } else {
                window.dispatch_action(Box::new(GoYourVideo), cx);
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
                page_card(theme, 20.0)
                    .flex_1()
                    .w_full()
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

    let status_phrase = if reference.waveform_peaks.is_empty() && reference.measured {
        "No audio detected"
    } else if reference.waveform_peaks.is_empty() {
        "Analyzing audio..."
    } else {
        "Listening to reference"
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
                        .child(crate::motion::text_swap("ref-status-phrase", status_phrase)),
                ),
        )
        .child(badge_chip(
            reference.source_label.clone(),
            ChipTone::Neutral,
            theme,
            fonts,
        ));

    let waveform_w = (stage_w - 40.0).max(200.0);
    // The tallest the waveform gets. It shrinks when the card is short, so the reason line and
    // the preview button under it are never cut off.
    let waveform_h = (stage_h - 210.0).clamp(110.0, 220.0);

    let play_cb = on_event.cloned();
    let play_label = if reference.playing {
        "Pause preview"
    } else {
        "Play preview"
    };
    // The words cross-fade and the mark folds between play and pause. The empty label keeps
    // the button's own children; the gap moves onto the mark.
    let preview_btn = crystal_button(
        "ref-play-preview",
        "",
        CrystalTone::Sapphire,
        Geometry::BTN_PRIMARY_H,
        theme,
    )
    .control(gpui::Role::Button, play_label, theme)
    .px(px(16.0))
    .gap(px(0.0))
    // One width for both labels ("Pause preview" is the longer), so the reason line beside the
    // button never reflows when it is pressed.
    .min_w(px(168.0))
    .justify_center()
    .child(crate::motion::text_swap("ref-play-words", play_label))
    .child({
        // The marks cross-fade; at rest only the settled mark is drawn.
        let ink = theme.sapphire_ink;
        crate::motion::tween_on("ref-play-mark", reference.playing, move |t| {
            let mark = div().ml(px(7.0)).w(px(14.0)).h(px(14.0)).relative();
            if t <= 0.0 || t >= 1.0 {
                return mark.child(play_prism_mark(ink, t >= 1.0));
            }
            mark.child(
                div()
                    .absolute()
                    .inset_0()
                    .opacity(1.0 - t)
                    .child(play_prism_mark(ink, false)),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .opacity(t)
                    .child(play_prism_mark(ink, true)),
            )
        })
    })
    .on_click(move |_ev, _window, _cx| {
        if let Some(handler) = &play_cb {
            handler(StageEvent::ToggleReferencePreview);
        }
    });

    // Tempo and mood arrive after the first look: each chip eases in (its own space included)
    // instead of popping in and shoving the others.
    let late_chip = |id: &'static str, label: &str| {
        let (label, theme, fonts) = (label.to_string(), *theme, fonts.clone());
        crate::motion::presence_w(id, !label.trim().is_empty(), move |_| {
            div()
                .pl(px(Geometry::GAP))
                .child(badge_chip(label, ChipTone::Neutral, &theme, &fonts))
        })
    };
    let meta_chips = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .child(badge_chip(
            format_short_time(reference.duration_secs),
            ChipTone::Neutral,
            theme,
            fonts,
        ))
        .child(late_chip("ref-tempo-chip", &reference.tempo_label))
        .child(late_chip("ref-mood-chip", &reference.mood_label));

    let hero_card = page_card(theme, 20.0)
        .flex_1()
        .min_h(px(0.0))
        .w_full()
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
            reference, waveform_w, waveform_h, theme, fonts,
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
    let bar_count = ((width / 5.0).floor() as usize).clamp(40, 160);
    let samples = resample_peaks(&reference.waveform_peaks, bar_count);
    let beats: Vec<f32> = reference
        .beat_markers
        .iter()
        .map(|m| m.clamp(0.0, 1.0))
        .collect();
    let theme_copy = *theme;

    let played_col = match theme.mode {
        ThemeMode::Dark => hexa(0xe2eaf6cc),
        ThemeMode::Light => crate::theme::matte_neutral(hexa(0x1b5698dd)),
    };
    let unplayed_col = match theme.mode {
        ThemeMode::Dark => hexa(0x6b788e66),
        ThemeMode::Light => hexa(0x69748866),
    };
    let beat_col = match theme.mode {
        ThemeMode::Dark => hexa(0x58e4b5ee),
        ThemeMode::Light => hexa(0x13885cee),
    };
    let baseline_col = match theme.mode {
        ThemeMode::Dark => hexa(0xffffff18),
        ThemeMode::Light => hexa(0x12161f18),
    };
    let needle_col = match theme.mode {
        ThemeMode::Dark => hexa(0xffffffdd),
        ThemeMode::Light => crate::theme::matte_neutral(hexa(0x1b5698ee)),
    };

    let wave_box = machined_well(theme, 14.0)
        .w_full()
        .flex_1()
        .min_h(px(48.0))
        .max_h(px(height))
        .relative()
        .overflow_hidden()
        .child(
            canvas(
                |_bounds, _window, _cx| (),
                move |bounds, (), window, _cx| {
                    let w = f32::from(bounds.size.width).max(24.0);
                    let h = f32::from(bounds.size.height).max(24.0);
                    let pad_x = 14.0_f32;
                    let usable_w = (w - 2.0 * pad_x).max(8.0);
                    let mid_y = bounds.origin.y + px(h * 0.5);

                    // Centerline baseline
                    let mut base_pb = PathBuilder::stroke(px(1.0));
                    base_pb.move_to(point(bounds.origin.x + px(pad_x), mid_y));
                    base_pb.line_to(point(bounds.origin.x + px(w - pad_x), mid_y));
                    if let Ok(path) = base_pb.build() {
                        window.paint_path(path, baseline_col);
                    }

                    // Three-pass razor-fine vertical waveform hairlines: played, unplayed, beat peaks
                    let mut pb_played = PathBuilder::stroke(px(2.0));
                    let mut pb_unplayed = PathBuilder::stroke(px(2.0));
                    let mut pb_beat = PathBuilder::stroke(px(2.2));
                    let count = samples.len().max(1);
                    let mut has_played = false;
                    let mut has_unplayed = false;
                    let mut has_beat = false;

                    for (idx, amp) in samples.iter().enumerate() {
                        let frac = (idx as f32 + 0.5) / (count as f32);
                        let x = bounds.origin.x + px(pad_x + frac * usable_w);
                        let half_h = (amp.clamp(0.06, 1.0) * (h * 0.40)).max(3.0);
                        let near_beat = beats.iter().any(|&b| (b - frac).abs() < 0.012);
                        if near_beat {
                            pb_beat.move_to(point(x, mid_y - px(half_h)));
                            pb_beat.line_to(point(x, mid_y + px(half_h)));
                            has_beat = true;
                        } else if frac <= playhead_frac {
                            pb_played.move_to(point(x, mid_y - px(half_h)));
                            pb_played.line_to(point(x, mid_y + px(half_h)));
                            has_played = true;
                        } else {
                            pb_unplayed.move_to(point(x, mid_y - px(half_h)));
                            pb_unplayed.line_to(point(x, mid_y + px(half_h)));
                            has_unplayed = true;
                        }
                    }

                    if has_unplayed && let Ok(path) = pb_unplayed.build() {
                        window.paint_path(path, unplayed_col);
                    }
                    if has_played && let Ok(path) = pb_played.build() {
                        window.paint_path(path, played_col);
                    }
                    if has_beat && let Ok(path) = pb_beat.build() {
                        window.paint_path(path, beat_col);
                    }

                    // Sea-glass beat diamonds along the bottom rail
                    for &b in &beats {
                        let bx = bounds.origin.x + px(pad_x + b * usable_w);
                        let by = bounds.origin.y + px(h - 9.0);
                        let r = px(3.5);
                        let mut d = PathBuilder::fill();
                        d.move_to(point(bx, by - r));
                        d.line_to(point(bx + r, by));
                        d.line_to(point(bx, by + r));
                        d.line_to(point(bx - r, by));
                        d.close();
                        if let Ok(path) = d.build() {
                            window.paint_path(path, beat_col);
                        }
                    }

                    // Crisp vertical playhead needle + SoftCapLens sapphire top jewel
                    let px_x = bounds.origin.x + px(pad_x + playhead_frac * usable_w);
                    let mut needle = PathBuilder::stroke(px(1.5));
                    needle.move_to(point(px_x, bounds.origin.y + px(12.0)));
                    needle.line_to(point(px_x, bounds.origin.y + px(h)));
                    if let Ok(path) = needle.build() {
                        window.paint_path(path, needle_col);
                    }
                    let cap_bounds = Bounds::new(
                        point(px_x - px(7.0), bounds.origin.y + px(3.0)),
                        size(px(14.0), px(10.0)),
                    );
                    paint_optical_surface(
                        cap_bounds,
                        999.0,
                        OpticalMaterial::SoftCapLens { sapphire: true },
                        true,
                        &theme_copy,
                        window,
                    );
                },
            )
            .size_full(),
        );

    div()
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .max_h(px(height + 24.0))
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
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_MONO_META))
                // Fixed cells: the running time changes every tick and the beat count appears
                // later, and neither may push the other labels around.
                .child(
                    div()
                        .w(px(64.0))
                        .flex_shrink_0()
                        .text_color(theme.fg0)
                        .child(format_short_time(reference.playhead_secs)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .justify_center()
                        .text_color(theme.fg1)
                        .child(crate::motion::text_swap(
                            "ref-beats-marked",
                            if reference.beat_markers.is_empty() {
                                String::new()
                            } else {
                                format!("{} beats marked", reference.beat_markers.len())
                            },
                        )),
                )
                .child(
                    div()
                        .w(px(64.0))
                        .flex_shrink_0()
                        .flex()
                        .justify_end()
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
