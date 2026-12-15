//! Unified Home Pull-Up Videos Vault (`H2-v2`) and standalone Projects contact sheet.
//!
//! Uses calm brushed-metal filter pickers (`Mine | Tests | Trash`) with `AuroFlow(Sapphire)`
//! active pills, high-opacity frosted backdrop scrims (zero hero bleed-through), and unified
//! `r=20` Tahoe Liquid Glass cinema poster cards with `>=32px` actions and zero wireframe clutter.

use gpui::{
    App, Div, FontWeight, Hsla, SharedString, Stateful, Window, div, linear_color_stop,
    linear_gradient, prelude::*, px,
};

use crate::components::{
    CrystalTone, OpticalMaterial, chevron_down_mark, compact_button, crystal_button,
    machined_well, optical_drop_shadows, optical_surface_backdrop, segment_item, segmented_control,
};
use crate::input::render_editable_line;
use crate::state::{AppState, GoYourVideo, ProjectMeta, ProjectsFilter, format_short_time};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};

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

/// Renders the standalone `Projects` screen on pure obsidian/light ground (no Blender backdrop).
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
    render_projects_with_focus(state, theme, fonts, window_w, false, on_event)
}

/// Renders the standalone `Projects` screen with explicit search-input focus caret state.
pub fn render_projects_with_focus<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    search_focused: bool,
    on_event: F,
) -> Div
where
    F: Fn(ProjectsEvent, &mut Window, &mut App) + Clone + 'static,
{
    render_vault_contents(
        state,
        theme,
        fonts,
        window_w,
        false,
        search_focused,
        on_event,
    )
    .size_full()
    .bg(theme.bg0)
}

/// Renders the spring-animated Pull-Up Tahoe Liquid Glass Videos Vault sheet (`02 Unified Home`)
/// rising smoothly (`vault_t in [0.0, 1.0]`) over a high-opacity frosted backdrop scrim so the
/// Home hero text and composer dock never ghost behind the card grid.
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
    render_home_vault_sheet_with_focus(
        state, theme, fonts, window_w, window_h, vault_t, false, on_event,
    )
}

/// Pull-Up Videos Vault sheet with explicit search-input focus caret state.
#[allow(clippy::too_many_arguments)]
pub fn render_home_vault_sheet_with_focus<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    window_w: f32,
    window_h: f32,
    vault_t: f32,
    search_focused: bool,
    on_event: F,
) -> Stateful<Div>
where
    F: Fn(ProjectsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let t = vault_t.clamp(0.0, 1.0);
    let rise_px = (1.0 - t) * 72.0;
    let gutter = Geometry::gutter_for_width(window_w);
    let sheet_w = (window_w - gutter * 2.0).clamp(320.0, 1280.0);
    let sheet_h = (window_h - Geometry::TOPBAR_H - 32.0).max(320.0);
    let on_dismiss = on_event.clone();

    // High-opacity frosted backdrop scrim tied to `vault_t` so hero SVG & bottom dock fade out
    // completely as the Vault rises (zero ghosting in both Dark and Light modes).
    let scrim_color = match theme.mode {
        ThemeMode::Dark => hexa(0x05070ce6).opacity(t),
        ThemeMode::Light => hexa(0xe8ecf4eb).opacity(t),
    };
    let sheet_backing = match theme.mode {
        ThemeMode::Dark => hexa(0x080c15f5),
        ThemeMode::Light => hexa(0xf7f9fcfc),
    };
    let sheet_mat = OpticalMaterial::LiquidGlass {
        sheet: true,
        over_stage: false,
    };

    div()
        .id("home-vault-backdrop")
        .absolute()
        .inset_0()
        .bg(scrim_color)
        .pt(px(Geometry::TOPBAR_H + 12.0))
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
            div()
                .id("home-vault-sheet")
                .relative()
                .w(px(sheet_w))
                .h(px(sheet_h))
                .mt(px(rise_px))
                .rounded(px(28.0))
                .bg(sheet_backing)
                .shadow(optical_drop_shadows(sheet_mat, true, theme))
                .opacity(t)
                .overflow_hidden()
                .flex()
                .flex_col()
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                })
                .child(optical_surface_backdrop(sheet_mat, 28.0, theme))
                .child(render_vault_contents(
                    state,
                    theme,
                    fonts,
                    sheet_w,
                    true,
                    search_focused,
                    on_event,
                )),
        )
}

