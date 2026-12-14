//! Secondary Screen 2: Unified `Studio` (`Library` | `References`) with live search.
//!
//! Keeps all capability copy in plain English (`Animated vector (.riv)`,
//! `Interactive 3D scenes`, `Color grades (.cube)`), renders audio references as waveform
//! bars plus plain words (never stock speaker thumbnails), and omits empty sections cleanly.

use gpui::{App, Div, FontWeight, SharedString, Window, div, prelude::*, px};

use crate::components::{
    ChipTone, badge_chip, card_panel, compact_button, hairline_divider, segment_item,
    segmented_control, solid_button,
};
use crate::input::{input_border_color, render_editable_line};
use crate::state::{
    AppScreen, AppState, GoStudioLibrary, GoStudioReferences, GoYourVideo, StudioLibraryItem,
    StudioReferenceItem, StudioTab,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme};

/// Interactive events emitted by the `Studio` screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StudioEvent {
    SelectTab(StudioTab),
    FocusSearch,
    ClearQuery,
    ToggleInVideoOnly,
    TogglePick(String),
    AskPicked,
    AskForLibraryItem { id: String, starter_prompt: String },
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
    render_studio_with(state, theme, fonts, window_w, |event, window, cx| match event {
        StudioEvent::SelectTab(StudioTab::Library) => {
            window.dispatch_action(Box::new(GoStudioLibrary), cx);
        }
        StudioEvent::SelectTab(StudioTab::References) => {
            window.dispatch_action(Box::new(GoStudioReferences), cx);
        }
        StudioEvent::AskForLibraryItem { .. } | StudioEvent::UseReference(_) => {
            window.dispatch_action(Box::new(GoYourVideo), cx);
        }
        StudioEvent::ClearQuery
        | StudioEvent::PreviewReference(_)
        | StudioEvent::FocusSearch
        | StudioEvent::ToggleInVideoOnly
        | StudioEvent::TogglePick(_)
        | StudioEvent::AskPicked => {}
    })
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
    let active_tab = match state.screen {
        AppScreen::Studio(tab) => tab,
        _ => StudioTab::Library,
    };
    let gutter = Geometry::gutter_for_width(window_w);
    let narrow = window_w < Geometry::BREAKPOINT_MEDIUM;
    let query = state.studio_query.trim().to_ascii_lowercase();

    let on_lib = on_event.clone();
    let on_ref = on_event.clone();
    let switcher = segmented_control(
        vec![
            segment_item(
                "studio-tab-library",
                StudioTab::Library.label(),
                active_tab == StudioTab::Library,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_lib(StudioEvent::SelectTab(StudioTab::Library), window, cx);
            }),
            segment_item(
                "studio-tab-references",
                StudioTab::References.label(),
                active_tab == StudioTab::References,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_ref(StudioEvent::SelectTab(StudioTab::References), window, cx);
            }),
        ],
        theme,
    );

    let on_in_video = on_event.clone();
    let in_video_btn = compact_button(
        "studio-in-video",
        "In this video",
        state.studio_in_video_only,
        theme,
    )
    .on_click(move |_, window, cx| {
        on_in_video(StudioEvent::ToggleInVideoOnly, window, cx);
    });

    let search_bar = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(in_video_btn)
        .child(render_search_bar(
            &state.studio_query,
            active_tab,
            narrow,
            theme,
            on_event.clone(),
        ));

    let left_group = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(14.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_SECTION))
                .font_weight(FontWeight::BOLD)
                .text_color(theme.fg0)
                .child("Studio"),
        )
        .child(switcher);

    let header = if narrow {
        div()
            .w_full()
            .px(px(gutter))
            .pt(px(20.0))
            .pb(px(14.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(left_group)
            .child(search_bar)
    } else {
        div()
            .w_full()
            .px(px(gutter))
            .pt(px(Geometry::SETTINGS_TOP_PAD))
            .pb(px(16.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(left_group)
            .child(search_bar)
    };

    let content = match active_tab {
        StudioTab::Library => render_library_tab(
            &state.studio_library,
            &query,
            state.studio_in_video_only,
            &state.studio_picks,
            &state.layers,
            window_w,
            theme,
            fonts,
            on_event.clone(),
        ),
        StudioTab::References => render_references_tab(
            &state.studio_references,
            &query,
            window_w,
            theme,
            fonts,
            on_event.clone(),
        ),
    };

    let on_ask_picked = on_event.clone();
    let picked_count = state.studio_picks.len();

    let mut root = div()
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
                .w_full()
                .px(px(gutter))
                .child(hairline_divider(false, true, theme)),
        )
        .child(
            div()
                .id("studio-scroll")
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .overflow_y_scroll()
                .px(px(gutter))
                .py(px(18.0))
                .child(content),
        );

    if picked_count > 0 {
        root = root.child(
            div()
                .w_full()
                .px(px(gutter))
                .py(px(10.0))
                .bg(theme.bg1)
                .border_t_1()
                .border_color(theme.line)
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_BODY))
                        .text_color(theme.fg0)
                        .child(format!("{picked_count} item(s) picked for your video")),
                )
                .child(
                    solid_button("studio-ask-picked", "Ask Agent with picks", false, theme)
                        .on_click(move |_, window, cx| {
                            on_ask_picked(StudioEvent::AskPicked, window, cx);
                        }),
                ),
        );
    }

    root
}

