//! Secondary Screen 2: Unified `Studio` (`Library` | `References`) with live search.
//!
//! Keeps all capability copy in plain English (`Animated vector (.riv)`,
//! `Interactive 3D scenes`, `Color grades (.cube)`), renders audio references as waveform
//! bars plus plain words (never stock speaker thumbnails), and omits empty sections cleanly.

use std::cell::RefCell;
use std::time::Instant;

use gpui::{
    App, BorderStyle, Bounds, Corners, Div, Edges, ElementId, FontWeight, Hsla, PaintQuad,
    PathBuilder, Pixels, SharedString, Window, canvas, div, linear_color_stop, linear_gradient,
    point, prelude::*, px, size, transparent_black,
};

use crate::components::{
    ChipTone, CrystalTone, OpticalMaterial, badge_chip, compact_button, crystal_button,
    liquid_glass_sheet, liquid_glass_stage_pod, machined_well, optical_drop_shadows,
    optical_glass_slider_interactive, optical_surface_backdrop, play_prism_mark, segment_item,
    segmented_control, solid_button, start_shutter_mark,
};
use crate::input::render_editable_line;
use crate::state::{
    AppScreen, AppState, GoStudioLibrary, GoStudioReferences, GoYourVideo, StudioLibraryItem,
    StudioReferenceItem, StudioTab,
};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};

/// Interactive events emitted by the `Studio` screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StudioEvent {
    SelectTab(StudioTab),
    FocusSearch,
    ClearQuery,
    ToggleInVideoOnly,
    TogglePick(String),
    SelectSpecimen(String),
    SelectCategory(String),
    SetSpeedPct(u16),
    AskPicked,
    AskForLibraryItem { id: String, starter_prompt: String },
    PreviewReference(String),
    UseReference(String),
}

#[derive(Clone, Debug)]
struct SpecimenPlayback {
    specimen_id: String,
    started_at: Instant,
    playing: bool,
}

thread_local! {
    static STUDIO_PLAYBACK: RefCell<Option<SpecimenPlayback>> = const { RefCell::new(None) };
}

fn trigger_specimen_replay(specimen_id: &str) {
    STUDIO_PLAYBACK.with(|cell| {
        *cell.borrow_mut() = Some(SpecimenPlayback {
            specimen_id: specimen_id.to_string(),
            started_at: Instant::now(),
            playing: true,
        });
    });
}

