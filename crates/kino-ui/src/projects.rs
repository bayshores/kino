//! Unified Home Pull-Up Videos Vault (`H2-v2`) and standalone Projects contact sheet.
//!
//! Eliminates repetitive 3-button strips on every card, zero 1px hairline divider strips,
//! zero magnifying-glass icons, and zero gray terminal metadata strips. Uses calm brushed
//! obsidian metal filter pickers and Tahoe Liquid Glass visual poster cards.

use gpui::{
    App, Div, FontWeight, SharedString, Stateful, Window, div, hsla, linear_color_stop,
    linear_gradient, prelude::*, px,
};

use crate::components::{
    CrystalTone, chevron_down_mark, compact_button, crystal_button, glass_shadows,
    liquid_glass_sheet, machined_well, segment_item, segmented_control,
};
use crate::input::render_editable_line;
use crate::state::{AppState, GoYourVideo, ProjectMeta, ProjectsFilter, format_short_time};
use crate::theme::{BundledFonts, Geometry, KinoTheme};

/// Interactive events emitted by the Videos Vault and `Projects` view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectsEvent {
    SetTrashTab(bool),
    SetFilter(ProjectsFilter),
    FocusSearch,
    ClearSearch,
    NewVideo,
    CloseVault,
    OpenProject(String),
    DuplicateProject(String),
    TrashProject(String),
    RestoreProject(String),
    DeleteProjectForever(String),
}

/// Renders the standalone `Projects` screen with default GPUI action dispatch.
pub fn render_projects(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
) -> Div {
    render_projects_with(state, theme, fonts, window_w, |event, window, cx| {
        if matches!(
            event,
            ProjectsEvent::NewVideo | ProjectsEvent::OpenProject(_) | ProjectsEvent::CloseVault
        ) {
            window.dispatch_action(Box::new(GoYourVideo), cx);
        }
    })
}

/// Renders the standalone `Projects` screen on pure obsidian ground (no Blender backdrop).
pub fn render_projects_with<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    on_event: F,
) -> Div
where
    F: Fn(ProjectsEvent, &mut Window, &mut App) + Clone + 'static,
{
    render_vault_contents(state, theme, fonts, window_w, false, on_event)
        .size_full()
        .bg(theme.bg0)
}

/// Renders the spring-animated Pull-Up Tahoe Liquid Glass Videos Vault sheet (`02 Unified Home`)
/// rising smoothly (`vault_t in [0.0, 1.0]`) over the softly dimmed Unified Home stage.
pub fn render_home_vault_sheet<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    window_h: f32,
    vault_t: f32,
    on_event: F,
) -> Stateful<Div>
where
    F: Fn(ProjectsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let t = vault_t.clamp(0.0, 1.0);
    let rise_px = (1.0 - t) * 72.0;
    let gutter = Geometry::gutter_for_width(window_w);
    let sheet_w = (window_w - gutter * 2.0).clamp(320.0, 1260.0);
    let sheet_h = (window_h - Geometry::TOPBAR_H - 36.0).max(320.0);
    let on_dismiss = on_event.clone();

    div()
        .id("home-vault-backdrop")
        .absolute()
        .inset_0()
        .bg(theme.modal_backdrop().opacity(t * 0.72))
        .pt(px(Geometry::TOPBAR_H + 16.0))
        .px(px(gutter))
        .pb(px(20.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_end()
        .on_click(move |_, window, cx| {
            on_dismiss(ProjectsEvent::CloseVault, window, cx);
        })
        .child(
            liquid_glass_sheet(theme, 26.0)
                .id("home-vault-sheet")
                .w(px(sheet_w))
                .h(px(sheet_h))
                .mt(px(rise_px))
                .opacity(t)
                .overflow_hidden()
                .flex()
                .flex_col()
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                })
                .child(render_vault_contents(
                    state, theme, fonts, sheet_w, true, on_event,
                )),
        )
}