fn render_search_bar<F>(
    raw_query: &str,
    tab: StudioTab,
    narrow: bool,
    theme: &KinoTheme,
    on_event: F,
) -> Div
where
    F: Fn(StudioEvent, &mut Window, &mut App) + Clone + 'static,
{
    let placeholder = match tab {
        StudioTab::Library => "Search looks, moves, recipes, tools...",
        StudioTab::References => "Search saved sounds and references...",
    };
    let has_query = !raw_query.trim().is_empty();

    let on_focus = on_event.clone();
    let mut well = div()
        .id("studio-search-well")
        .h(px(Geometry::BTN_H))
        .px(px(12.0))
        .rounded(px(Geometry::RADIUS_CHROME))
        .bg(theme.well)
        .border_1()
        .border_color(input_border_color(has_query, theme))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .cursor_text()
        .on_click(move |_, window, cx| {
            on_focus(StudioEvent::FocusSearch, window, cx);
        })
        .child(render_editable_line(
            raw_query,
            placeholder,
            false,
            theme.fg2,
            theme,
        ));

    if narrow {
        well = well.w_full();
    } else {
        well = well.w(px(300.0));
    }

    if has_query {
        well = well.child(
            compact_button("studio-search-clear", "Clear", false, theme).on_click(
                move |_, window, cx| {
                    on_event(StudioEvent::ClearQuery, window, cx);
                },
            ),
        );
    }

    div().child(well)
}

