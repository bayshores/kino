//! Secondary Screen 2: `Studio`, the saved references, music and sounds, with live search.
//!
//! Renders audio references as waveform bars plus plain words (never stock speaker thumbnails)
//! and omits empty sections cleanly. Studio tools live in the chat box (`tool_browser`).

use gpui::{
    App, Div, FontWeight, PathBuilder, SharedString, Window, canvas, div, point, prelude::*, px,
};

use crate::components::{CrystalTone, compact_button, crystal_button, machined_well};
use crate::input::{FOCUS_RING, render_editable_line};
use crate::motion::{lerp, mix};
use crate::state::{AppState, GoYourVideo, StudioReferenceItem};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hexa};

/// Interactive events emitted by the `Studio` screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StudioEvent {
    FocusSearch,
    ClearQuery,
    PreviewReference(String),
    UseReference(String),
}

/// Renders the `Studio` screen with default GPUI action dispatch.
pub fn render_studio(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
) -> Div {
    render_studio_with(
        state,
        theme,
        fonts,
        window_w,
        |event, window, cx| match event {
            StudioEvent::UseReference(_) => {
                window.dispatch_action(Box::new(GoYourVideo), cx);
            }
            StudioEvent::ClearQuery
            | StudioEvent::PreviewReference(_)
            | StudioEvent::FocusSearch => {}
        },
    )
}

/// Renders the `Studio` screen and routes interactive clicks through `on_event`.
pub fn render_studio_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    on_event: F,
) -> Div
where
    F: Fn(StudioEvent, &mut Window, &mut App) + Clone + 'static,
{
    render_studio_with_focus(state, theme, fonts, window_w, false, on_event)
}

/// Renders the `Studio` screen with explicit search-input focus caret state driven by `shell.rs`.
pub fn render_studio_with_focus<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    search_focused: bool,
    on_event: F,
) -> Div
where
    F: Fn(StudioEvent, &mut Window, &mut App) + Clone + 'static,
{
    let margin = studio_margin(window_w);
    let narrow = window_w < Geometry::BREAKPOINT_MEDIUM;
    let query = state.studio_query.trim().to_ascii_lowercase();

    let search = render_search_bar(
        &state.studio_query,
        narrow,
        search_focused,
        theme,
        on_event.clone(),
    );
    let header = div()
        .w_full()
        .px(px(margin))
        .pt(px(if narrow { 14.0 } else { 26.0 }))
        .pb(px(if narrow { 16.0 } else { 22.0 }))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(if narrow { 24.0 } else { 32.0 }))
                .font_weight(FontWeight::BOLD)
                .text_color(theme.fg0)
                .child("Studio"),
        )
        .child(search);

    div()
        .size_full()
        .relative()
        .bg(theme.bg0)
        .text_color(theme.fg0)
        .font_family(fonts.ui_sans.clone())
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(header)
        .child(
            div()
                .id("studio-scroll")
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .overflow_y_scroll()
                .px(px(margin))
                .pb(px(24.0))
                .child(render_references(
                    &state.studio_references,
                    &query,
                    window_w,
                    theme,
                    fonts,
                    on_event,
                )),
        )
}

/// Side margin of the Studio page: wide on a desktop window, the page margin below that.
fn studio_margin(window_w: f32) -> f32 {
    if window_w >= 1100.0 {
        40.0
    } else {
        Geometry::page_margin_for_width(window_w)
    }
}

fn render_search_bar<F>(
    raw_query: &str,
    narrow: bool,
    focused: bool,
    theme: &KinoTheme,
    on_event: F,
) -> Div
where
    F: Fn(StudioEvent, &mut Window, &mut App) + Clone + 'static,
{
    let has_query = !raw_query.trim().is_empty();

    let on_focus = on_event.clone();
    let theme = *theme;
    let raw_query = raw_query.to_string();
    // The focus ring lights up and goes out over `FOCUS_RING` instead of in one frame.
    let well = crate::motion::tween_on("studio-search-ring", focused, move |t| {
        let rim = theme.auro_sapphire_rim;
        let clear_theme = theme;
        let theme = &theme;
        let on_clear = on_event.clone();
        machined_well(theme, 999.0)
            .id("studio-search-well")
            .w(px(if narrow { 200.0 } else { 240.0 }))
            .h(px(38.0))
            .px(px(14.0))
            .when(t > 0.001, |el| {
                el.border_1().border_color(mix(rim.opacity(0.0), rim, t))
            })
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .cursor_text()
            .on_click(move |_, window, cx| {
                on_focus(StudioEvent::FocusSearch, window, cx);
                window.refresh();
            })
            .child(render_editable_line(
                &raw_query,
                "Search references...",
                focused,
                theme.fg2,
                theme,
            ))
            // "Clear" fades in with the first typed letter and out when the field empties.
            .child(crate::motion::presence(
                "studio-search-clear-in",
                has_query,
                move |t| {
                    div()
                        .flex_shrink_0()
                        .relative()
                        .left(px(lerp(4.0, 0.0, t)))
                        .opacity(t)
                        .child(
                            compact_button("studio-search-clear", "Clear", false, &clear_theme)
                                .h(px(24.0))
                                .px(px(8.0))
                                .on_click(move |_, window, cx| {
                                    on_clear(StudioEvent::ClearQuery, window, cx);
                                }),
                        )
                },
            ))
    })
    .duration(FOCUS_RING);

    div().child(well)
}

