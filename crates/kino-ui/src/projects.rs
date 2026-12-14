//! Secondary Screen 1: Projects grid (`Active` / `Trash`, poster cards, and `New video`).
//!
//! Uses the exact stage horizontal gutter (`Geometry::gutter_for_width`), keeps window chrome
//! fixed while scrolling only the inner grid container, omits placeholder "New project" tiles,
//! and formats metadata with commas (never dot separators).

use gpui::{App, Div, FontWeight, SharedString, Window, div, prelude::*, px};

use crate::components::{
    ChipTone, badge_chip, compact_button, hairline_divider, segment_item, segmented_control,
    solid_button,
};
use crate::input::{input_border_color, render_editable_line};
use crate::state::{AppState, GoYourVideo, ProjectMeta, ProjectsFilter, format_short_time};
use crate::theme::{BundledFonts, Geometry, KinoTheme};

/// Interactive events emitted by the `Projects` screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectsEvent {
    SetTrashTab(bool),
    SetFilter(ProjectsFilter),
    FocusSearch,
    ClearSearch,
    NewVideo,
    OpenProject(String),
    DuplicateProject(String),
    TrashProject(String),
    RestoreProject(String),
    DeleteProjectForever(String),
}

/// Renders the `Projects` screen with default GPUI action dispatch.
pub fn render_projects(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
) -> Div {
    render_projects_with(state, theme, fonts, window_w, |event, window, cx| {
        if matches!(
            event,
            ProjectsEvent::NewVideo | ProjectsEvent::OpenProject(_)
        ) {
            window.dispatch_action(Box::new(GoYourVideo), cx);
        }
    })
}