#[allow(clippy::too_many_arguments)]
fn render_library_tab<F>(
    items: &[StudioLibraryItem],
    query: &str,
    in_video_only: bool,
    picks: &[String],
    layers: &[crate::state::TimelineLayer],
    window_w: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(StudioEvent, &mut Window, &mut App) + Clone + 'static,
{
    let filtered: Vec<&StudioLibraryItem> = items
        .iter()
        .filter(|item| {
            let matches_query = query.is_empty()
                || item.title.to_ascii_lowercase().contains(query)
                || item.category.to_ascii_lowercase().contains(query)
                || item.summary.to_ascii_lowercase().contains(query);
            if !matches_query {
                return false;
            }
            if !in_video_only {
                return true;
            }
            let id_low = item.id.to_ascii_lowercase();
            let title_low = item.title.to_ascii_lowercase();
            layers.iter().any(|l| {
                let kind = format!("{:?}", l.kind).to_ascii_lowercase();
                let label = l.name.to_ascii_lowercase();
                id_low.contains(&kind)
                    || title_low.contains(&kind)
                    || label.contains(&id_low)
                    || (id_low.contains("title") && l.kind == crate::state::LayerKind::Text)
                    || (id_low.contains("sound") && l.kind == crate::state::LayerKind::Audio)
                    || (id_low.contains("color") && l.kind == crate::state::LayerKind::Video)
            })
        })
        .collect();

    if filtered.is_empty() {
        return render_no_matches(
            query,
            if in_video_only {
                "No studio tools match the layers in this video yet."
            } else {
                "No studio tools available."
            },
            theme,
            fonts,
        );
    }

    let cols = if window_w >= 860.0 { 2 } else { 1 };
    let mut grid = div().w_full().flex().flex_col().gap(px(16.0));

    for chunk in filtered.chunks(cols) {
        let mut row = div().w_full().flex().flex_row().gap(px(16.0));
        for item in chunk {
            let picked = picks.iter().any(|p| p == &item.id);
            row = row.child(render_library_card(item, picked, theme, fonts, on_event.clone()));
        }
        for _ in chunk.len()..cols {
            row = row.child(div().flex_1().min_w(px(0.0)));
        }
        grid = grid.child(row);
    }

    grid
}

fn render_library_card<F>(
    item: &StudioLibraryItem,
    picked: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(StudioEvent, &mut Window, &mut App) + Clone + 'static,
{
    let id = item.id.clone();
    let pick_id = item.id.clone();
    let starter = item.starter_prompt.clone();
    let on_pick = on_event.clone();

    card_panel(theme, false)
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(render_capability_preview(&item.id, theme))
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
                        .child(badge_chip(
                            item.category.clone(),
                            ChipTone::Neutral,
                            theme,
                            fonts,
                        )),
                )
                .child(
                    div()
                        .text_size(px(Geometry::TEXT_BODY))
                        .text_color(theme.fg_mid)
                        .child(item.summary.clone()),
                ),
        )
        .child(
            div()
                .w_full()
                .pt(px(4.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    compact_button(
                        SharedString::from(format!("studio-ask-{id}")),
                        "Ask for this",
                        false,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_event(
                            StudioEvent::AskForLibraryItem {
                                id: id.clone(),
                                starter_prompt: starter.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .child(
                    compact_button(
                        SharedString::from(format!("studio-pick-{pick_id}")),
                        if picked { "Picked" } else { "Pick" },
                        picked,
                        theme,
                    )
                    .on_click(move |_, window, cx| {
                        on_pick(StudioEvent::TogglePick(pick_id.clone()), window, cx);
                    }),
                ),
        )
}

/// Minimal geometric preview strip for Studio capability cards (no stock thumbnails, zero purple).
fn render_capability_preview(id: &str, theme: &KinoTheme) -> Div {
    let strip = div()
        .w_full()
        .h(px(46.0))
        .rounded(px(9.0))
        .bg(theme.well)
        .border_1()
        .border_color(theme.line_soft)
        .px(px(12.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0));

    if id.contains("color") {
        let swatches = [theme.bg0, theme.bar, theme.bar_active, theme.ok, theme.cta_sapphire_bg];
        strip.children(swatches.into_iter().map(|c| {
            div()
                .flex_1()
                .h(px(14.0))
                .rounded(px(4.0))
                .bg(c)
                .border_1()
                .border_color(theme.line_soft)
        }))
    } else if id.contains("vector") {
        let widths = [18.0_f32, 42.0, 26.0, 56.0, 32.0];
        strip.children(widths.into_iter().enumerate().map(|(i, w)| {
            div()
                .w(px(w))
                .h(px(7.0))
                .rounded(px(999.0))
                .bg(if i == 3 { theme.cta_sapphire_bg } else { theme.bar })
        }))
    } else if id.contains("3d") {
        strip
            .child(
                div()
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(theme.cta_sapphire_border)
                    .bg(theme.dock_pill_active),
            )
            .child(
                div()
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(theme.line)
                    .bg(theme.bg2),
            )
            .child(div().flex_1().h(px(2.0)).rounded(px(999.0)).bg(theme.line))
    } else {
        strip
            .child(
                div()
                    .w(px(48.0))
                    .h(px(18.0))
                    .rounded(px(5.0))
                    .bg(theme.bg2)
                    .border_1()
                    .border_color(theme.line),
            )
            .child(div().w(px(22.0)).h(px(22.0)).rounded(px(6.0)).bg(theme.cta_sapphire_bg))
            .child(div().flex_1().h(px(7.0)).rounded(px(999.0)).bg(theme.bar))
    }
}

fn render_references_tab<F>(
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
        filtered.into_iter().partition(|item| is_audio_reference(item));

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

    let mut top = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0));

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
                        .font_family(fonts.mono.clone())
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
                on_preview(StudioEvent::PreviewReference(preview_id.clone()), window, cx);
            }),
        );
    }

    actions = actions.child(
        compact_button(
            SharedString::from(format!("ref-use-{}", item.id)),
            "Use in video",
            false,
            theme,
        )
        .on_click(move |_, window, cx| {
            on_use(StudioEvent::UseReference(use_id.clone()), window, cx);
        }),
    );

    card_panel(theme, false)
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(10.0))
        .child(top)
        .child(actions)
}

/// Deterministic audio waveform bars (never stock speaker thumbnails).
fn render_inline_waveform(seed_id: &str, theme: &KinoTheme) -> Div {
    let seed = seed_id.bytes().fold(17u32, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u32));
    let bar_count = 28usize;

    div()
        .w_full()
        .h(px(36.0))
        .rounded(px(9.0))
        .bg(theme.well)
        .border_1()
        .border_color(theme.line_soft)
        .px(px(10.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(3.0))
        .children((0..bar_count).map(|idx| {
            let phase = ((idx as u32).wrapping_mul(13).wrapping_add(seed)) % 10;
            let envelope = if idx > 10 && idx < 20 { 1.0 } else { 0.68 };
            let h = ((8.0 + (phase as f32) * 2.0) * envelope).clamp(6.0, 26.0);
            let color = if idx == 14 { theme.cta_sapphire_bg } else { theme.bar_active };
            div().flex_1().h(px(h)).rounded(px(2.0)).bg(color)
        }))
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

    div()
        .w_full()
        .py(px(40.0))
        .font_family(fonts.display.clone())
        .text_size(px(Geometry::TEXT_VOICE_IDLE))
        .text_color(theme.fg1)
        .child(headline)
}