fn render_references<F>(
    items: &[StudioReferenceItem],
    query: &str,
    window_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(StudioEvent, &mut Window, &mut App) + Clone + 'static,
{
    let filtered: Vec<&StudioReferenceItem> = items
        .iter()
        .filter(|item| {
            query.is_empty()
                || item.title.to_ascii_lowercase().contains(query)
                || item.kind_label.to_ascii_lowercase().contains(query)
                || item.note.to_ascii_lowercase().contains(query)
        })
        .collect();

    if filtered.is_empty() {
        return render_no_matches(
            query,
            "No saved references yet. Drop a clip, song, or motion reference onto your video to save it here.",
            theme,
            fonts,
        );
    }

    let (audio_items, visual_items): (Vec<&StudioReferenceItem>, Vec<&StudioReferenceItem>) =
        filtered
            .into_iter()
            .partition(|item| is_audio_reference(item));

    let cols = if window_w >= 860.0 { 2 } else { 1 };
    let mut stack = div().w_full().flex().flex_col().gap(px(24.0));

    // Strictly omit empty sections: never draw a heading with zero items.
    if !audio_items.is_empty() {
        stack = stack.child(render_reference_group(
            "Music and sounds",
            &audio_items,
            true,
            cols,
            theme,
            fonts,
            on_event.clone(),
        ));
    }

    if !visual_items.is_empty() {
        stack = stack.child(render_reference_group(
            "Saved references",
            &visual_items,
            false,
            cols,
            theme,
            fonts,
            on_event,
        ));
    }

    stack
}

fn is_audio_reference(item: &StudioReferenceItem) -> bool {
    let kind = item.kind_label.to_ascii_lowercase();
    kind.contains("audio") || kind.contains("sound") || kind.contains("music")
}

fn render_reference_group<F>(
    heading: &'static str,
    items: &[&StudioReferenceItem],
    show_waveform: bool,
    cols: usize,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(StudioEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut section = div().w_full().flex().flex_col().gap(px(12.0)).child(
        div()
            .font_family(fonts.display.clone())
            .text_size(px(Geometry::TEXT_CHOICE_TITLE))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.fg0)
            .child(heading),
    );

    for chunk in items.chunks(cols) {
        let mut row = div().w_full().flex().flex_row().gap(px(16.0));
        for item in chunk {
            row = row.child(render_reference_card(
                item,
                show_waveform,
                theme,
                fonts,
                on_event.clone(),
            ));
        }
        for _ in chunk.len()..cols {
            row = row.child(div().flex_1().min_w(px(0.0)));
        }
        section = section.child(row);
    }

    section
}

fn render_reference_card<F>(
    item: &StudioReferenceItem,
    show_waveform: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(StudioEvent, &mut Window, &mut App) + Clone + 'static,
{
    let meta = format!("{}, {}", item.kind_label, item.duration_label);
    let preview_id = item.id.clone();
    let use_id = item.id.clone();
    let on_preview = on_event.clone();
    let on_use = on_event;

    let mut top = div().w_full().flex().flex_col().gap(px(8.0));

    if show_waveform {
        top = top.child(render_inline_waveform(&item.id, theme));
    }

    top = top
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .font_family(fonts.display.clone())
                        .text_size(px(Geometry::TEXT_ROW_TITLE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(item.title.clone()),
                )
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(Geometry::TEXT_MONO_META))
                        .text_color(theme.fg1)
                        .whitespace_nowrap()
                        .child(meta),
                ),
        )
        .child(
            div()
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(theme.fg_mid)
                .child(item.note.clone()),
        );

    let mut actions = div()
        .w_full()
        .pt(px(6.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(Geometry::GAP));

    if show_waveform {
        actions = actions.child(
            compact_button(
                SharedString::from(format!("ref-preview-{}", item.id)),
                "Preview",
                false,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_preview(
                    StudioEvent::PreviewReference(preview_id.clone()),
                    window,
                    cx,
                );
            }),
        );
    }

    actions = actions.child(
        crystal_button(
            SharedString::from(format!("ref-use-{}", item.id)),
            "Use in video",
            CrystalTone::Sapphire,
            Geometry::BTN_COMPACT_H,
            theme,
        )
        .on_click(move |_, window, cx| {
            on_use(StudioEvent::UseReference(use_id.clone()), window, cx);
        }),
    );

    crate::components::page_card(theme, 20.0)
        .p(px(16.0))
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(12.0))
        .child(top)
        .child(actions)
}