/// Converts human-readable relative recency labels (`"Just now"`, `"2 min ago"`, `"Yesterday"`)
/// into approximate seconds ago so projects sort chronologically instead of alphabetically.
fn updated_recency_secs(label: &str) -> u64 {
    let low = label.trim().to_ascii_lowercase();
    if low.is_empty() || low == "just now" || low == "now" || low == "moments ago" {
        return 0;
    }
    if low == "today" {
        return 12 * 3600;
    }
    if low == "yesterday" {
        return 86_400;
    }

    let mut parts = low.split_whitespace();
    let first = parts.next().unwrap_or_default();
    let second = parts.next().unwrap_or_default();

    // Handle compact forms like "5m" / "2h" / "3d" as well as "5 min ago" / "2 hours ago".
    let (num_str, unit) = if second.is_empty() {
        let split_at = first
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(first.len());
        (&first[..split_at], &first[split_at..])
    } else {
        (first, second)
    };

    if let Ok(n) = num_str.parse::<u64>() {
        if unit.starts_with('s') {
            return n;
        }
        if unit.starts_with("mo") {
            return n.saturating_mul(2_592_000);
        }
        if unit.starts_with('m') {
            return n.saturating_mul(60);
        }
        if unit.starts_with('h') {
            return n.saturating_mul(3600);
        }
        if unit.starts_with('d') {
            return n.saturating_mul(86_400);
        }
        if unit.starts_with('w') {
            return n.saturating_mul(604_800);
        }
        if unit.starts_with('y') {
            return n.saturating_mul(31_536_000);
        }
    }

    u64::MAX / 2
}

#[allow(clippy::too_many_arguments)]
fn render_vault_contents<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    container_w: f32,
    is_sheet: bool,
    search_focused: bool,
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
    let compact = container_w < 860.0;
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
            .then_with(|| {
                updated_recency_secs(&a.updated_label).cmp(&updated_recency_secs(&b.updated_label))
            })
            .then_with(|| b.rev.cmp(&a.rev))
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
    let switcher = segmented_control(seg_items, theme).h(px(36.0));

    // Plain name filter well (zero magnifying-glass icon, crisp focus rim & live caret).
    let has_query = !state.projects_query.trim().is_empty();
    let mut search_box = machined_well(theme, 999.0)
        .id("projects-search-box")
        .w(px(if narrow { 170.0 } else { 220.0 }))
        .h(px(36.0))
        .px(px(14.0))
        .when(search_focused, |el| {
            el.border_1().border_color(theme.auro_sapphire_rim)
        })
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
            search_focused,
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
        .flex_wrap()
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
                36.0,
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
                36.0,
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
                .whitespace_nowrap()
                .child("Your videos"),
        );

    let header = if compact {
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

    let cols = if container_w >= 1060.0 {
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
            let mut row = div().w_full().flex().flex_row().items_stretch().gap(px(18.0));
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
                    36.0,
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

/// Deterministic atmospheric cinema poster gradient (zero wireframe skeleton bars, zero purple,
/// zero yellow) so every video card displays rich film-grade art even before a frame is cached.
fn cinema_poster_palette(id: &str, is_current: bool) -> (Hsla, Hsla, Hsla) {
    if is_current {
        return (hex(0x132642), hex(0x09101d), hexa(0x58b2ff38));
    }
    let hash: usize = id
        .bytes()
        .fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));
    match hash % 4 {
        0 => (hex(0x132336), hex(0x0a1019), hexa(0x76b8f22e)),
        1 => (hex(0x122926), hex(0x091313), hexa(0x48dca828)),
        2 => (hex(0x1b212e), hex(0x0c0f17), hexa(0xb6c6dc26)),
        _ => (hex(0x261d17), hex(0x110d0b), hexa(0xf2a14928)),
    }
}