/// Renders the `Projects` screen and routes interactive clicks through `on_event`.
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
    let gutter = Geometry::gutter_for_width(window_w);
    let narrow = window_w < Geometry::BREAKPOINT_MEDIUM;
    let filter = if state.projects_trash_tab {
        ProjectsFilter::Trash
    } else {
        state.projects_filter
    };
    let showing_trash = filter == ProjectsFilter::Trash;
    let query = state.projects_query.trim().to_ascii_lowercase();

    let is_test_project = |p: &ProjectMeta| {
        let trimmed = p.title.trim();
        let low = trimmed.to_ascii_lowercase();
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

    // Keep the currently open project first, then newest updated projects at the top.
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

    let mut seg_items = vec![
        segment_item("projects-tab-mine", "Mine", filter == ProjectsFilter::Mine, theme)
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

    let has_query = !state.projects_query.trim().is_empty();
    let mut search_box = div()
        .id("projects-search-box")
        .w(px(if narrow { 180.0 } else { 230.0 }))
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
        .gap(px(6.0))
        .cursor_text()
        .on_click(move |_, window, cx| {
            on_search(ProjectsEvent::FocusSearch, window, cx);
        })
        .child(render_editable_line(
            &state.projects_query,
            "Search videos...",
            false,
            theme.fg2,
            theme,
        ));
    if has_query {
        search_box = search_box.child(
            compact_button("projects-search-clear", "Clear", false, theme).on_click(
                move |_, window, cx| {
                    on_clear_search(ProjectsEvent::ClearSearch, window, cx);
                },
            ),
        );
    }

    let new_video_btn =
        solid_button("projects-new-video", "New video", true, theme)
            .h(px(Geometry::BTN_H))
            .on_click(move |_, w, cx| {
                on_new(ProjectsEvent::NewVideo, w, cx);
            });

    let mut heading_group = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_SECTION))
                .font_weight(FontWeight::BOLD)
                .text_color(theme.fg0)
                .child("Projects"),
        );

    let visible_count = match filter {
        ProjectsFilter::Mine => mine_count,
        ProjectsFilter::Tests => test_count,
        ProjectsFilter::Trash => trash_count,
    };
    if visible_count > 0 {
        heading_group = heading_group.child(badge_chip(
            format!("{visible_count}"),
            ChipTone::Neutral,
            theme,
            fonts,
        ));
    }

    let controls_group = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(search_box)
        .child(switcher)
        .child(new_video_btn);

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
            .pt(px(Geometry::SETTINGS_TOP_PAD))
            .pb(px(16.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(heading_group)
            .child(controls_group)
    };

    let cols = if window_w >= 1200.0 {
        3
    } else if window_w >= Geometry::BREAKPOINT_MEDIUM {
        2
    } else {
        1
    };

    let body = if visible.is_empty() {
        render_empty_state(showing_trash, theme, fonts, on_event)
    } else {
        let mut grid = div().w_full().flex().flex_col().gap(px(16.0));
        for chunk in visible.chunks(cols) {
            let mut row = div().w_full().flex().flex_row().gap(px(16.0));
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
        .size_full()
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
                .id("projects-scroll")
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .overflow_y_scroll()
                .px(px(gutter))
                .py(px(18.0))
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
        .py(px(48.0))
        .flex()
        .flex_col()
        .items_start()
        .gap(px(10.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_CHOICE_TITLE))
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
                    "Start a new video to open the stage and describe what you want."
                }),
        );

    if !showing_trash {
        box_el = box_el.child(
            div().pt(px(6.0)).child(
                solid_button("projects-empty-new", "New video", false, theme).on_click(
                    move |_, window, cx| {
                        on_event(ProjectsEvent::NewVideo, window, cx);
                    },
                ),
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
    let border_color = if is_current {
        theme.cta_sapphire_border
    } else {
        theme.line
    };
    let duration_text = format_short_time(project.duration_secs);
    let meta_text = format!(
        "{}, {}, {}",
        duration_text, project.aspect_label, project.updated_label
    );

    let is_portrait = project.height > project.width;
    let (frame_w, frame_h, aspect_tag) = if is_portrait {
        (76.0, 118.0, "9:16")
    } else if project.width == project.height {
        (100.0, 100.0, "1:1")
    } else {
        (182.0, 102.0, "16:9")
    };
    let res_label = if is_portrait {
        format!("{}p", project.width)
    } else {
        format!("{}x{}", project.width, project.height)
    };
    let open_poster_id = project.id.clone();
    let on_poster_open = on_event.clone();
    let can_click_open = !project.trashed;

    let stage_accent = if is_current {
        theme.cta_sapphire_bg
    } else {
        theme.dock_pill_active
    };

    let mut poster = div()
        .id(SharedString::from(format!("proj-poster-{}", project.id)))
        .w_full()
        .h(px(156.0))
        .rounded_t(px(Geometry::RADIUS_CARD - 1.0))
        .bg(theme.well)
        .border_b_1()
        .border_color(theme.line_soft)
        .relative()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .when(can_click_open, |el| {
            el.cursor_pointer().on_click(move |_, window, cx| {
                on_poster_open(ProjectsEvent::OpenProject(open_poster_id.clone()), window, cx);
            })
        })
        .child(
            div()
                .w(px(frame_w))
                .h(px(frame_h))
                .rounded(px(10.0))
                .bg(theme.bg0)
                .border_1()
                .border_color(if is_current {
                    theme.cta_sapphire_border
                } else {
                    theme.line
                })
                .flex()
                .flex_col()
                .justify_between()
                .p(px(10.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .w(px(if is_portrait { 18.0 } else { 30.0 }))
                                .h(px(4.0))
                                .rounded(px(999.0))
                                .bg(stage_accent),
                        )
                        .child(
                            div()
                                .font_family(fonts.mono.clone())
                                .text_size(px(10.0))
                                .text_color(theme.fg2)
                                .child(aspect_tag),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .w(gpui::relative(0.68))
                                .h(px(6.0))
                                .rounded(px(999.0))
                                .bg(theme.dock_pill_hover),
                        )
                        .child(
                            div()
                                .font_family(fonts.mono.clone())
                                .text_size(px(10.0))
                                .text_color(theme.fg2)
                                .whitespace_nowrap()
                                .child(res_label),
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
                .bg(theme.tahoe_glass_bg)
                .border_1()
                .border_color(theme.tahoe_glass_border)
                .font_family(fonts.mono.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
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
                .bg(theme.cta_sapphire_bg)
                .border_1()
                .border_color(theme.cta_sapphire_border)
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.cta_sapphire_fg)
                .child("Current"),
        );
    }

    let actions = build_card_actions(project, is_current, theme, on_event);

    div()
        .flex_1()
        .min_w(px(0.0))
        .rounded(px(Geometry::RADIUS_CARD))
        .bg(theme.bg1)
        .border_1()
        .border_color(border_color)
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(poster)
        .child(
            div()
                .w_full()
                .p(px(Geometry::INSET))
                .flex()
                .flex_col()
                .gap(px(Geometry::GAP))
                .child(
                    div()
                        .w_full()
                        .font_family(fonts.display.clone())
                        .text_size(px(Geometry::TEXT_ROW_TITLE))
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
                        .font_family(fonts.mono.clone())
                        .text_size(px(Geometry::TEXT_MONO_META))
                        .text_color(theme.fg1)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(meta_text),
                )
                .child(actions),
        )
}

fn build_card_actions<F>(
    project: &ProjectMeta,
    is_current: bool,
    theme: &KinoTheme,
    on_event: F,
) -> Div
where
    F: Fn(ProjectsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let id = project.id.clone();
    let mut row = div()
        .w_full()
        .pt(px(8.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(Geometry::GAP));

    if project.trashed {
        let restore_id = id.clone();
        let delete_id = id.clone();
        let on_restore = on_event.clone();
        let on_delete = on_event;
        row = row
            .child(
                compact_button(
                    SharedString::from(format!("proj-restore-{id}")),
                    "Restore",
                    false,
                    theme,
                )
                .on_click(move |_, window, cx| {
                    on_restore(ProjectsEvent::RestoreProject(restore_id.clone()), window, cx);
                }),
            )
            .child(
                compact_button(
                    SharedString::from(format!("proj-delete-{id}")),
                    "Delete",
                    false,
                    theme,
                )
                .on_click(move |_, window, cx| {
                    on_delete(
                        ProjectsEvent::DeleteProjectForever(delete_id.clone()),
                        window,
                        cx,
                    );
                }),
            );
    } else {
        let open_id = id.clone();
        let dup_id = id.clone();
        let trash_id = id.clone();
        let on_open = on_event.clone();
        let on_dup = on_event.clone();
        let on_trash = on_event;
        row = row
            .child(
                compact_button(
                    SharedString::from(format!("proj-open-{id}")),
                    "Open",
                    is_current,
                    theme,
                )
                .on_click(move |_, window, cx| {
                    on_open(ProjectsEvent::OpenProject(open_id.clone()), window, cx);
                }),
            )
            .child(
                compact_button(
                    SharedString::from(format!("proj-dup-{id}")),
                    "Duplicate",
                    false,
                    theme,
                )
                .on_click(move |_, window, cx| {
                    on_dup(ProjectsEvent::DuplicateProject(dup_id.clone()), window, cx);
                }),
            )
            .child(
                compact_button(
                    SharedString::from(format!("proj-trash-{id}")),
                    "Trash",
                    false,
                    theme,
                )
                .on_click(move |_, window, cx| {
                    on_trash(ProjectsEvent::TrashProject(trash_id.clone()), window, cx);
                }),
            );
    }

    row
}