/// Samples `(is_playing, progress_0_to_1)` for `specimen_id` at the current wall-clock instant.
/// Stops cleanly at `1.0` so idle Studio screens consume zero background CPU.
fn sample_specimen_playback(
    specimen_id: &str,
    speed_pct: u16,
    base_duration_secs: f32,
    reduce_motion: bool,
) -> (bool, f32) {
    if reduce_motion {
        return (false, 0.72);
    }
    let speed = (speed_pct.clamp(50, 200) as f32) / 100.0;
    let total_secs = (base_duration_secs / speed).clamp(0.45, 3.6);
    STUDIO_PLAYBACK.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(pb) = borrow.as_mut() else {
            return (false, 0.72);
        };
        if !pb.playing || pb.specimen_id != specimen_id {
            return (false, 0.72);
        }
        let elapsed = pb.started_at.elapsed().as_secs_f32();
        if elapsed >= total_secs {
            pb.playing = false;
            (false, 1.0)
        } else {
            (true, (elapsed / total_secs).clamp(0.0, 1.0))
        }
    })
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
        | StudioEvent::SelectSpecimen(_)
        | StudioEvent::SelectCategory(_)
        | StudioEvent::SetSpeedPct(_)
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

    let mut search_bar = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0));

    // Only show "In this video" filter on Library tab (no-op on References tab).
    if active_tab == StudioTab::Library {
        let on_in_video = on_event.clone();
        search_bar = search_bar.child(
            compact_button(
                "studio-in-video",
                "In this video",
                state.studio_in_video_only,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_in_video(StudioEvent::ToggleInVideoOnly, window, cx);
            }),
        );
    }

    search_bar = search_bar.child(render_search_bar(
        &state.studio_query,
        active_tab,
        narrow,
        search_focused,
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
            .pb(px(12.0))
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
            .pb(px(14.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(left_group)
            .child(search_bar)
    };

    let split_desktop = active_tab == StudioTab::Library && window_w >= 920.0;
    let body = if split_desktop {
        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .px(px(gutter))
            .pb(px(18.0))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(render_library_tab(
                state,
                &query,
                window_w,
                gutter,
                theme,
                fonts,
                on_event.clone(),
            ))
            .into_any_element()
    } else {
        let content = match active_tab {
            StudioTab::Library => render_library_tab(
                state,
                &query,
                window_w,
                gutter,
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
        div()
            .id("studio-scroll")
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_y_scroll()
            .px(px(gutter))
            .py(px(12.0))
            .child(content)
            .into_any_element()
    };

    let on_ask_picked = on_event;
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
        .child(body);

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
    focused: bool,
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
    let mut well = machined_well(theme, 999.0)
        .id("studio-search-well")
        .h(px(Geometry::BTN_H))
        .px(px(14.0))
        .when(focused, |el| el.border_1().border_color(theme.accent))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .cursor_text()
        .on_click(move |_, window, cx| {
            on_focus(StudioEvent::FocusSearch, window, cx);
            window.refresh();
        })
        .child(render_editable_line(
            raw_query,
            placeholder,
            focused,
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

fn collect_library_categories(items: &[StudioLibraryItem]) -> Vec<String> {
    let mut categories = vec!["All".to_string()];
    for item in items {
        let cat = item.category.trim();
        if !cat.is_empty() && !categories.iter().any(|c| c.eq_ignore_ascii_case(cat)) {
            categories.push(cat.to_string());
        }
    }
    categories
}

fn specimen_duration_secs(item: &StudioLibraryItem) -> f32 {
    match item.id.as_str() {
        "lib-3d" => 1.8,
        "lib-hand-drawn" => 1.4,
        "lib-screen-rec" => 1.6,
        "lib-cutout" => 1.2,
        "lib-vector-rig" => 1.5,
        "lib-kinetic-type" => 1.1,
        "lib-captions" => 1.4,
        "lib-color" => 1.5,
        "lib-beat-sync" => 1.6,
        "lib-shader-bg" => 2.0,
        "lib-data-card" => 1.3,
        "lib-transitions" => 0.9,
        _ => 1.4,
    }
}

fn render_library_tab<F>(
    state: &AppState,
    query: &str,
    window_w: f32,
    gutter: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(StudioEvent, &mut Window, &mut App) + Clone + 'static,
{
    let active_cat = if state.studio_category.is_empty() {
        "All"
    } else {
        state.studio_category.as_str()
    };

    let filtered: Vec<&StudioLibraryItem> = state
        .studio_library
        .iter()
        .filter(|item| {
            let matches_cat = active_cat.eq_ignore_ascii_case("all")
                || item.category.eq_ignore_ascii_case(active_cat)
                || item
                    .category
                    .to_ascii_lowercase()
                    .contains(&active_cat.to_ascii_lowercase());
            if !matches_cat {
                return false;
            }
            let matches_query = query.is_empty()
                || item.title.to_ascii_lowercase().contains(query)
                || item.category.to_ascii_lowercase().contains(query)
                || item.summary.to_ascii_lowercase().contains(query);
            if !matches_query {
                return false;
            }
            if !state.studio_in_video_only {
                return true;
            }
            let id_low = item.id.to_ascii_lowercase();
            let title_low = item.title.to_ascii_lowercase();
            state.layers.iter().any(|l| {
                let kind = format!("{:?}", l.kind).to_ascii_lowercase();
                let label = l.name.to_ascii_lowercase();
                id_low.contains(&kind)
                    || title_low.contains(&kind)
                    || label.contains(&id_low)
                    || (id_low.contains("title") && l.kind == crate::state::LayerKind::Text)
                    || (id_low.contains("type") && l.kind == crate::state::LayerKind::Text)
                    || (id_low.contains("caption") && l.kind == crate::state::LayerKind::Text)
                    || (id_low.contains("beat") && l.kind == crate::state::LayerKind::Audio)
                    || (id_low.contains("sound") && l.kind == crate::state::LayerKind::Audio)
                    || (id_low.contains("color") && l.kind == crate::state::LayerKind::Video)
                    || (id_low.contains("3d") && l.kind == crate::state::LayerKind::Scene3D)
                    || (id_low.contains("vector") && l.kind == crate::state::LayerKind::VectorRig)
            })
        })
        .collect();

    // BrushedMetal segmented category rail with AuroFlow(Sapphire) active thumb.
    let categories = collect_library_categories(&state.studio_library);
    let compact_rail = window_w < 860.0;
    let rail_radius = if compact_rail { 16.0 } else { 999.0 };
    let mut rail = machined_well(theme, rail_radius)
        .p(px(3.0))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(2.0));
    if !compact_rail {
        rail = rail.h(px(38.0));
    }

    for cat in categories {
        let active = active_cat.eq_ignore_ascii_case(&cat);
        let on_cat = on_event.clone();
        let cat_s = cat.clone();
        let item_id = SharedString::from(format!(
            "studio-cat-{}",
            cat.to_ascii_lowercase().replace(' ', "-")
        ));
        rail = rail.child(
            segment_item(item_id, cat, active, theme)
                .h(px(32.0))
                .px(px(13.0))
                .on_click(move |_, window, cx| {
                    on_cat(StudioEvent::SelectCategory(cat_s.clone()), window, cx);
                }),
        );
    }

    let cat_bar = div()
        .w_full()
        .pb(px(14.0))
        .flex()
        .flex_row()
        .items_center()
        .child(rail);

    if filtered.is_empty() {
        return div().w_full().flex().flex_col().child(cat_bar).child(render_no_matches(
            query,
            if state.studio_in_video_only {
                "No studio tools match the layers in this video yet."
            } else {
                "No studio tools available."
            },
            theme,
            fonts,
        ));
    }

    let selected_item = state
        .studio_selected_id
        .as_deref()
        .and_then(|sid| filtered.iter().copied().find(|i| i.id == sid))
        .unwrap_or(filtered[0]);

    // S3 Open Editorial Specimen Index (left, 42% up to 480px) + Live Specimen Monitor (right, 58%+)
    let mut specimen_list = div().w_full().flex().flex_col().gap(px(9.0)).pb(px(8.0));
    for (idx, item) in filtered.iter().enumerate() {
        let is_selected = item.id == selected_item.id;
        let picked = state.studio_picks.iter().any(|p| p == &item.id);
        let sel_id = item.id.clone();
        let on_sel = on_event.clone();
        let dur_label = format!("{:.1}s", specimen_duration_secs(item));

        let row_mat = if is_selected {
            OpticalMaterial::AuroFlow(CrystalTone::Sapphire)
        } else {
            OpticalMaterial::LiquidGlass {
                sheet: false,
                over_stage: false,
            }
        };
        let title_color = if is_selected {
            theme.sapphire_ink
        } else {
            theme.fg0
        };
        let summary_color = if is_selected {
            theme.sapphire_ink.opacity(0.80)
        } else {
            theme.fg1
        };
        let meta_color = if is_selected {
            theme.sapphire_ink.opacity(0.90)
        } else {
            theme.fg1
        };
        let curve_color = if is_selected {
            hex(0x84ceff)
        } else {
            hexa(0x9ec5ebcc)
        };
        let thumb_border = if is_selected {
            hexa(0x7bc4ff88)
        } else if theme.mode.is_dark() {
            hexa(0xffffff1a)
        } else {
            hexa(0x12161f24)
        };

        let right_meta = if picked {
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(4.0))
                .child(badge_chip("Picked", ChipTone::Ok, theme, fonts))
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(11.0))
                        .text_color(meta_color)
                        .child(dur_label),
                )
        } else {
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(2.0))
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(meta_color)
                        .whitespace_nowrap()
                        .child(item.category.clone()),
                )
                .child(
                    div()
                        .font_family(fonts.mono.clone())
                        .text_size(px(11.0))
                        .text_color(summary_color)
                        .whitespace_nowrap()
                        .child(dur_label),
                )
        };

        specimen_list = specimen_list.child(
            div()
                .id(SharedString::from(format!("studio-row-{}", item.id)))
                .w_full()
                .min_h(px(78.0))
                .px(px(12.0))
                .py(px(12.0))
                .rounded(px(18.0))
                .relative()
                .shadow(optical_drop_shadows(row_mat, false, theme))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(14.0))
                .cursor_pointer()
                .hover(|s| s.opacity(0.95))
                .on_click(move |_, window, cx| {
                    trigger_specimen_replay(&sel_id);
                    on_sel(StudioEvent::SelectSpecimen(sel_id.clone()), window, cx);
                    window.refresh();
                })
                .child(optical_surface_backdrop(row_mat, 18.0, theme))
                .child(
                    div()
                        .w(px(116.0))
                        .h(px(40.0))
                        .flex_shrink_0()
                        .rounded(px(10.0))
                        .bg(if theme.mode.is_dark() {
                            hexa(0x07090fd8)
                        } else {
                            hexa(0x0c1320e8)
                        })
                        .border_1()
                        .border_color(thumb_border)
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(render_specimen_canvas(
                            &item.id,
                            idx,
                            curve_color,
                            false,
                            0.72,
                            false,
                            116.0,
                            40.0,
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .font_family(fonts.display.clone())
                                .text_size(px(15.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(title_color)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(item.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(summary_color)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(item.summary.clone()),
                        ),
                )
                .child(right_meta),
        );
    }

    let selected_idx = filtered
        .iter()
        .position(|i| i.id == selected_item.id)
        .unwrap_or(0);
    let selected_picked = state.studio_picks.iter().any(|p| p == &selected_item.id);
    let monitor = render_specimen_monitor(
        state,
        selected_item,
        selected_idx,
        selected_picked,
        theme,
        fonts,
        on_event,
    );

    if window_w >= 920.0 {
        let content_w = (window_w - gutter * 2.0).max(600.0);
        let left_w = ((content_w - 22.0) * 0.42).clamp(320.0, 480.0);
        let split = div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_row()
            .items_stretch()
            .gap(px(22.0))
            .child(
                div()
                    .id("studio-specimen-list-scroll")
                    .w(px(left_w))
                    .flex_shrink_0()
                    .h_full()
                    .overflow_y_scroll()
                    .pr(px(4.0))
                    .child(specimen_list),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(monitor),
            );
        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .child(cat_bar)
            .child(split)
    } else {
        let split = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .child(monitor)
            .child(specimen_list);
        div().w_full().flex().flex_col().child(cat_bar).child(split)
    }
}

fn monitor_backdrop_colors(item: &StudioLibraryItem) -> (Hsla, Hsla, Hsla) {
    match item.category.to_ascii_lowercase().as_str() {
        "audio" => (hex(0x07171a), hex(0x050a11), hex(0x52e2b5)),
        "look" => (hex(0x161214), hex(0x07090f), hex(0x7cc4ff)),
        "illustration" => (hex(0x161412), hex(0x090b10), hex(0x9bc4f2)),
        "type" => (hex(0x0b1322), hex(0x050810), hex(0x88d2ff)),
        "product" => (hex(0x0a1624), hex(0x060a12), hex(0x76c8ff)),
        _ => (hex(0x0b172b), hex(0x050811), hex(0x84ceff)),
    }
}

fn render_specimen_monitor<F>(
    state: &AppState,
    item: &StudioLibraryItem,
    curve_idx: usize,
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
    let replay_id = item.id.clone();
    let starter = item.starter_prompt.clone();
    let on_ask = on_event.clone();
    let on_pick = on_event.clone();
    let on_replay = on_event.clone();
    let on_speed = on_event.clone();
    let speed = state.studio_speed_pct.clamp(50, 200);
    let speed_frac = ((speed as f32) - 50.0) / 150.0;
    let use_label = format!("Use in {}", state.project.title);
    let base_dur = specimen_duration_secs(item);
    let (is_playing, progress) = sample_specimen_playback(
        &item.id,
        speed,
        base_dur,
        state.settings.reduce_motion,
    );
    let (bg_top, bg_bot, stroke_color) = monitor_backdrop_colors(item);

    // Cinema stage (`r=24`, tall `320px` hero preview + kinetic title + wired Replay preview pill)
    let lens_mat = OpticalMaterial::SoftCapLens { sapphire: true };
    let replay_pill = liquid_glass_stage_pod(theme, 999.0)
        .id("studio-replay-preview")
        .h(px(44.0))
        .pl(px(6.0))
        .pr(px(16.0))
        .gap(px(10.0))
        .cursor_pointer()
        .hover(|s| s.opacity(0.94))
        .active(|s| s.opacity(0.84))
        .on_click(move |_, window, cx| {
            trigger_specimen_replay(&replay_id);
            on_replay(StudioEvent::SelectSpecimen(replay_id.clone()), window, cx);
            window.refresh();
        })
        .child(
            div()
                .w(px(32.0))
                .h(px(32.0))
                .rounded(px(999.0))
                .relative()
                .shadow(optical_drop_shadows(lens_mat, false, theme))
                .flex()
                .items_center()
                .justify_center()
                .child(optical_surface_backdrop(lens_mat, 999.0, theme))
                .child(play_prism_mark(hex(0xffffff), is_playing)),
        )
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hex(0xf4f8ff))
                .whitespace_nowrap()
                .child(if is_playing {
                    "Playing"
                } else {
                    "Replay preview"
                }),
        );

    let cinema_stage = div()
        .w_full()
        .h(px(320.0))
        .rounded(px(22.0))
        .relative()
        .overflow_hidden()
        .bg(linear_gradient(
            155.0,
            linear_color_stop(bg_top, 0.0),
            linear_color_stop(bg_bot, 1.0),
        ))
        .border_1()
        .border_color(if theme.mode.is_dark() {
            hexa(0xffffff26)
        } else {
            hexa(0x12161f2c)
        })
        // Ambient radial-like luminous upper glow
        .child(
            div()
                .absolute()
                .inset_0()
                .bg(linear_gradient(
                    135.0,
                    linear_color_stop(stroke_color.opacity(0.16), 0.0),
                    linear_color_stop(stroke_color.opacity(0.0), 0.62),
                )),
        )
        // Animated item-specific specimen visual (kept clear of top-right badge & bottom scrim)
        .child(
            div()
                .absolute()
                .inset_0()
                .px(px(26.0))
                .pt(px(52.0))
                .pb(px(82.0))
                .child(render_specimen_canvas(
                    &item.id,
                    curve_idx,
                    stroke_color,
                    true,
                    progress,
                    is_playing,
                    0.0,
                    0.0,
                )),
        )
        // Bottom gradient scrim for crisp title legibility
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(124.0))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(hexa(0x05081100), 0.0),
                    linear_color_stop(hexa(0x050811e0), 1.0),
                )),
        )
        // Top-right mono category & duration readout
        .child(
            div()
                .absolute()
                .top(px(14.0))
                .right(px(14.0))
                .px(px(10.0))
                .py(px(5.0))
                .rounded(px(999.0))
                .bg(hexa(0x070c16b8))
                .border_1()
                .border_color(hexa(0xffffff28))
                .font_family(fonts.mono.clone())
                .text_size(px(11.0))
                .text_color(hexa(0xe8f2ffd8))
                .child(format!(
                    "{}   {:.1}s",
                    item.category,
                    base_dur / (speed as f32 / 100.0)
                )),
        )
        // Bottom-left kinetic title & summary
        .child(
            div()
                .absolute()
                .left(px(18.0))
                .right(px(196.0))
                .bottom(px(16.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(24.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(hex(0xf6f9ff))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(item.title.clone()),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(hexa(0xd8e5f7cc))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(item.summary.clone()),
                ),
        )
        // Bottom-right floating Replay preview pill
        .child(
            div()
                .absolute()
                .right(px(16.0))
                .bottom(px(16.0))
                .child(replay_pill),
        );

    // Speed quick-presets row (clean chips, no awkward "Step" button)
    let mut speed_presets = div().flex().flex_row().items_center().gap(px(4.0));
    for (pct, label) in [(50u16, "0.5x"), (100, "1.0x"), (150, "1.5x"), (200, "2.0x")] {
        let active = speed == pct;
        let on_preset = on_event.clone();
        speed_presets = speed_presets.child(
            compact_button(
                SharedString::from(format!("studio-speed-{pct}")),
                label,
                active,
                theme,
            )
            .h(px(26.0))
            .px(px(9.0))
            .on_click(move |_, window, cx| {
                on_preset(StudioEvent::SetSpeedPct(pct), window, cx);
            }),
        );
    }

    let tray_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };
    let control_tray = div()
        .w_full()
        .rounded(px(20.0))
        .p(px(16.0))
        .relative()
        .shadow(optical_drop_shadows(tray_mat, false, theme))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(optical_surface_backdrop(tray_mat, 20.0, theme))
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .w_full()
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
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.fg0)
                                        .child("Speed"),
                                )
                                .child(
                                    div()
                                        .font_family(fonts.mono.clone())
                                        .text_size(px(12.5))
                                        .text_color(theme.fg_mid)
                                        .child(format!("{:.2}x", speed as f32 / 100.0)),
                                ),
                        )
                        .child(speed_presets),
                )
                .child(optical_glass_slider_interactive(
                    "studio-speed-slider",
                    speed_frac,
                    None,
                    theme,
                    move |frac, window, cx| {
                        let pct = (50.0 + frac * 150.0).round().clamp(50.0, 200.0) as u16;
                        on_speed(StudioEvent::SetSpeedPct(pct), window, cx);
                    },
                )),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(
                    render_use_in_project_cta(
                        ElementId::Name(SharedString::from(format!("studio-ask-{id}"))),
                        use_label,
                        theme,
                    )
                    .flex_1()
                    .on_click(move |_, window, cx| {
                        on_ask(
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
                    crystal_button(
                        SharedString::from(format!("studio-pick-{pick_id}")),
                        if picked { "Picked" } else { "Pick" },
                        if picked {
                            CrystalTone::SeaGlass
                        } else {
                            CrystalTone::Neutral
                        },
                        44.0,
                        theme,
                    )
                    .px(px(18.0))
                    .on_click(move |_, window, cx| {
                        on_pick(StudioEvent::TogglePick(pick_id.clone()), window, cx);
                    }),
                ),
        );

    liquid_glass_sheet(theme, 24.0)
        .w_full()
        .p(px(16.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(cinema_stage)
        .child(control_tray)
}

/// Primary `AuroFlow(Sapphire)` CTA (`h=44`, hollow aperture mark) for the Studio Monitor tray.
fn render_use_in_project_cta(
    id: ElementId,
    label: String,
    theme: &KinoTheme,
) -> gpui::Stateful<Div> {
    let mat = OpticalMaterial::AuroFlow(CrystalTone::Sapphire);
    div()
        .id(id)
        .h(px(44.0))
        .px(px(18.0))
        .rounded(px(999.0))
        .relative()
        .shadow(optical_drop_shadows(mat, true, theme))
        .text_color(theme.sapphire_ink)
        .text_size(px(13.5))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .cursor_pointer()
        .hover(|s| s.opacity(0.94))
        .active(|s| s.opacity(0.84))
        .child(optical_surface_backdrop(mat, 999.0, theme))
        .child(start_shutter_mark(theme.sapphire_ink))
        .child(
            div()
                .min_w(px(0.0))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(label),
        )
}

/// Renders an item-specific vector specimen graphic in both the `116x40` row preview and the
/// tall Live Specimen Monitor canvas, animating smoothly along `progress` when `playing` is true.
#[allow(clippy::too_many_arguments)]
fn render_specimen_canvas(
    item_id: &str,
    fallback_idx: usize,
    color: Hsla,
    hero: bool,
    progress: f32,
    playing: bool,
    fixed_w: f32,
    fixed_h: f32,
) -> Div {
    let id = item_id.to_string();
    let painter = canvas(
        |_bounds, _window, _cx| (),
        move |bounds, (), window, _cx| {
            paint_specimen_artwork(&id, fallback_idx, bounds, color, hero, progress, window);
            if playing {
                window.request_animation_frame();
            }
        },
    )
    .size_full();

    if fixed_w > 0.0 && fixed_h > 0.0 {
        div().w(px(fixed_w)).h(px(fixed_h)).child(painter)
    } else {
        div().size_full().child(painter)
    }
}

fn paint_specimen_artwork(
    item_id: &str,
    fallback_idx: usize,
    bounds: Bounds<Pixels>,
    color: Hsla,
    hero: bool,
    progress: f32,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w < 16.0 || h < 12.0 {
        return;
    }

    let pad_x = if hero { 16.0 } else { 8.0 };
    let pad_y = if hero { 16.0 } else { 6.0 };
    let x0 = f32::from(bounds.origin.x) + pad_x;
    let y0 = f32::from(bounds.origin.y) + pad_y;
    let span_x = (w - pad_x * 2.0).max(8.0);
    let span_y = (h - pad_y * 2.0).max(8.0);
    let t = progress.clamp(0.0, 1.0);
    let stroke_w = if hero { 2.4 } else { 1.6 };

    // Subtle reference guide lines in Hero monitor
    if hero {
        let guide = hexa(0xffffff10);
        for step in 1..4 {
            let gy = y0 + span_y * (step as f32 / 4.0);
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(point(px(x0), px(gy)), size(px(span_x), px(1.0))),
                corner_radii: Corners::default(),
                background: guide.into(),
                border_widths: Edges::default(),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });
        }
    }

    let paint_dot = |cx: f32, cy: f32, r: f32, fill: Hsla, window: &mut Window| {
        window.paint_quad(PaintQuad {
            bounds: Bounds::new(
                point(px(cx - r), px(cy - r)),
                size(px(r * 2.0), px(r * 2.0)),
            ),
            corner_radii: Corners::all(px(r)),
            background: fill.into(),
            border_widths: Edges::default(),
            border_color: transparent_black(),
            border_style: BorderStyle::Solid,
        });
    };

    match item_id {
        "lib-beat-sync" => {
            // Audio beat bars with active sweep highlight
            let count = if hero { 28usize } else { 14usize };
            let gap = if hero { 5.0 } else { 2.5 };
            let bar_w = ((span_x - gap * (count as f32 - 1.0)) / count as f32).max(2.0);
            let active_idx = ((count as f32) * t).floor() as usize;
            for i in 0..count {
                let norm = ((i as f32 * 1.7 + 0.6).sin().abs() * 0.65
                    + (i as f32 * 0.75).cos().abs() * 0.35)
                    .clamp(0.18, 1.0);
                let is_beat = i % 4 == 0;
                let bh = (span_y * norm * if is_beat { 0.96 } else { 0.68 }).max(4.0);
                let bx = x0 + (i as f32) * (bar_w + gap);
                let by = y0 + (span_y - bh) * 0.5;
                let fill = if i == active_idx && hero {
                    hex(0xffffff)
                } else if i <= active_idx {
                    if is_beat { color } else { color.opacity(0.68) }
                } else {
                    color.opacity(0.24)
                };
                window.paint_quad(PaintQuad {
                    bounds: Bounds::new(point(px(bx), px(by)), size(px(bar_w), px(bh))),
                    corner_radii: Corners::all(px(bar_w * 0.5)),
                    background: fill.into(),
                    border_widths: Edges::default(),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
            }
        }
        "lib-kinetic-type" | "lib-captions" => {
            // Kinetic typography staggered reveal bars
            let rows = if hero { 4usize } else { 3usize };
            let row_h = if hero { 16.0 } else { 6.0 };
            let row_gap = if hero { 14.0 } else { 5.0 };
            let total_h = rows as f32 * row_h + (rows - 1) as f32 * row_gap;
            let start_y = y0 + (span_y - total_h) * 0.5;
            let widths = [0.74f32, 0.52, 0.86, 0.44];
            for (r, &wf) in widths.iter().take(rows).enumerate() {
                let stagger = ((t * 1.35) - (r as f32 * 0.14)).clamp(0.12, 1.0);
                let bw = span_x * wf * stagger;
                let by = start_y + r as f32 * (row_h + row_gap);
                let fill = if r == ((t * rows as f32) as usize).min(rows - 1) {
                    color
                } else {
                    color.opacity(0.42)
                };
                window.paint_quad(PaintQuad {
                    bounds: Bounds::new(point(px(x0), px(by)), size(px(bw), px(row_h))),
                    corner_radii: Corners::all(px(row_h * 0.45)),
                    background: fill.into(),
                    border_widths: Edges::default(),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
            }
        }
        "lib-data-card" => {
            // Animated spring comparison bars + sparkline overlay
            let bars = [0.34f32, 0.58, 0.46, 0.82, 0.68, 0.94];
            let count = if hero { 6 } else { 5 };
            let gap = if hero { 12.0 } else { 4.0 };
            let bw = ((span_x - gap * (count as f32 - 1.0)) / count as f32).max(4.0);
            for (i, &val) in bars.iter().take(count).enumerate() {
                let ease = ((t * 1.3) - i as f32 * 0.08).clamp(0.15, 1.0);
                let bh = (span_y * val * ease).max(4.0);
                let bx = x0 + i as f32 * (bw + gap);
                let by = y0 + span_y - bh;
                window.paint_quad(PaintQuad {
                    bounds: Bounds::new(point(px(bx), px(by)), size(px(bw), px(bh))),
                    corner_radii: Corners::all(px(if hero { 6.0 } else { 2.5 })),
                    background: if i + 1 == count {
                        color.into()
                    } else {
                        color.opacity(0.36 + 0.08 * i as f32).into()
                    },
                    border_widths: Edges::default(),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
            }
        }
        "lib-screen-rec" => {
            // Product framing viewport + animated spotlight zoom lens
            let frame_w = span_x * 0.84;
            let frame_h = span_y * 0.82;
            let fx = x0 + (span_x - frame_w) * 0.5;
            let fy = y0 + (span_y - frame_h) * 0.5;
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(point(px(fx), px(fy)), size(px(frame_w), px(frame_h))),
                corner_radii: Corners::all(px(if hero { 12.0 } else { 5.0 })),
                background: color.opacity(0.08).into(),
                border_widths: Edges::all(px(1.2)),
                border_color: color.opacity(0.45),
                border_style: BorderStyle::Solid,
            });
            let spot_x = fx + frame_w * (0.24 + 0.52 * t);
            let spot_y = fy + frame_h * (0.62 - 0.24 * (t * std::f32::consts::PI).sin());
            let spot_r = if hero { 24.0 } else { 8.0 };
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(
                    point(px(spot_x - spot_r), px(spot_y - spot_r)),
                    size(px(spot_r * 2.0), px(spot_r * 2.0)),
                ),
                corner_radii: Corners::all(px(spot_r)),
                background: color.opacity(0.22).into(),
                border_widths: Edges::all(px(if hero { 2.0 } else { 1.2 })),
                border_color: color,
                border_style: BorderStyle::Solid,
            });
            paint_dot(spot_x, spot_y, if hero { 4.5 } else { 2.2 }, hex(0xffffff), window);
        }
        "lib-cutout" => {
            // Foreground depth plane + behind-subject title bar
            let bar_y = y0 + span_y * 0.42;
            let bar_h = if hero { 22.0 } else { 8.0 };
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(
                    point(px(x0 + span_x * (0.04 + 0.08 * t)), px(bar_y)),
                    size(px(span_x * 0.84), px(bar_h)),
                ),
                corner_radii: Corners::all(px(bar_h * 0.4)),
                background: color.opacity(0.32).into(),
                border_widths: Edges::default(),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });
            let subj_w = span_x * 0.30;
            let subj_h = span_y * 0.86;
            let sx = x0 + (span_x - subj_w) * 0.5;
            let sy = y0 + (span_y - subj_h) * 0.5;
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(point(px(sx), px(sy)), size(px(subj_w), px(subj_h))),
                corner_radii: Corners::all(px(if hero { 16.0 } else { 6.0 })),
                background: hex(0x09111f).into(),
                border_widths: Edges::all(px(if hero { 2.0 } else { 1.3 })),
                border_color: color,
                border_style: BorderStyle::Solid,
            });
        }
        "lib-color" | "lib-shader-bg" => {
            // Cinema tone curve + subtle ambient sheen bands
            let mut pb = PathBuilder::stroke(px(stroke_w));
            pb.move_to(point(px(x0), px(y0 + span_y)));
            pb.cubic_bezier_to(
                point(px(x0 + span_x), px(y0)),
                point(px(x0 + span_x * 0.32), px(y0 + span_y * 0.92)),
                point(px(x0 + span_x * 0.62), px(y0 + span_y * 0.08)),
            );
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
            if hero {
                let mut pb2 = PathBuilder::stroke(px(1.4));
                pb2.move_to(point(px(x0), px(y0 + span_y * 0.92)));
                pb2.cubic_bezier_to(
                    point(px(x0 + span_x), px(y0 + span_y * 0.14)),
                    point(px(x0 + span_x * 0.44), px(y0 + span_y * 0.78)),
                    point(px(x0 + span_x * 0.74), px(y0 + span_y * 0.22)),
                );
                if let Ok(path2) = pb2.build() {
                    window.paint_path(path2, hex(0x52e2b5).opacity(0.55));
                }
            }
            let px_dot = x0 + span_x * t;
            let py_dot = y0 + span_y * (1.0 - (t * t * (3.0 - 2.0 * t)));
            paint_dot(
                px_dot,
                py_dot,
                if hero { 6.0 } else { 2.5 },
                if hero { hex(0xffffff) } else { color },
                window,
            );
        }
        "lib-vector-rig" | "lib-hand-drawn" => {
            // Articulated spline with vector control handles and animated traveler
            let mut pb = PathBuilder::stroke(px(stroke_w));
            let p0 = point(px(x0), px(y0 + span_y * 0.85));
            let c1 = point(px(x0 + span_x * 0.28), px(y0 + span_y * 0.08));
            let c2 = point(px(x0 + span_x * 0.68), px(y0 + span_y * 0.96));
            let p3 = point(px(x0 + span_x), px(y0 + span_y * 0.16));
            pb.move_to(p0);
            pb.cubic_bezier_to(p3, c1, c2);
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
            // Control nodes
            let node_r = if hero { 4.5 } else { 2.0 };
            paint_dot(x0 + span_x * 0.28, y0 + span_y * 0.08, node_r, color.opacity(0.65), window);
            paint_dot(x0 + span_x * 0.68, y0 + span_y * 0.96, node_r, color.opacity(0.65), window);
            let inv = 1.0 - t;
            let bx = inv.powi(3) * x0
                + 3.0 * inv.powi(2) * t * (x0 + span_x * 0.28)
                + 3.0 * inv * t.powi(2) * (x0 + span_x * 0.68)
                + t.powi(3) * (x0 + span_x);
            let by = inv.powi(3) * (y0 + span_y * 0.85)
                + 3.0 * inv.powi(2) * t * (y0 + span_y * 0.08)
                + 3.0 * inv * t.powi(2) * (y0 + span_y * 0.96)
                + t.powi(3) * (y0 + span_y * 0.16);
            paint_dot(bx, by, if hero { 6.5 } else { 2.8 }, hex(0xffffff), window);
        }
        _ => {
            // Precision easing / 3D orbital motion curve with animated glowing traveler
            let variant = if item_id == "lib-3d" {
                0
            } else if item_id == "lib-transitions" {
                3
            } else {
                fallback_idx % 4
            };
            let mut pb = PathBuilder::stroke(px(stroke_w));
            let start_y = y0 + span_y;
            let end_y = y0;
            pb.move_to(point(px(x0), px(start_y)));
            match variant {
                0 => {
                    let mid_x = x0 + span_x * 0.56;
                    let over_y = end_y - span_y * 0.10;
                    pb.cubic_bezier_to(
                        point(px(mid_x), px(over_y)),
                        point(px(x0 + span_x * 0.16), px(start_y - span_y * 0.96)),
                        point(px(x0 + span_x * 0.34), px(over_y)),
                    );
                    pb.cubic_bezier_to(
                        point(px(x0 + span_x), px(end_y)),
                        point(px(x0 + span_x * 0.72), px(over_y)),
                        point(px(x0 + span_x * 0.84), px(end_y)),
                    );
                }
                1 => pb.cubic_bezier_to(
                    point(px(x0 + span_x), px(end_y)),
                    point(px(x0 + span_x * 0.50), px(start_y)),
                    point(px(x0 + span_x * 0.50), px(end_y)),
                ),
                2 => {
                    let p1 = point(px(x0 + span_x * 0.36), px(start_y - span_y * 0.52));
                    let p2 = point(px(x0 + span_x * 0.64), px(start_y - span_y * 0.52));
                    pb.cubic_bezier_to(
                        p1,
                        point(px(x0 + span_x * 0.16), px(start_y)),
                        point(px(x0 + span_x * 0.22), px(start_y - span_y * 0.52)),
                    );
                    pb.line_to(p2);
                    pb.cubic_bezier_to(
                        point(px(x0 + span_x), px(end_y)),
                        point(px(x0 + span_x * 0.78), px(start_y - span_y * 0.52)),
                        point(px(x0 + span_x * 0.84), px(end_y)),
                    );
                }
                _ => pb.cubic_bezier_to(
                    point(px(x0 + span_x), px(end_y)),
                    point(px(x0 + span_x * 0.74), px(start_y - span_y * 0.04)),
                    point(px(x0 + span_x * 0.86), px(start_y - span_y * 0.84)),
                ),
            }
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
            // Exact cubic Bezier point evaluation so traveler dot sits dead center on the stroke.
            let eval_cubic = |p0: (f32, f32),
                              c1: (f32, f32),
                              c2: (f32, f32),
                              p3: (f32, f32),
                              u: f32|
             -> (f32, f32) {
                let inv = 1.0 - u;
                let x = inv.powi(3) * p0.0
                    + 3.0 * inv.powi(2) * u * c1.0
                    + 3.0 * inv * u.powi(2) * c2.0
                    + u.powi(3) * p3.0;
                let y = inv.powi(3) * p0.1
                    + 3.0 * inv.powi(2) * u * c1.1
                    + 3.0 * inv * u.powi(2) * c2.1
                    + u.powi(3) * p3.1;
                (x, y)
            };
            let (tx, ty) = match variant {
                0 => {
                    let mid_x = x0 + span_x * 0.56;
                    let over_y = end_y - span_y * 0.10;
                    if t <= 0.56 {
                        let u = (t / 0.56).clamp(0.0, 1.0);
                        eval_cubic(
                            (x0, start_y),
                            (x0 + span_x * 0.16, start_y - span_y * 0.96),
                            (x0 + span_x * 0.34, over_y),
                            (mid_x, over_y),
                            u,
                        )
                    } else {
                        let u = ((t - 0.56) / 0.44).clamp(0.0, 1.0);
                        eval_cubic(
                            (mid_x, over_y),
                            (x0 + span_x * 0.72, over_y),
                            (x0 + span_x * 0.84, end_y),
                            (x0 + span_x, end_y),
                            u,
                        )
                    }
                }
                1 => eval_cubic(
                    (x0, start_y),
                    (x0 + span_x * 0.50, start_y),
                    (x0 + span_x * 0.50, end_y),
                    (x0 + span_x, end_y),
                    t,
                ),
                2 => {
                    let mid_y = start_y - span_y * 0.52;
                    if t <= 0.36 {
                        let u = (t / 0.36).clamp(0.0, 1.0);
                        eval_cubic(
                            (x0, start_y),
                            (x0 + span_x * 0.16, start_y),
                            (x0 + span_x * 0.22, mid_y),
                            (x0 + span_x * 0.36, mid_y),
                            u,
                        )
                    } else if t <= 0.64 {
                        (x0 + span_x * t, mid_y)
                    } else {
                        let u = ((t - 0.64) / 0.36).clamp(0.0, 1.0);
                        eval_cubic(
                            (x0 + span_x * 0.64, mid_y),
                            (x0 + span_x * 0.78, mid_y),
                            (x0 + span_x * 0.84, end_y),
                            (x0 + span_x, end_y),
                            u,
                        )
                    }
                }
                _ => eval_cubic(
                    (x0, start_y),
                    (x0 + span_x * 0.74, start_y - span_y * 0.04),
                    (x0 + span_x * 0.86, start_y - span_y * 0.84),
                    (x0 + span_x, end_y),
                    t,
                ),
            };
            if hero {
                paint_dot(tx, ty, 11.0, color.opacity(0.24), window);
            }
            paint_dot(
                tx,
                ty,
                if hero { 5.5 } else { 2.5 },
                if hero { hex(0xffffff) } else { color },
                window,
            );
        }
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

    liquid_glass_sheet(theme, 20.0)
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

    div()
        .w_full()
        .py(px(40.0))
        .font_family(fonts.display.clone())
        .text_size(px(Geometry::TEXT_VOICE_IDLE))
        .text_color(theme.fg1)
        .child(headline)
}
