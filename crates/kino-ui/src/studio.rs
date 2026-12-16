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
    liquid_glass_stage_pod, machined_well, optical_drop_shadows, optical_glass_slider_interactive,
    optical_surface_backdrop, play_prism_mark, segment_item, segmented_control, start_diamond_mark,
};
use crate::input::{FOCUS_RING, render_editable_line};
use crate::motion::{lerp, mix};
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
    /// The last number of picks the picks bar showed, kept for the bar's way out.
    static LAST_PICK_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(1) };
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
    render_studio_with(
        state,
        theme,
        fonts,
        window_w,
        |event, window, cx| match event {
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
    let active_tab = match state.screen {
        AppScreen::Studio(tab) => tab,
        _ => StudioTab::Library,
    };
    let margin = studio_margin(window_w);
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
            .px(px(16.0))
            .on_click(move |_, window, cx| {
                on_lib(StudioEvent::SelectTab(StudioTab::Library), window, cx);
            }),
            segment_item(
                "studio-tab-references",
                StudioTab::References.label(),
                active_tab == StudioTab::References,
                theme,
            )
            .px(px(16.0))
            .on_click(move |_, window, cx| {
                on_ref(StudioEvent::SelectTab(StudioTab::References), window, cx);
            }),
        ],
        theme,
    )
    .h(px(38.0));

    let mut controls = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(12.0))
        .child(render_search_bar(
            &state.studio_query,
            active_tab,
            narrow,
            search_focused,
            theme,
            on_event.clone(),
        ));

    // The "In this video" filter only applies to the library.
    if active_tab == StudioTab::Library {
        let on_in_video = on_event.clone();
        controls = controls.child(
            compact_button(
                "studio-in-video",
                "In this video",
                state.studio_in_video_only,
                theme,
            )
            .h(px(38.0))
            .px(px(16.0))
            .on_click(move |_, window, cx| {
                on_in_video(StudioEvent::ToggleInVideoOnly, window, cx);
            }),
        );
    }
    controls = controls.child(switcher);

    let title = div()
        .font_family(fonts.display.clone())
        .text_size(px(if narrow { 24.0 } else { 32.0 }))
        .font_weight(FontWeight::BOLD)
        .text_color(theme.fg0)
        .child("Studio");

    let header = if narrow {
        div()
            .w_full()
            .px(px(margin))
            .pt(px(14.0))
            .pb(px(16.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(title)
            .child(controls)
    } else {
        div()
            .w_full()
            .px(px(margin))
            .pt(px(26.0))
            .pb(px(22.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(title)
            .child(controls)
    };

    let split_desktop = active_tab == StudioTab::Library && window_w >= 920.0;
    let body = if split_desktop {
        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .px(px(margin))
            .pb(px(24.0))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(crate::motion::entrance(
                "studio-library",
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(render_library_tab(
                        state,
                        &query,
                        window_w,
                        margin,
                        theme,
                        fonts,
                        on_event.clone(),
                    )),
            ))
            .into_any_element()
    } else {
        let content = match active_tab {
            StudioTab::Library => render_library_tab(
                state,
                &query,
                window_w,
                margin,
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
            .px(px(margin))
            .pb(px(24.0))
            .child(crate::motion::entrance(
                ("studio-tab", active_tab as usize),
                div().w_full().child(content),
            ))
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

    // The picks bar grows in from the bottom edge and shrinks away; while it leaves it keeps
    // the last count it showed.
    let shown_count = if picked_count > 0 {
        LAST_PICK_COUNT.with(|cell| cell.set(picked_count));
        picked_count
    } else {
        LAST_PICK_COUNT.with(|cell| cell.get()).max(1)
    };
    let bar_theme = *theme;
    let bar_font = fonts.display.clone();
    root = root.child(crate::motion::presence(
        "studio-picks-bar",
        picked_count > 0,
        move |t| {
            let theme = &bar_theme;
            let picked_count = shown_count;
            let picked_label = if picked_count == 1 {
                "1 pick ready".to_string()
            } else {
                format!("{picked_count} picks ready")
            };
            let bar = div().w_full().px(px(margin)).pb(px(20.0)).child(
                studio_panel(theme, 22.0)
                    .w_full()
                    .h(px(62.0))
                    .pl(px(24.0))
                    .pr(px(12.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(bar_font)
                            .text_size(px(14.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg0)
                            .child(crate::motion::text_swap("studio-picks-count", picked_label)),
                    )
                    .child(
                        crystal_button(
                            "studio-ask-picked",
                            "Ask with picks",
                            CrystalTone::Sapphire,
                            38.0,
                            theme,
                        )
                        .px(px(18.0))
                        .on_click(move |_, window, cx| {
                            on_ask_picked(StudioEvent::AskPicked, window, cx);
                        }),
                    ),
            );
            if t >= 0.999 {
                return bar.into_any_element();
            }
            // Height and opacity follow the eased amount; the bar is 62 px plus 20 px below.
            div()
                .w_full()
                .flex_shrink_0()
                .h(px(82.0 * t))
                .overflow_hidden()
                .opacity(t)
                .child(bar)
                .into_any_element()
        },
    ));

    root
}

/// Side margin of the Studio page: wide on a desktop window, the page margin below that.
fn studio_margin(window_w: f32) -> f32 {
    if window_w >= 1100.0 {
        40.0
    } else {
        Geometry::page_margin_for_width(window_w)
    }
}

/// Solid panel used for the Studio preview controls and the picks bar.
fn studio_panel(theme: &KinoTheme, radius: f32) -> Div {
    let (bg, rim) = if crate::theme::matte_look() {
        // Matte look: the controls sit on the page, with no box around them.
        let clear = gpui::transparent_black();
        (clear, clear)
    } else if theme.mode.is_dark() {
        (hex(0x080b12), hexa(0xffffff1e))
    } else {
        (hex(0xf7f9fc), hexa(0x12161f1f))
    };
    div()
        .rounded(px(radius))
        .bg(bg)
        .border_1()
        .border_color(rim)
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
        StudioTab::Library => "Search the library...",
        StudioTab::References => "Search references...",
    };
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
                placeholder,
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
    // A typed search looks through the whole library, whatever category was open before.
    let active_cat = if state.studio_category.is_empty() || !query.is_empty() {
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

    // Category switch: one brushed track, the chosen category lit blue.
    let categories = collect_library_categories(&state.studio_library);
    let compact_rail = window_w < 860.0;
    let mut rail = machined_well(theme, if compact_rail { 22.0 } else { 999.0 })
        .p(px(4.0))
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(2.0));
    if !compact_rail {
        rail = rail.h(px(46.0));
    }
    let (rail_thumb, rail_collector) = crate::components::sliding_selection(999.0, theme);
    rail = rail.child(rail_thumb);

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
                .h(px(38.0))
                .px(px(17.0))
                .font_family(fonts.display.clone())
                .text_size(px(13.0))
                .on_click(move |_, window, cx| {
                    on_cat(StudioEvent::SelectCategory(cat_s.clone()), window, cx);
                }),
        );
    }

    let cat_bar = div()
        .w_full()
        .pb(px(22.0))
        .flex()
        .flex_row()
        .items_center()
        .child(rail.child(rail_collector));

    if filtered.is_empty() {
        return div()
            .w_full()
            .flex()
            .flex_col()
            .child(cat_bar)
            .child(render_no_matches(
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

    let dark = theme.mode.is_dark();
    // The selected row's sapphire pill slides to the row that is picked next.
    let pill_theme = *theme;
    let row_pill = move || {
        let mat = OpticalMaterial::AuroFlow(CrystalTone::Sapphire);
        div()
            .relative()
            .rounded(px(20.0))
            .shadow(optical_drop_shadows(mat, false, &pill_theme))
            .child(optical_surface_backdrop(mat, 20.0, &pill_theme))
    };
    let (list_thumb, list_collector) =
        crate::motion::sliding_thumb("studio-row-thumb", move |size| {
            row_pill().w(size.width).h(size.height).into_any_element()
        });
    let mut specimen_list = div()
        .relative()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(if crate::theme::matte_look() {
            2.0
        } else {
            14.0
        }))
        .pb(px(8.0))
        .child(list_thumb);
    for (idx, item) in filtered.iter().enumerate() {
        let is_selected = item.id == selected_item.id;
        let picked = state.studio_picks.iter().any(|p| p == &item.id);
        let sel_id = item.id.clone();
        let on_sel = on_event.clone();
        let dur_label = format!("{:.2}s", specimen_duration_secs(item));

        // Off and on inks: they mix along with the sliding pill instead of snapping.
        let title_inks = (theme.fg0.opacity(0.84), theme.sapphire_ink);
        let meta_inks = (
            theme.fg2,
            if dark {
                hex(0x9ed0ff)
            } else {
                theme.sapphire_ink.opacity(0.86)
            },
        );
        let matte = crate::theme::matte_look();
        let clear = gpui::transparent_black();
        let curve_inks = if matte {
            (theme.fg1, theme.fg0)
        } else {
            (hexa(0x9ec5ebcc), hex(0x84ceff))
        };
        let thumb_borders = if matte {
            (clear, clear)
        } else {
            (hexa(0xffffff1a), hexa(0x7bc4ff66))
        };
        let (rest_bg, rest_rim) = if matte {
            (clear, clear)
        } else if dark {
            (hexa(0xffffff06), hexa(0xffffff14))
        } else {
            (hexa(0x12161f08), hexa(0x12161f1a))
        };

        let mut row = div()
            .id(SharedString::from(format!("studio-row-{}", item.id)))
            .w_full()
            .h(px(if matte { 64.0 } else { 84.0 }))
            .pl(px(if matte { 10.0 } else { 16.0 }))
            .pr(px(if matte { 14.0 } else { 18.0 }))
            .rounded(px(if matte { 8.0 } else { 20.0 }))
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(18.0))
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                trigger_specimen_replay(&sel_id);
                on_sel(StudioEvent::SelectSpecimen(sel_id.clone()), window, cx);
                window.refresh();
            });
        row = if is_selected {
            row.child(crate::motion::slide_probe(row_pill().absolute().inset_0()))
                .child(crate::components::control_wash(20.0, true, theme))
        } else {
            row.bg(rest_bg)
                .border_1()
                .border_color(rest_rim)
                .child(crate::components::surface_wash(20.0, theme))
        };

        let display = fonts.display.clone();
        let picked_badge = badge_chip("Picked", ChipTone::Ok, theme, fonts);
        let mut right_meta = div()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            // The "Picked" badge fades in and out instead of popping.
            .child(crate::motion::presence("picked-badge", picked, move |t| {
                picked_badge.opacity(t)
            }));
        let meta_font = display.clone();
        right_meta = right_meta.child(
            crate::motion::tween_on("meta-ink", is_selected, move |t| {
                div()
                    .font_family(meta_font)
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(mix(meta_inks.0, meta_inks.1, t))
                    .whitespace_nowrap()
                    .child(dur_label)
            })
            .duration(crate::motion::MotionSpec::SELECT_SLIDE),
        );

        let thumb_bg = if matte {
            theme.fg0.opacity(0.06)
        } else if dark {
            hexa(0x07090fd8)
        } else {
            hexa(0x0c1320e8)
        };
        let canvas_id = item.id.clone();
        let title = item.title.clone();
        specimen_list = specimen_list.child(
            crate::motion::entrance(
                SharedString::from(format!("studio-row-in-{}", item.id)),
                row.child(
                    crate::motion::tween_on("curve-ink", is_selected, move |t| {
                        div()
                            .w(px(124.0))
                            .h(px(40.0))
                            .flex_shrink_0()
                            .rounded(px(if matte { 6.0 } else { 11.0 }))
                            .bg(thumb_bg)
                            .border_1()
                            .border_color(mix(thumb_borders.0, thumb_borders.1, t))
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(render_specimen_canvas(
                                &canvas_id,
                                idx,
                                mix(curve_inks.0, curve_inks.1, t),
                                false,
                                0.72,
                                false,
                                124.0,
                                40.0,
                            ))
                    })
                    .duration(crate::motion::MotionSpec::SELECT_SLIDE),
                )
                .child(
                    crate::motion::tween_on("title-ink", is_selected, move |t| {
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .font_family(display)
                            .text_size(px(15.5))
                            .font_weight(if t >= 0.5 {
                                FontWeight::BOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(mix(title_inks.0, title_inks.1, t))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(title)
                    })
                    .duration(crate::motion::MotionSpec::SELECT_SLIDE),
                )
                .child(right_meta),
            )
            .duration(crate::motion::MotionSpec::ITEM_ENTER)
            .rise(crate::motion::MotionSpec::ITEM_RISE_PX)
            .delay(std::time::Duration::from_millis((idx as u64 * 20).min(120))),
        );
    }

    let specimen_list = specimen_list.child(list_collector);

    let selected_idx = filtered
        .iter()
        .position(|i| i.id == selected_item.id)
        .unwrap_or(0);
    let selected_picked = state.studio_picks.iter().any(|p| p == &selected_item.id);
    let split_desktop = window_w >= 920.0;
    let monitor = render_specimen_monitor(
        state,
        selected_item,
        selected_idx,
        selected_picked,
        split_desktop,
        theme,
        fonts,
        on_event,
    );
    // Picking another row fades its preview in instead of swapping it in one frame.
    let monitor = crate::motion::entrance(
        SharedString::from(format!("studio-monitor-{}", selected_item.id)),
        monitor,
    );

    if split_desktop {
        let content_w = (window_w - gutter * 2.0).max(600.0);
        let gap = if window_w >= 1200.0 { 40.0 } else { 24.0 };
        let left_w = ((content_w - gap) * 0.346).clamp(320.0, 456.0);
        let split = div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_row()
            .items_stretch()
            .gap(px(gap))
            .child(
                div()
                    .w(px(left_w))
                    .flex_shrink_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("studio-specimen-list-scroll")
                            .flex_1()
                            .min_h(px(0.0))
                            .w_full()
                            .overflow_y_scroll()
                            .child(specimen_list),
                    ),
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
            .gap(px(20.0))
            .child(monitor)
            .child(specimen_list);
        div().w_full().flex().flex_col().child(cat_bar).child(split)
    }
}

fn monitor_backdrop_colors(item: &StudioLibraryItem) -> (Hsla, Hsla, Hsla) {
    if crate::theme::matte_look() {
        // Matte look: one neutral dark screen for every tool, with a white drawing.
        return (hex(0x18181a), hex(0x111112), hex(0xededf0));
    }
    match item.category.to_ascii_lowercase().as_str() {
        "audio" => (hex(0x07171a), hex(0x050a11), hex(0x52e2b5)),
        "look" => (hex(0x161214), hex(0x07090f), hex(0x7cc4ff)),
        "illustration" => (hex(0x161412), hex(0x090b10), hex(0x9bc4f2)),
        "type" => (hex(0x0b1322), hex(0x050810), hex(0x88d2ff)),
        "product" => (hex(0x0a1624), hex(0x060a12), hex(0x76c8ff)),
        _ => (hex(0x0b172b), hex(0x050811), hex(0x84ceff)),
    }
}

/// The preview of the chosen tool, and below it the speed control and the two actions.
/// `fill` makes the preview take the free height (the two-column desktop layout).
#[allow(clippy::too_many_arguments)]
fn render_specimen_monitor<F>(
    state: &AppState,
    item: &StudioLibraryItem,
    curve_idx: usize,
    picked: bool,
    fill: bool,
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
    let on_speed = on_event;
    let dark = theme.mode.is_dark();
    let speed = state.studio_speed_pct.clamp(50, 200);
    let speed_frac = ((speed as f32) - 50.0) / 150.0;
    let use_label = format!("Use in {}", state.project.title);
    let base_dur = specimen_duration_secs(item);
    let (is_playing, progress) =
        sample_specimen_playback(&item.id, speed, base_dur, state.settings.reduce_motion);
    let (bg_top, bg_bot, stroke_color) = monitor_backdrop_colors(item);

    let matte = crate::theme::matte_look();
    let lens_mat = OpticalMaterial::SoftCapLens { sapphire: true };
    let replay_pill = liquid_glass_stage_pod(theme, 999.0)
        .id("studio-replay-preview")
        .h(px(48.0))
        .pl(px(7.0))
        .pr(px(18.0))
        .gap(px(11.0))
        .cursor_pointer()
        .child(crate::components::control_wash(999.0, false, theme))
        .on_click(move |_, window, cx| {
            trigger_specimen_replay(&replay_id);
            on_replay(StudioEvent::SelectSpecimen(replay_id.clone()), window, cx);
            window.refresh();
        })
        .child(
            div()
                .w(px(34.0))
                .h(px(34.0))
                .rounded(px(999.0))
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .when(!matte, |el| {
                    el.shadow(optical_drop_shadows(lens_mat, false, theme))
                        .child(optical_surface_backdrop(lens_mat, 999.0, theme))
                        .child(play_prism_mark(hex(0xffffff), is_playing))
                })
                // Matte look: a bare play mark that folds into pause bars, with no disc.
                .when(matte, |el| {
                    el.child(crate::components::play_morph_mark(
                        "studio-replay-mark",
                        hex(0xffffff),
                        is_playing,
                        14.0,
                    ))
                }),
        )
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(13.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hex(0xf4f8ff))
                .whitespace_nowrap()
                .child(crate::motion::text_swap(
                    "studio-replay-words",
                    if is_playing {
                        "Playing"
                    } else {
                        "Replay preview"
                    },
                )),
        );

    let pad = if fill { 36.0 } else { 22.0 };
    let title_size = if fill { 40.0 } else { 26.0 };
    let mut preview = div()
        .w_full()
        .rounded(px(if matte { 10.0 } else { 24.0 }))
        .relative()
        .overflow_hidden()
        .bg(linear_gradient(
            155.0,
            linear_color_stop(bg_top, 0.0),
            linear_color_stop(bg_bot, 1.0),
        ))
        .border_1()
        .border_color(if matte {
            gpui::transparent_black()
        } else if dark {
            hexa(0xffffff22)
        } else {
            hexa(0x12161f2c)
        })
        // Soft light from the top-left corner.
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(24.0))
                .bg(linear_gradient(
                    135.0,
                    linear_color_stop(stroke_color.opacity(if matte { 0.0 } else { 0.16 }), 0.0),
                    linear_color_stop(stroke_color.opacity(0.0), 0.62),
                )),
        )
        // The moving artwork of this tool, clear of the title and the replay pill.
        .child(
            div()
                .absolute()
                .inset_0()
                .px(px(pad + 4.0))
                .pt(px(pad + title_size * 1.3 + 70.0))
                .pb(px(96.0))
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
        .child(
            div()
                .absolute()
                .left(px(pad))
                .right(px(pad))
                .top(px(pad - 6.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(title_size))
                        .font_weight(FontWeight::EXTRA_BOLD)
                        .text_color(hex(0xf6f9ff))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(item.title.clone()),
                )
                .child(
                    div()
                        .text_size(px(14.0))
                        .text_color(hexa(0xd8e5f7b8))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(item.summary.clone()),
                ),
        )
        .child(
            div()
                .absolute()
                .left(px(24.0))
                .bottom(px(24.0))
                .child(replay_pill),
        );
    preview = if fill {
        preview.flex_1().min_h(px(240.0))
    } else {
        preview.h(px(320.0))
    };

    let speed_block = div()
        .flex_1()
        .min_w(px(0.0))
        .max_w(px(480.0))
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child("Speed"),
                )
                .child(
                    div()
                        .font_family(fonts.display.clone())
                        .text_size(px(13.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(if crate::theme::matte_look() {
                            theme.fg1
                        } else if dark {
                            hex(0x8ac8ff)
                        } else {
                            theme.accent
                        })
                        .child(format!(
                            "{:.2}x   {:.2}s",
                            speed as f32 / 100.0,
                            base_dur / (speed as f32 / 100.0)
                        )),
                ),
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
        ));

    let actions = div()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            crystal_button(
                SharedString::from(format!("studio-pick-{pick_id}")),
                if picked { "Picked" } else { "Pick" },
                if picked {
                    CrystalTone::SeaGlass
                } else {
                    CrystalTone::Neutral
                },
                50.0,
                theme,
            )
            .px(px(22.0))
            .on_click(move |_, window, cx| {
                on_pick(StudioEvent::TogglePick(pick_id.clone()), window, cx);
            }),
        )
        .child(
            render_use_in_project_cta(
                ElementId::Name(SharedString::from(format!("studio-ask-{id}"))),
                use_label,
                theme,
                fonts,
            )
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
        );

    let tray = if fill {
        studio_panel(theme, 22.0)
            .w_full()
            .min_h(px(110.0))
            .px(px(26.0))
            .py(px(20.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(28.0))
            .child(speed_block)
            .child(actions)
    } else {
        studio_panel(theme, 22.0)
            .w_full()
            .p(px(20.0))
            .flex()
            .flex_col()
            .gap(px(18.0))
            .child(speed_block)
            .child(actions)
    };

    let mut column = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(if fill { 26.0 } else { 16.0 }));
    if fill {
        column = column.flex_1().min_h(px(0.0));
    }
    column.child(preview).child(tray)
}

/// The blue "Use in <video>" button under the Studio preview.
fn render_use_in_project_cta(
    id: ElementId,
    label: String,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> gpui::Stateful<Div> {
    let mat = OpticalMaterial::AuroFlow(CrystalTone::Sapphire);
    if crate::theme::matte_look() {
        // Matte look: the one filled action on this screen, a flat block in the ink color.
        return div()
            .id(id)
            .h(px(40.0))
            .max_w(px(320.0))
            .px(px(16.0))
            .rounded(px(8.0))
            .relative()
            .bg(theme.fg0)
            .text_color(theme.bg0)
            .font_family(fonts.display.clone())
            .text_size(px(13.5))
            .font_weight(FontWeight::BOLD)
            .whitespace_nowrap()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .child(crate::components::control_wash(8.0, true, theme))
            .child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(label),
            );
    }
    div()
        .id(id)
        .h(px(50.0))
        .max_w(px(320.0))
        .px(px(22.0))
        .rounded(px(999.0))
        .relative()
        .shadow(optical_drop_shadows(mat, true, theme))
        .text_color(theme.sapphire_ink)
        .font_family(fonts.display.clone())
        .text_size(px(14.5))
        .font_weight(FontWeight::BOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .cursor_pointer()
        .child(optical_surface_backdrop(mat, 999.0, theme))
        .child(crate::components::control_wash(999.0, false, theme))
        .child(start_diamond_mark(11.0, theme.sapphire_ink))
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
            paint_dot(
                spot_x,
                spot_y,
                if hero { 4.5 } else { 2.2 },
                hex(0xffffff),
                window,
            );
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
            paint_dot(
                x0 + span_x * 0.28,
                y0 + span_y * 0.08,
                node_r,
                color.opacity(0.65),
                window,
            );
            paint_dot(
                x0 + span_x * 0.68,
                y0 + span_y * 0.96,
                node_r,
                color.opacity(0.65),
                window,
            );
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