/// Unified `r=20` Tahoe Liquid Glass Vault / Projects poster card.
/// Full-bleed cinema top poster (`h=180px`) with bottom gradient fade into a uniform-height
/// glass footer housing title, metadata, quiet `Copy`/`Trash` pills (with Light-safe hover),
/// and `AuroFlow(Sapphire)` `Open` CTA (`h=34px`).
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
    let meta_text = format!("{}, {}", project.aspect_label, project.updated_label);
    let spec_tag = format!(
        "{}x{}, {} fps",
        project.width, project.height, project.fps
    );

    let is_portrait = project.height > project.width;
    let (frame_w, frame_h) = if is_portrait {
        (72.0, 124.0)
    } else if project.width == project.height {
        (110.0, 110.0)
    } else {
        (188.0, 106.0)
    };

    let (grad_top, grad_bot, aura_tint) = cinema_poster_palette(&project.id, is_current);
    let card_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };
    let card_bg = match theme.mode {
        ThemeMode::Dark => hexa(0x090d16eb),
        ThemeMode::Light => hexa(0xffffffeb),
    };
    let card_border = if is_current {
        theme.auro_sapphire_rim
    } else {
        theme.glass_rim
    };
    let poster_fade_bottom = match theme.mode {
        ThemeMode::Dark => hexa(0x090d16f0),
        ThemeMode::Light => hexa(0x090d1699),
    };

    let open_poster_id = project.id.clone();
    let on_poster_open = on_event.clone();
    let can_click_open = !project.trashed;

    let mut poster = div()
        .id(SharedString::from(format!("proj-poster-{}", project.id)))
        .w_full()
        .h(px(180.0))
        .rounded_t(px(19.0))
        .relative()
        .overflow_hidden()
        .bg(linear_gradient(
            155.0,
            linear_color_stop(grad_top, 0.0),
            linear_color_stop(grad_bot, 1.0),
        ))
        .flex()
        .items_center()
        .justify_center()
        .when(can_click_open, |el| {
            el.cursor_pointer()
                .hover(|s| s.opacity(0.95))
                .on_click(move |_, window, cx| {
                    on_poster_open(
                        ProjectsEvent::OpenProject(open_poster_id.clone()),
                        window,
                        cx,
                    );
                })
        })
        // Soft diagonal atmospheric cinema light sweep
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded_t(px(19.0))
                .bg(linear_gradient(
                    135.0,
                    linear_color_stop(aura_tint, 0.0),
                    linear_color_stop(hexa(0x00000000), 0.72),
                )),
        )
        // Clean framed cinema aspect-ratio viewfinder (zero wireframe skeleton bars)
        .child(
            div()
                .w(px(frame_w))
                .h(px(frame_h))
                .rounded(px(10.0))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(hexa(0xffffff10), 0.0),
                    linear_color_stop(hexa(0x04070d66), 1.0),
                ))
                .border_1()
                .border_color(if is_current {
                    hexa(0x90ceff88)
                } else {
                    hexa(0xffffff28)
                }),
        )
        // Bottom gradient fade grounding the poster cleanly into the glass footer
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(56.0))
                .bg(linear_gradient(
                    180.0,
                    linear_color_stop(hexa(0x090d1600), 0.0),
                    linear_color_stop(poster_fade_bottom, 1.0),
                )),
        )
        // Quiet resolution/fps tag aligned on the same 16px left edge as the card title below
        .child(
            div()
                .absolute()
                .left(px(16.0))
                .bottom(px(10.0))
                .font_family(fonts.mono.clone())
                .text_size(px(10.5))
                .text_color(hexa(0xeef2f8b8))
                .whitespace_nowrap()
                .child(spec_tag),
        )
        // Floating top-right mono duration pill
        .child(
            div()
                .absolute()
                .right(px(12.0))
                .top(px(12.0))
                .h(px(24.0))
                .px(px(9.0))
                .rounded(px(999.0))
                .bg(hexa(0x06080dd8))
                .border_1()
                .border_color(hexa(0xffffff2e))
                .flex()
                .items_center()
                .font_family(fonts.mono.clone())
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hex(0xf4f7fc))
                .child(duration_text),
        );

    if is_current {
        let badge_mat = OpticalMaterial::AuroFlow(CrystalTone::Sapphire);
        poster = poster.child(
            div()
                .absolute()
                .left(px(12.0))
                .top(px(12.0))
                .h(px(24.0))
                .px(px(10.0))
                .rounded(px(999.0))
                .flex()
                .items_center()
                .text_size(px(11.0))
                .font_weight(FontWeight::BOLD)
                .text_color(theme.sapphire_ink)
                .child(optical_surface_backdrop(badge_mat, 999.0, theme))
                .child("Current"),
        );
    }

    let id = project.id.clone();
    let hover_fg = theme.fg0;
    let hover_bg = theme.dock_pill_hover;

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
            .flex_shrink_0()
            .child(
                crystal_button(
                    SharedString::from(format!("proj-restore-{id}")),
                    "Restore",
                    CrystalTone::SeaGlass,
                    Geometry::BTN_COMPACT_H,
                    theme,
                )
                .px(px(12.0))
                .on_click(move |_, window, cx| {
                    on_restore(ProjectsEvent::RestoreProject(restore_id.clone()), window, cx);
                }),
            )
            .child(
                crystal_button(
                    SharedString::from(format!("proj-delete-{id}")),
                    "Delete",
                    CrystalTone::Neutral,
                    Geometry::BTN_COMPACT_H,
                    theme,
                )
                .px(px(12.0))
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
            .gap(px(4.0))
            .flex_shrink_0()
            .child(
                div()
                    .id(SharedString::from(format!("proj-dup-{id}")))
                    .h(px(Geometry::BTN_COMPACT_H))
                    .px(px(10.0))
                    .rounded(px(999.0))
                    .flex()
                    .items_center()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(move |s| s.text_color(hover_fg).bg(hover_bg))
                    .on_click(move |_, window, cx| {
                        on_dup(ProjectsEvent::DuplicateProject(dup_id.clone()), window, cx);
                    })
                    .child("Copy"),
            )
            .child(
                div()
                    .id(SharedString::from(format!("proj-trash-{id}")))
                    .h(px(Geometry::BTN_COMPACT_H))
                    .px(px(10.0))
                    .rounded(px(999.0))
                    .flex()
                    .items_center()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.fg1)
                    .cursor_pointer()
                    .hover(move |s| s.text_color(hover_fg).bg(hover_bg))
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
                    Geometry::BTN_H,
                    theme,
                )
                .px(px(14.0))
                .on_click(move |_, window, cx| {
                    on_open(ProjectsEvent::OpenProject(open_id.clone()), window, cx);
                }),
            )
    };

    div()
        .flex_1()
        .min_w(px(0.0))
        .relative()
        .rounded(px(20.0))
        .bg(card_bg)
        .border_1()
        .border_color(card_border)
        .shadow(optical_drop_shadows(card_mat, is_current, theme))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(poster)
        .child(
            div()
                .w_full()
                .px(px(16.0))
                .py(px(14.0))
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
                        .gap(px(3.0))
                        .child(
                            div()
                                .w_full()
                                .font_family(fonts.display.clone())
                                .text_size(px(16.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.fg0)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(project.title.clone()),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_size(px(12.5))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recency_parser_orders_human_timestamps_chronologically() {
        assert_eq!(updated_recency_secs("Just now"), 0);
        assert!(updated_recency_secs("Just now") < updated_recency_secs("30 sec ago"));
        assert!(updated_recency_secs("30 sec ago") < updated_recency_secs("2 min ago"));
        assert!(updated_recency_secs("2 min ago") < updated_recency_secs("1 hour ago"));
        assert!(updated_recency_secs("1 hour ago") < updated_recency_secs("Yesterday"));
        assert!(updated_recency_secs("Yesterday") < updated_recency_secs("3 days ago"));
        assert!(updated_recency_secs("3 days ago") < updated_recency_secs("2 weeks ago"));
    }
}