/// Deterministic razor-fine hairline audio waveform (never stock speaker thumbnails or block bars).
fn render_inline_waveform(seed_id: &str, theme: &KinoTheme) -> Div {
    let seed = seed_id
        .bytes()
        .fold(17u32, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u32));
    let bar_count = 72usize;
    let samples: Vec<f32> = (0..bar_count)
        .map(|idx| {
            let phase = ((idx as u32).wrapping_mul(17).wrapping_add(seed)) % 13;
            let wave = ((idx as f32) * 0.24).sin().abs();
            let frac = (idx as f32) / (bar_count as f32);
            let build = if (0.28..=0.72).contains(&frac) {
                0.85 + 0.15 * ((frac - 0.28) * 7.0).sin().abs()
            } else {
                0.56
            };
            ((0.18 + (phase as f32) * 0.048 + wave * 0.26) * build).clamp(0.14, 0.96)
        })
        .collect();
    let beats: [f32; 4] = [0.22, 0.44, 0.66, 0.84];
    let split_frac = 0.44_f32;

    let played_col = match theme.mode {
        ThemeMode::Dark => hexa(0x7cc8ffdd),
        ThemeMode::Light => hexa(0x1b5698dd),
    };
    let unplayed_col = match theme.mode {
        ThemeMode::Dark => hexa(0x73829a78),
        ThemeMode::Light => hexa(0x69748870),
    };
    let beat_col = match theme.mode {
        ThemeMode::Dark => hexa(0x58e4b5ee),
        ThemeMode::Light => hexa(0x13885cee),
    };
    let baseline_col = match theme.mode {
        ThemeMode::Dark => hexa(0xffffff14),
        ThemeMode::Light => hexa(0x12161f18),
    };

    machined_well(theme, 12.0)
        .w_full()
        .h(px(44.0))
        .relative()
        .overflow_hidden()
        .child(
            canvas(
                |_bounds, _window, _cx| (),
                move |bounds, (), window, _cx| {
                    let w = f32::from(bounds.size.width).max(24.0);
                    let h = f32::from(bounds.size.height).max(16.0);
                    let pad_x = 12.0_f32;
                    let usable_w = (w - 2.0 * pad_x).max(8.0);
                    let mid_y = bounds.origin.y + px(h * 0.5);

                    // Subtle horizontal centerline
                    let mut base_pb = PathBuilder::stroke(px(1.0));
                    base_pb.move_to(point(bounds.origin.x + px(pad_x), mid_y));
                    base_pb.line_to(point(bounds.origin.x + px(w - pad_x), mid_y));
                    if let Ok(path) = base_pb.build() {
                        window.paint_path(path, baseline_col);
                    }

                    // Three-pass razor-fine 1.8px vertical hairline bars
                    let mut pb_played = PathBuilder::stroke(px(1.8));
                    let mut pb_unplayed = PathBuilder::stroke(px(1.8));
                    let mut pb_beat = PathBuilder::stroke(px(2.0));
                    let count = samples.len().max(1);
                    let mut has_played = false;
                    let mut has_unplayed = false;
                    let mut has_beat = false;

                    for (idx, amp) in samples.iter().enumerate() {
                        let frac = (idx as f32 + 0.5) / (count as f32);
                        let x = bounds.origin.x + px(pad_x + frac * usable_w);
                        let near_beat = beats.iter().any(|&b| (b - frac).abs() < 0.015);
                        let peak = if near_beat { amp.max(0.84) } else { *amp };
                        let half_h = (peak * (h * 0.36)).max(2.5);
                        if near_beat {
                            pb_beat.move_to(point(x, mid_y - px(half_h)));
                            pb_beat.line_to(point(x, mid_y + px(half_h)));
                            has_beat = true;
                        } else if frac <= split_frac {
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
                },
            )
            .size_full(),
        )
}

fn render_no_matches(
    query: &str,
    empty_message: &'static str,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let headline = if query.is_empty() {
        empty_message.to_string()
    } else {
        format!("No matches for \"{query}\".")
    };

    // Centered in the space the results would fill, so it does not read as a stray label.
    div()
        .w_full()
        .min_h(px(260.0))
        .px(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .text_center()
        .font_family(fonts.display.clone())
        .text_size(px(Geometry::TEXT_VOICE_IDLE))
        .text_color(theme.fg1)
        .child(headline)
}