fn render_vault_contents<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    container_w: f32,
    is_sheet: bool,
    on_event: F,
) -> Div
where
    F: Fn(ProjectsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let gutter = if is_sheet {
        26.0
    } else {
        Geometry::gutter_for_width(container_w)
    };
    let narrow = container_w < Geometry::BREAKPOINT_MEDIUM;
    let filter = if state.projects_trash_tab {
        ProjectsFilter::Trash
    } else {
        state.projects_filter
    };
    let showing_trash = filter == ProjectsFilter::Trash;
    let query = state.projects_query.trim().to_ascii_lowercase();

    let is_test_project = |p: &ProjectMeta| {
        let low = p.title.trim().to_ascii_lowercase();
        low == "verification"
            || low.ends_with(" verification")
            || low == "motion study"
            || low.contains("smoke")
            || low.contains("fixture")
    };

    let mine_count = state
        .projects
        .iter()
        .filter(|p| !p.trashed && !is_test_project(p))
        .count();
    let test_count = state
        .projects
        .iter()
        .filter(|p| !p.trashed && is_test_project(p))
        .count();
    let trash_count = state.projects.iter().filter(|p| p.trashed).count();

    let mut visible: Vec<&ProjectMeta> = state
        .projects
        .iter()
        .filter(|p| match filter {
            ProjectsFilter::Mine => !p.trashed && !is_test_project(p),
            ProjectsFilter::Tests => !p.trashed && is_test_project(p),
            ProjectsFilter::Trash => p.trashed,
        })
        .filter(|p| query.is_empty() || p.title.to_ascii_lowercase().contains(&query))
        .collect();

    visible.sort_by(|a, b| {
        let a_curr = !a.trashed && a.id == state.project.id;
        let b_curr = !b.trashed && b.id == state.project.id;
        b_curr
            .cmp(&a_curr)
            .then_with(|| b.updated_label.cmp(&a.updated_label))
            .then_with(|| a.title.cmp(&b.title))
    });

    let trash_label = if trash_count > 0 {
        format!("Trash ({trash_count})")
    } else {
        "Trash".to_string()
    };

    let on_mine = on_event.clone();
    let on_tests = on_event.clone();
    let on_trash = on_event.clone();
    let on_search = on_event.clone();
    let on_clear_search = on_event.clone();
    let on_new = on_event.clone();
    let on_close = on_event.clone();

    let mut seg_items = vec![
        segment_item(
            "projects-tab-mine",
            format!("Mine ({mine_count})"),
            filter == ProjectsFilter::Mine,
            theme,
        )
        .on_click(move |_, window, cx| {
            on_mine(ProjectsEvent::SetFilter(ProjectsFilter::Mine), window, cx);
        }),
    ];
    if test_count > 0 || filter == ProjectsFilter::Tests {
        seg_items.push(
            segment_item(
                "projects-tab-tests",
                format!("Tests ({test_count})"),
                filter == ProjectsFilter::Tests,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_tests(ProjectsEvent::SetFilter(ProjectsFilter::Tests), window, cx);
            }),
        );
    }
    seg_items.push(
        segment_item("projects-tab-trash", trash_label, showing_trash, theme).on_click(
            move |_, window, cx| {
                on_trash(ProjectsEvent::SetFilter(ProjectsFilter::Trash), window, cx);
            },
        ),
    );
    let switcher = segmented_control(seg_items, theme);

    // Plain name filter well (zero magnifying-glass / lens icon!)
    let has_query = !state.projects_query.trim().is_empty();
    let mut search_box = machined_well(theme, 999.0)
        .id("projects-search-box")
        .w(px(if narrow { 170.0 } else { 220.0 }))
        .h(px(Geometry::BTN_H))
        .px(px(14.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .cursor_text()
        .on_click(move |_, window, cx| {
            on_search(ProjectsEvent::FocusSearch, window, cx);
        })
        .child(render_editable_line(
            &state.projects_query,
            "Filter by name...",
            false,
            theme.fg2,
            theme,
        ));
    if has_query {
        search_box = search_box.child(
            compact_button("projects-search-clear", "Clear", false, theme)
                .h(px(24.0))
                .px(px(8.0))
                .on_click(move |_, window, cx| {
                    on_clear_search(ProjectsEvent::ClearSearch, window, cx);
                }),
        );
    }

    let mut controls_group = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(search_box)
        .child(switcher);

    if is_sheet {
        controls_group = controls_group.child(
            crystal_button(
                "projects-close-vault",
                "Back to stage",
                CrystalTone::Neutral,
                Geometry::BTN_H,
                theme,
            )
            .child(chevron_down_mark(theme.fg1))
            .on_click(move |_, window, cx| {
                on_close(ProjectsEvent::CloseVault, window, cx);
            }),
        );
    } else {
        controls_group = controls_group.child(
            crystal_button(
                "projects-new-video",
                "New video",
                CrystalTone::Sapphire,
                Geometry::BTN_H,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_new(ProjectsEvent::NewVideo, window, cx);
            }),
        );
    }

    let heading_group = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(22.0))
                .font_weight(FontWeight::BOLD)
                .text_color(theme.fg0)
                .child("Your videos"),
        );

    let header = if narrow {
        div()
            .w_full()
            .px(px(gutter))
            .pt(px(20.0))
            .pb(px(14.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(heading_group)
            .child(controls_group)
    } else {
        div()
            .w_full()
            .px(px(gutter))
            .pt(px(if is_sheet { 22.0 } else { Geometry::SETTINGS_TOP_PAD }))
            .pb(px(18.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(heading_group)
            .child(controls_group)
    };

    let cols = if container_w >= 1040.0 {
        3
    } else if container_w >= Geometry::BREAKPOINT_MEDIUM {
        2
    } else {
        1
    };

    let body = if visible.is_empty() {
        render_empty_state(showing_trash, theme, fonts, on_event)
    } else {
        let mut grid = div().w_full().flex().flex_col().gap(px(18.0));
        for chunk in visible.chunks(cols) {
            let mut row = div().w_full().flex().flex_row().gap(px(18.0));
            for project in chunk {
                let is_current = !project.trashed && project.id == state.project.id;
                row = row.child(render_project_card(
                    project,
                    is_current,
                    theme,
                    fonts,
                    on_event.clone(),
                ));
            }
            for _ in chunk.len()..cols {
                row = row.child(div().flex_1().min_w(px(0.0)));
            }
            grid = grid.child(row);
        }
        grid
    };

    div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .text_color(theme.fg0)
        .font_family(fonts.ui_sans.clone())
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(header)
        .child(
            div()
                .id("projects-scroll")
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .overflow_y_scroll()
                .px(px(gutter))
                .pb(px(26.0))
                .child(body),
        )
}

fn render_empty_state<F>(
    showing_trash: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(ProjectsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut box_el = div()
        .w_full()
        .py(px(56.0))
        .flex()
        .flex_col()
        .items_start()
        .gap(px(10.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(20.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .child(if showing_trash {
                    "Trash is empty."
                } else {
                    "No videos yet."
                }),
        )
        .child(
            div()
                .text_size(px(Geometry::TEXT_BODY))
                .text_color(theme.fg1)
                .child(if showing_trash {
                    "Trashed videos stay here until you restore or delete them."
                } else {
                    "Describe your opening scene on Home to start a new video."
                }),
        );

    if !showing_trash {
        box_el = box_el.child(
            div().pt(px(8.0)).child(
                crystal_button(
                    "projects-empty-new",
                    "New video",
                    CrystalTone::Sapphire,
                    Geometry::BTN_H,
                    theme,
                )
                .on_click(move |_, window, cx| {
                    on_event(ProjectsEvent::NewVideo, window, cx);
                }),
            ),
        );
    }

    box_el
}

fn render_project_card<F>(
    project: &ProjectMeta,
    is_current: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(ProjectsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let duration_text = format_short_time(project.duration_secs);
    let meta_text = format!(
        "{}, {}, {}",
        duration_text, project.aspect_label, project.updated_label
    );

    let is_portrait = project.height > project.width;
    let (frame_w, frame_h) = if is_portrait {
        (78.0, 122.0)
    } else if project.width == project.height {
        (108.0, 108.0)
    } else {
        (196.0, 110.0)
    };
    let open_poster_id = project.id.clone();
    let on_poster_open = on_event.clone();
    let can_click_open = !project.trashed;

    let mut poster = div()
        .id(SharedString::from(format!("proj-poster-{}", project.id)))
        .w_full()
        .h(px(164.0))
        .rounded(px(14.0))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(theme.metal_top, 0.0),
            linear_color_stop(theme.metal_bottom, 1.0),
        ))
        .border_1()
        .border_color(if is_current {
            theme.sapphire_rim
        } else {
            theme.metal_rim
        })
        .shadow(glass_shadows(
            is_current.then_some(theme.sapphire_glow.opacity(0.5)),
            false,
            theme,
        ))
        .relative()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .when(can_click_open, |el| {
            el.cursor_pointer()
                .hover(|s| s.opacity(0.95))
                .on_click(move |_, window, cx| {
                    on_poster_open(ProjectsEvent::OpenProject(open_poster_id.clone()), window, cx);
                })
        })
        .child(
            // Sculpted cinema preview frame
            div()
                .w(px(frame_w))
                .h(px(frame_h))
                .rounded(px(8.0))
                .bg(linear_gradient(
                    145.0,
                    linear_color_stop(theme.bg1, 0.0),
                    linear_color_stop(theme.bg0, 1.0),
                ))
                .border_1()
                .border_color(if is_current {
                    theme.sapphire_rim
                } else {
                    theme.glass_rim.opacity(0.6)
                })
                .flex()
                .flex_col()
                .justify_between()
                .p(px(10.0))
                .child(
                    div()
                        .w(px(if is_portrait { 22.0 } else { 40.0 }))
                        .h(px(3.0))
                        .rounded(px(999.0))
                        .bg(if is_current {
                            theme.accent
                        } else {
                            theme.fg2.opacity(0.5)
                        }),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .w(gpui::relative(0.62))
                                .h(px(5.0))
                                .rounded(px(999.0))
                                .bg(theme.fg0.opacity(0.18)),
                        )
                        .child(
                            div()
                                .w(gpui::relative(0.38))
                                .h(px(4.0))
                                .rounded(px(999.0))
                                .bg(theme.fg1.opacity(0.16)),
                        ),
                ),
        )
        .child(
            div()
                .absolute()
                .right(px(10.0))
                .bottom(px(10.0))
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(999.0))
                .bg(theme.glass_bottom)
                .border_1()
                .border_color(theme.glass_rim)
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg0)
                .child(duration_text),
        );

    if is_current {
        poster = poster.child(
            div()
                .absolute()
                .left(px(10.0))
                .top(px(10.0))
                .px(px(9.0))
                .py(px(3.0))
                .rounded(px(999.0))
                .bg(theme.sapphire_top)
                .border_1()
                .border_color(theme.sapphire_rim)
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.sapphire_ink)
                .child("Current"),
        );
    }

    let id = project.id.clone();
    let footer_actions = if project.trashed {
        let restore_id = id.clone();
        let delete_id = id.clone();
        let on_restore = on_event.clone();
        let on_delete = on_event;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(
                crystal_button(
                    SharedString::from(format!("proj-restore-{id}")),
                    "Restore",
                    CrystalTone::SeaGlass,
                    28.0,
                    theme,
                )
                .px(px(10.0))
                .on_click(move |_, window, cx| {
                    on_restore(ProjectsEvent::RestoreProject(restore_id.clone()), window, cx);
                }),
            )
            .child(
                crystal_button(
                    SharedString::from(format!("proj-delete-{id}")),
                    "Delete",
                    CrystalTone::Neutral,
                    28.0,
                    theme,
                )
                .px(px(10.0))
                .on_click(move |_, window, cx| {
                    on_delete(
                        ProjectsEvent::DeleteProjectForever(delete_id.clone()),
                        window,
                        cx,
                    );
                }),
            )
    } else {
        let open_id = id.clone();
        let dup_id = id.clone();
        let trash_id = id.clone();
        let on_open = on_event.clone();
        let on_dup = on_event.clone();
        let on_trash = on_event;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .id(SharedString::from(format!("proj-dup-{id}")))
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(999.0))
                    .flex()
                    .items_center()
                    .text_size(px(11.5))
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|s| s.text_color(hsla(0.0, 0.0, 1.0, 0.92)))
                    .on_click(move |_, window, cx| {
                        on_dup(ProjectsEvent::DuplicateProject(dup_id.clone()), window, cx);
                    })
                    .child("Copy"),
            )
            .child(
                div()
                    .id(SharedString::from(format!("proj-trash-{id}")))
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(999.0))
                    .flex()
                    .items_center()
                    .text_size(px(11.5))
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(|s| s.text_color(hsla(0.0, 0.0, 1.0, 0.92)))
                    .on_click(move |_, window, cx| {
                        on_trash(ProjectsEvent::TrashProject(trash_id.clone()), window, cx);
                    })
                    .child("Trash"),
            )
            .child(
                crystal_button(
                    SharedString::from(format!("proj-open-{id}")),
                    "Open",
                    if is_current {
                        CrystalTone::Sapphire
                    } else {
                        CrystalTone::Neutral
                    },
                    28.0,
                    theme,
                )
                .px(px(11.0))
                .on_click(move |_, window, cx| {
                    on_open(ProjectsEvent::OpenProject(open_id.clone()), window, cx);
                }),
            )
    };

    div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(poster)
        .child(
            div()
                .w_full()
                .px(px(2.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .w_full()
                                .font_family(fonts.display.clone())
                                .text_size(px(14.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.fg0)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(project.title.clone()),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_size(px(12.0))
                                .text_color(theme.fg1)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(meta_text),
                        ),
                )
                .child(footer_actions),
        )
}
