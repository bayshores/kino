//! "Your videos": the panel that rises over Home, and the same panel as its own screen.
//!
//! The page holds the title, a name filter, the Mine / Trash switch, New video and a grid of
//! video cards. A card shows a real frame of its video (made in the background for the cards
//! on screen), its name, when it changed and its length; Copy and Trash take the place of
//! that line while the pointer is over the card.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;

use gpui::{
    App, Bounds, Div, FontWeight, Hsla, ObjectFit, Pixels, RenderImage, ScrollHandle, SharedString,
    Stateful, Window, div, img, linear_color_stop, linear_gradient, prelude::*, px,
};

use crate::components::{
    CrystalTone, OpticalMaterial, compact_button, crystal_button, machined_well,
    optical_drop_shadows, segment_item, segmented_control,
};
use crate::input::{FOCUS_RING, render_editable_line};
use crate::motion::MotionSpec;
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
    let margin = vault_margin(window_w);
    let panel_w = (window_w - margin * 2.0).max(320.0);
    div()
        .size_full()
        .pt(px(4.0))
        .px(px(margin))
        .pb(px(24.0))
        .flex()
        .flex_col()
        .child(
            vault_panel(theme)
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .child(render_vault_contents(
                    state,
                    theme,
                    fonts,
                    panel_w,
                    false,
                    search_focused,
                    on_event,
                )),
        )
}

/// Most video pictures kept in memory at once (each is 320 px wide, about 230 KB).
const POSTER_MEMORY_LIMIT: usize = 96;

/// Pictures of videos, keyed by project id. Each entry remembers which revision it shows; a
/// revision with no picture (every frame blank) is remembered too, so it is not asked for
/// again. The oldest entry is dropped past `POSTER_MEMORY_LIMIT`.
#[derive(Default)]
struct PosterMemory {
    entries: HashMap<String, (u64, Option<Arc<RenderImage>>)>,
    order: VecDeque<String>,
    /// Videos drawn in the last pass whose current revision has no picture yet.
    wanted: Vec<(String, u64)>,
}

thread_local! {
    static POSTERS: RefCell<PosterMemory> = RefCell::new(PosterMemory::default());
    /// Scroll position of the videos grid: tells which cards are on screen.
    static VAULT_SCROLL: ScrollHandle = ScrollHandle::new();
}

/// The picture kept for a video, of any revision: an older picture stays up until the new
/// one is made.
pub fn cached_poster(project_id: &str) -> Option<Arc<RenderImage>> {
    POSTERS.with(|m| {
        m.borrow()
            .entries
            .get(project_id)
            .and_then(|(_, image)| image.clone())
    })
}

/// The picture for a video that is being drawn on screen. If none is kept for its current
/// revision, the video joins the wanted list that `take_wanted_poster` hands to the shell.
pub fn poster_on_screen(project: &ProjectMeta) -> Option<Arc<RenderImage>> {
    POSTERS.with(|m| {
        let mut memory = m.borrow_mut();
        let kept = memory.entries.get(&project.id).cloned();
        let current = kept.as_ref().is_some_and(|(rev, _)| *rev == project.rev);
        if !current && !memory.wanted.iter().any(|(id, _)| id == &project.id) {
            memory.wanted.push((project.id.clone(), project.rev));
        }
        kept.and_then(|(_, image)| image)
    })
}

/// The first video on screen that still needs a picture. Clears the list, which the next
/// drawing pass fills again, so only videos the person can see are ever asked for.
pub fn take_wanted_poster() -> Option<(String, u64)> {
    POSTERS.with(|m| {
        let mut memory = m.borrow_mut();
        let first = memory.wanted.first().cloned();
        memory.wanted.clear();
        first
    })
}

/// Keeps the picture at `path` for a video revision (`None`: there is no picture for it).
/// Returns the images that left memory, for the caller to release from the window's atlas.
pub fn store_poster(project_id: &str, rev: u64, path: Option<&Path>) -> Vec<Arc<RenderImage>> {
    let decoded = path.and_then(crate::new_video::decode_poster_image);
    POSTERS.with(|m| {
        let mut memory = m.borrow_mut();
        let mut released = Vec::new();
        let previous = memory
            .entries
            .remove(project_id)
            .and_then(|(_, image)| image);
        let image = match (decoded, previous) {
            (Some(new), old) => {
                released.extend(old);
                Some(new)
            }
            // No new picture: keep showing the older one.
            (None, old) => old,
        };
        memory.entries.insert(project_id.to_string(), (rev, image));
        memory.order.retain(|id| id != project_id);
        memory.order.push_back(project_id.to_string());
        while memory.order.len() > POSTER_MEMORY_LIMIT {
            if let Some(oldest) = memory.order.pop_front()
                && let Some((_, Some(image))) = memory.entries.remove(&oldest)
            {
                released.push(image);
            }
        }
        released
    })
}

/// The `motion::remember_place` key of a video's card picture: its editor grows out of it.
pub fn card_picture_key(project_id: &str) -> String {
    format!("card-picture:{project_id}")
}

/// Videos of the Mine list, newest first: the open one, then by how recently each changed.
pub fn newest_videos(state: &AppState, count: usize) -> Vec<&ProjectMeta> {
    let mut mine: Vec<&ProjectMeta> = state
        .projects
        .iter()
        .filter(|p| !p.trashed && !is_test_project(p))
        .collect();
    sort_videos(&mut mine, &state.project.id);
    mine.truncate(count);
    mine
}

/// Projects made by kino's own checks, kept out of the Mine list.
fn is_test_project(p: &ProjectMeta) -> bool {
    let low = p.title.trim().to_ascii_lowercase();
    low == "verification"
        || low.ends_with(" verification")
        || low == "motion study"
        || low.contains("smoke")
        || low.contains("fixture")
}

fn sort_videos(videos: &mut [&ProjectMeta], open_id: &str) {
    videos.sort_by(|a, b| {
        let a_curr = !a.trashed && a.id == open_id;
        let b_curr = !b.trashed && b.id == open_id;
        b_curr
            .cmp(&a_curr)
            .then_with(|| {
                updated_recency_secs(&a.updated_label).cmp(&updated_recency_secs(&b.updated_label))
            })
            .then_with(|| b.rev.cmp(&a.rev))
            .then_with(|| a.title.cmp(&b.title))
    });
}

/// Side margin of the videos panel: 44 px on a wide window, the page margin on a narrow one.
fn vault_margin(window_w: f32) -> f32 {
    if window_w >= 1100.0 {
        44.0
    } else {
        Geometry::page_margin_for_width(window_w)
    }
}

/// The rounded panel behind the videos grid.
fn vault_panel(theme: &KinoTheme) -> Div {
    let (fill, rim) = match theme.mode {
        // Matte look: the videos sit on the page itself, with no box around the grid.
        _ if crate::theme::matte_look() => (gpui::transparent_black(), gpui::transparent_black()),
        ThemeMode::Dark => (hex(0x080b13), hexa(0xffffff30)),
        ThemeMode::Light => (hex(0xf7f9fc), hexa(0x12161f24)),
    };
    div()
        .rounded(px(if crate::theme::matte_look() {
            12.0
        } else {
            30.0
        }))
        .bg(fill)
        .border_1()
        .border_color(rim)
        .overflow_hidden()
        .flex()
        .flex_col()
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
    let gutter = vault_margin(window_w);
    let sheet_w = (window_w - gutter * 2.0).max(320.0);
    let sheet_h = (window_h - Geometry::TOPBAR_H - 28.0 - 24.0).max(320.0);
    let on_dismiss = on_event.clone();

    // High-opacity frosted backdrop scrim tied to `vault_t` so hero SVG & bottom dock fade out
    // completely as the Vault rises (zero ghosting in both Dark and Light modes).
    // Matte look: the videos take the whole window over the light, with no box, shadow or haze;
    // the shell fades Home out under them.
    let matte = crate::theme::matte_look();
    let scrim_color = match theme.mode {
        _ if matte => gpui::transparent_black(),
        ThemeMode::Dark => hexa(0x05070ce6).opacity(t),
        ThemeMode::Light => hexa(0xe8ecf4eb).opacity(t),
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
        .pt(px(Geometry::TOPBAR_H + 28.0))
        .px(px(gutter))
        .pb(px(24.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_end()
        .on_click(move |_, window, cx| {
            on_dismiss(ProjectsEvent::CloseVault, window, cx);
        })
        .child(
            // The page grows out of the Home pill: it shows through a window that widens
            // from the pill to the whole page (and folds back into it on close), turning
            // solid in the first third so the pill reads as becoming the page.
            crate::motion::grow_clip(
                home_pill_bounds(window_w, window_h),
                t,
                vault_panel(theme)
                    .id("home-vault-sheet")
                    .w(px(sheet_w))
                    .h(px(sheet_h))
                    .when(!matte, |el| {
                        el.shadow(optical_drop_shadows(sheet_mat, true, theme))
                    })
                    .when(t < 1.0, |el| el.opacity((t * 3.0).min(1.0)))
                    .on_click(|_, _, cx| {
                        cx.stop_propagation();
                    })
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
            .bleed(if matte { 0.0 } else { 40.0 })
            .rim(
                theme.fg0.opacity(0.22),
                crate::motion::lerp(HOME_PILL_H * 0.5, if matte { 12.0 } else { 30.0 }, t),
            ),
        )
}

/// Height of the videos pill on Home (`new_video.rs` draws it 60 px tall, 34 px above the
/// window's bottom edge; 48 and 16 px on a window under 620 px tall).
const HOME_PILL_H: f32 = 60.0;

/// Where the videos pill sits on Home, in window coordinates: the page grows out of it.
pub fn home_pill_bounds(window_w: f32, window_h: f32) -> Bounds<Pixels> {
    let small = window_h < 620.0;
    let (h, bottom) = if small {
        (48.0, 16.0)
    } else {
        (HOME_PILL_H, 34.0)
    };
    let w = (window_w - 48.0).clamp(300.0, 332.0);
    Bounds {
        origin: gpui::point(px((window_w - w) * 0.5), px(window_h - bottom - h)),
        size: gpui::size(px(w), px(h)),
    }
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
    let gutter = if container_w >= 900.0 { 32.0 } else { 18.0 };
    if !is_sheet || state.home_vault_open {
        crate::ui_rules::claim_control(
            crate::ui_rules::ControlRole::ProjectPicker,
            "projects-vault",
        );
        crate::ui_rules::claim_control(
            crate::ui_rules::ControlRole::NewVideoAction,
            "projects-new-video",
        );
    }
    let narrow = container_w < Geometry::BREAKPOINT_MEDIUM;
    let compact = container_w < 860.0;
    let filter = if state.projects_trash_tab {
        ProjectsFilter::Trash
    } else {
        state.projects_filter
    };
    let showing_trash = filter == ProjectsFilter::Trash;
    let query = state.projects_query.trim().to_ascii_lowercase();

    let test_count = state
        .projects
        .iter()
        .filter(|p| !p.trashed && is_test_project(p))
        .count();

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

    sort_videos(&mut visible, &state.project.id);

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
            "Mine",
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
                "Tests",
                filter == ProjectsFilter::Tests,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_tests(ProjectsEvent::SetFilter(ProjectsFilter::Tests), window, cx);
            }),
        );
    }
    seg_items.push(
        segment_item("projects-tab-trash", "Trash", showing_trash, theme).on_click(
            move |_, window, cx| {
                on_trash(ProjectsEvent::SetFilter(ProjectsFilter::Trash), window, cx);
            },
        ),
    );
    let switcher = segmented_control(seg_items, theme).h(px(38.0));

    // Plain name filter well (zero magnifying-glass icon, crisp focus rim & live caret).
    let has_query = !state.projects_query.trim().is_empty();
    let search_query = state.projects_query.clone();
    let search_theme = *theme;
    let search_radius = if crate::theme::matte_look() {
        8.0
    } else {
        999.0
    };
    // The focus rim eases in and out over the box and takes no room; Clear eases in with the
    // first typed letter instead of popping in.
    let search_box = machined_well(theme, search_radius)
        .id("projects-search-box")
        .relative()
        .w(px(if narrow { 170.0 } else { 240.0 }))
        .h(px(38.0))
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
            &search_query,
            "Filter by name...",
            search_focused,
            theme.fg2,
            theme,
        ))
        .child(crate::motion::presence_w(
            "projects-search-clear-in",
            has_query,
            move |_| {
                compact_button("projects-search-clear", "Clear", false, &search_theme)
                    .h(px(24.0))
                    .px(px(8.0))
                    .on_click(move |_, window, cx| {
                        on_clear_search(ProjectsEvent::ClearSearch, window, cx);
                    })
            },
        ))
        .child(
            crate::components::steady_rim(
                "projects-search-rim",
                search_focused,
                search_radius,
                theme.auro_sapphire_rim,
            )
            .duration(FOCUS_RING),
        );

    let mut controls_group = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(12.0))
        .child(search_box)
        .child(switcher)
        .child(
            crystal_button(
                "projects-new-video",
                "+  New video",
                CrystalTone::Sapphire,
                38.0,
                theme,
            )
            .on_click(move |_, window, cx| {
                on_new(ProjectsEvent::NewVideo, window, cx);
            }),
        );
    // The sheet's close sits at the far end of the controls, a round button the height of
    // the others, where a sheet's close is looked for.
    if is_sheet {
        let (chip_fill, chip_rim, chip_ink) = match theme.mode {
            // A faint fill so the bare cross still reads as a button.
            _ if crate::theme::matte_look() => (
                theme.fg0.opacity(0.06),
                gpui::transparent_black(),
                theme.fg1,
            ),
            ThemeMode::Dark => (hexa(0xffffff0e), hexa(0xffffff22), hex(0xd0dcef)),
            ThemeMode::Light => (theme.dock_pill_bg, theme.glass_border, theme.fg1),
        };
        controls_group = controls_group.child(
            div()
                .id("projects-close-vault")
                .relative()
                .size(px(38.0))
                .flex_shrink_0()
                .rounded(px(if crate::theme::matte_look() {
                    8.0
                } else {
                    999.0
                }))
                .bg(chip_fill)
                .border_1()
                .border_color(chip_rim)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .tab_index(0)
                .child(crate::components::control_wash(999.0, false, theme))
                .on_click(move |_, window, cx| {
                    on_close(ProjectsEvent::CloseVault, window, cx);
                })
                .child(crate::components::close_cross_mark(chip_ink)),
        );
    }

    let heading_group = div().flex().flex_row().items_center().gap(px(16.0)).child(
        div()
            .font_family(fonts.display.clone())
            .text_size(px(if compact { 22.0 } else { 28.0 }))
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
            .pb(px(16.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(heading_group)
            .child(controls_group)
    } else {
        div()
            .w_full()
            .px(px(gutter))
            .pt(px(24.0))
            .pb(px(24.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(heading_group)
            .child(controls_group)
    };

    let cols: usize = if container_w >= 1000.0 {
        3
    } else if container_w >= 620.0 {
        2
    } else {
        1
    };
    let card_gap = 20.0;
    let card_w = (container_w - gutter * 2.0 - card_gap * (cols as f32 - 1.0)) / cols as f32;
    let poster_h = (card_w * 0.54).clamp(150.0, 224.0);

    // Rows on screen (one more above and below) ask for their pictures; the rest wait.
    let scroll = VAULT_SCROLL.with(|handle| handle.clone());
    let scroll_top = -f32::from(scroll.offset().y);
    let view_h = match f32::from(scroll.bounds().size.height) {
        h if h > 1.0 => h,
        _ => 900.0,
    };
    let row_h = poster_h + CARD_FOOTER_H + card_gap;

    let body = if visible.is_empty() {
        // The empty note fades in (again when switching between Mine and Trash).
        div().w_full().child(crate::motion::entrance(
            SharedString::from(format!("proj-empty-{showing_trash}")),
            render_empty_state(showing_trash, theme, fonts, on_event),
        ))
    } else {
        let mut grid = div().w_full().flex().flex_col().gap(px(card_gap));
        // Videos of one folder sit together under its name (one job, several videos); the
        // Trash stays one list.
        let sections = if showing_trash {
            vec![(None, visible.clone())]
        } else {
            folder_sections(&visible, &state.folders)
        };
        let mut row_top = 0.0f32;
        let rows = sections.iter().flat_map(|(folder, videos)| {
            videos.chunks(cols).enumerate().map(move |(at, chunk)| {
                ((at == 0).then_some(*folder).flatten(), videos.len(), chunk)
            })
        });
        for (row_index, (folder, folder_count, chunk)) in rows.enumerate() {
            if let Some(name) = folder {
                grid = grid.child(render_folder_header(name, folder_count, theme, fonts));
                row_top += FOLDER_HEADER_H + card_gap;
            }
            let on_screen =
                row_top + row_h * 2.0 >= scroll_top && row_top <= scroll_top + view_h + row_h;
            row_top += row_h;
            let mut row = div()
                .w_full()
                .flex()
                .flex_row()
                .items_stretch()
                .gap(px(card_gap));
            for (col_index, project) in chunk.iter().enumerate() {
                let is_current = !project.trashed && project.id == state.project.id;
                // Cards arrive one after another, row by row from the top left, each rising
                // into place (`motion::card_wait`).
                let wait = crate::motion::card_wait(row_index, col_index);
                row = row.child(
                    crate::motion::entrance(
                        SharedString::from(format!("proj-enter-{}", project.id)),
                        render_project_card(
                            project,
                            is_current,
                            on_screen,
                            poster_h,
                            theme,
                            fonts,
                            on_event.clone(),
                        ),
                    )
                    .duration(MotionSpec::CARD_ENTER)
                    .rise(MotionSpec::CARD_RISE_PX)
                    .delay(wait),
                );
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
                .track_scroll(&scroll)
                .px(px(gutter))
                .pb(px(28.0))
                .child(body),
        )
}

/// Height of the name line over a folder's videos.
const FOLDER_HEADER_H: f32 = 28.0;

/// The videos in the order the page shows them: those in no folder first, then each folder's
/// videos together, folders in the order agents made them (a folder with no video here is left
/// out). Each section is (folder name or none, its videos).
pub fn folder_sections<'a>(
    videos: &[&'a ProjectMeta],
    folders: &'a [String],
) -> Vec<(Option<&'a str>, Vec<&'a ProjectMeta>)> {
    let filed = |p: &&ProjectMeta| p.folder.as_ref().is_some_and(|f| folders.contains(f));
    let mut sections = vec![(None, videos.iter().copied().filter(|p| !filed(p)).collect())];
    for name in folders {
        let inside: Vec<&ProjectMeta> = videos
            .iter()
            .copied()
            .filter(|p| p.folder.as_deref() == Some(name.as_str()))
            .collect();
        if !inside.is_empty() {
            sections.push((Some(name.as_str()), inside));
        }
    }
    sections.retain(|(folder, inside)| folder.is_some() || !inside.is_empty());
    sections
}

fn render_folder_header(
    name: &str,
    count: usize,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> impl IntoElement {
    let label: String = name.chars().take(60).collect();
    let count_label = if count == 1 {
        "1 video".to_string()
    } else {
        format!("{count} videos")
    };
    div()
        .id(SharedString::from(format!("projects-folder-{name}")))
        .role(gpui::Role::Heading)
        .aria_label(format!("{label}, {count_label}"))
        .h(px(FOLDER_HEADER_H))
        .w_full()
        .flex()
        .flex_row()
        .items_end()
        .gap(px(10.0))
        .child(
            div()
                .font_family(fonts.display.clone())
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg0)
                .whitespace_nowrap()
                .text_ellipsis()
                .overflow_hidden()
                .child(label),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(theme.fg2)
                .whitespace_nowrap()
                .child(count_label),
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
    if crate::theme::matte_look() {
        // Matte look: every poster is the same quiet neutral block; the open one is a step lighter.
        let clear = gpui::transparent_black();
        return if is_current {
            (hex(0x2c2c30), hex(0x242427), clear)
        } else {
            (hex(0x1d1d20), hex(0x19191b), clear)
        };
    }
    if is_current {
        return (hex(0x132642), hex(0x09101d), hexa(0x58b2ff38));
    }
    let hash: usize = id.bytes().fold(0usize, |acc, b| {
        acc.wrapping_mul(31).wrapping_add(b as usize)
    });
    match hash % 4 {
        0 => (hex(0x132336), hex(0x0a1019), hexa(0x76b8f22e)),
        1 => (hex(0x122926), hex(0x091313), hexa(0x48dca828)),
        2 => (hex(0x1b212e), hex(0x0c0f17), hexa(0xb6c6dc26)),
        _ => (hex(0x261d17), hex(0x110d0b), hexa(0xf2a14928)),
    }
}

/// One video card: poster on top, then the name, when it was last edited, and its actions.
/// The poster is a soft gradient with the video's shape drawn in it (no frame is cached yet).
/// Height of a card under its picture (name, date line and spacing), for working out which
/// rows are on screen.
const CARD_FOOTER_H: f32 = 72.0;

/// Matte look: the picture block of a card. A real frame of the video when one is kept
/// (landscape fills the block, portrait and square stand whole in its middle), else a plain
/// neutral block.
fn matte_poster(
    project: &ProjectMeta,
    picture: Option<Arc<RenderImage>>,
    poster_h: f32,
    radius: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let block = div()
        .id(SharedString::from(format!("proj-poster-{}", project.id)))
        .w_full()
        .h(px(poster_h))
        .rounded(px(radius))
        .relative()
        .overflow_hidden()
        .bg(theme.fg0.opacity(0.06))
        .flex()
        .items_center()
        .justify_center();
    let Some(image) = picture else {
        return block;
    };
    // The picture fades in over the gray block when it arrives.
    let fade_in = |picture| {
        crate::motion::entrance("proj-picture", picture)
            .rise(0.0)
            .duration(MotionSpec::STATE_TONE)
    };
    if project.width > project.height {
        block.child(fade_in(
            img(image)
                .size_full()
                .rounded(px(radius))
                .object_fit(ObjectFit::Cover),
        ))
    } else {
        let aspect = project.width.max(1) as f32 / project.height.max(1) as f32;
        block.child(fade_in(
            img(image)
                .h(px(poster_h))
                .w(px(poster_h * aspect))
                .object_fit(ObjectFit::Cover),
        ))
    }
}

#[allow(clippy::too_many_arguments)]
fn render_project_card<F>(
    project: &ProjectMeta,
    is_current: bool,
    on_screen: bool,
    poster_h: f32,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(ProjectsEvent, &mut Window, &mut App) + Clone + 'static,
{
    let duration_text = format_short_time(project.duration_secs);
    let matte = crate::theme::matte_look();
    // Matte look: the length sits beside the date, so nothing is printed over the picture.
    let meta_text = if matte {
        format!("{}, {}", project.updated_label, duration_text)
    } else {
        project.updated_label.clone()
    };

    let is_portrait = project.height > project.width;
    let frame_h = poster_h * 0.58;
    let frame_w = if is_portrait {
        frame_h * 9.0 / 16.0
    } else if project.width == project.height {
        frame_h
    } else {
        frame_h * 16.0 / 9.0
    };

    let (grad_top, grad_bot, aura_tint) = cinema_poster_palette(&project.id, is_current);
    let card_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };
    let clear = gpui::transparent_black();
    let poster_r = if matte { 9.0 } else { 19.0 };
    let card_bg = match theme.mode {
        _ if matte => clear,
        ThemeMode::Dark => hexa(0x090d16eb),
        ThemeMode::Light => hexa(0xffffffeb),
    };
    let card_border = match (is_current, theme.mode) {
        _ if matte => clear,
        (true, ThemeMode::Dark) => hexa(0x84ccffaa),
        (true, ThemeMode::Light) => theme.auro_sapphire_rim,
        (false, ThemeMode::Dark) => hexa(0xffffff24),
        (false, ThemeMode::Light) => hexa(0x12161f24),
    };
    let poster_fade_bottom = match theme.mode {
        _ if matte => clear,
        ThemeMode::Dark => hexa(0x090d16f0),
        ThemeMode::Light => hexa(0x090d1699),
    };

    let open_poster_id = project.id.clone();
    let on_poster_open = on_event.clone();
    let can_click_open = !project.trashed;

    let poster = if matte {
        // Only cards on screen ask for a picture to be made.
        let picture = if on_screen {
            poster_on_screen(project)
        } else {
            cached_poster(&project.id)
        };
        matte_poster(project, picture, poster_h, poster_r, theme).when(can_click_open, |el| {
            el.cursor_pointer()
                .child(crate::components::surface_wash(poster_r, theme))
                .on_click(move |_, window, cx| {
                    on_poster_open(
                        ProjectsEvent::OpenProject(open_poster_id.clone()),
                        window,
                        cx,
                    );
                })
        })
    } else {
        div()
            .id(SharedString::from(format!("proj-poster-{}", project.id)))
            .w_full()
            .h(px(poster_h))
            .rounded_t(px(poster_r))
            .when(matte, |el| el.rounded(px(poster_r)))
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
                    .child(if matte {
                        crate::components::surface_wash(poster_r, theme)
                    } else {
                        crate::components::surface_wash(19.0, theme).square_bottom()
                    })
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
                    .rounded_t(px(poster_r))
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
                    .rounded(px(if matte { 4.0 } else { 10.0 }))
                    .bg(linear_gradient(
                        180.0,
                        linear_color_stop(hexa(0xffffff10), 0.0),
                        linear_color_stop(
                            if matte {
                                hexa(0xffffff10)
                            } else {
                                hexa(0x04070d66)
                            },
                            1.0,
                        ),
                    ))
                    .border_1()
                    .border_color(match (matte, is_current) {
                        (true, _) => clear,
                        (false, true) => hexa(0x90ceff88),
                        (false, false) => hexa(0xffffff28),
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
            // Floating top-right mono duration pill
            .child(
                div()
                    .absolute()
                    .right(px(12.0))
                    // Matte look: the length is plain text in the poster's corner, not a pill.
                    .when(matte, |el| el.bottom(px(8.0)))
                    .when(!matte, |el| {
                        el.top(px(12.0))
                            .px(px(9.0))
                            .rounded(px(999.0))
                            .bg(hexa(0x06080dd8))
                            .border_1()
                            .border_color(hexa(0xffffff2e))
                    })
                    .h(px(24.0))
                    .flex()
                    .items_center()
                    .font_family(fonts.display.clone())
                    .text_size(px(11.5))
                    .font_weight(if matte {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::BOLD
                    })
                    .text_color(if matte {
                        hexa(0xffffffb0)
                    } else {
                        hex(0xf4f7fc)
                    })
                    .child(duration_text),
            )
    };
    let picture_key = card_picture_key(&project.id);
    let poster = poster
        .opacity(crate::motion::place_opacity(&picture_key))
        .child(crate::motion::remember_place(picture_key));

    let id = project.id.clone();
    let hover_fg = theme.fg0;
    let hover_bg = theme.dock_pill_hover;

    // The actions are built from the eased hover amount (0 = pointer away, 1 = over the card).
    let footer_actions: Box<dyn FnOnce(f32) -> gpui::AnyElement> = if project.trashed {
        let restore_id = id.clone();
        let delete_id = id.clone();
        let on_restore = on_event.clone();
        let on_delete = on_event;
        let actions = div()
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
                    on_restore(
                        ProjectsEvent::RestoreProject(restore_id.clone()),
                        window,
                        cx,
                    );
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
            );
        Box::new(move |_| actions.into_any_element())
    } else {
        let open_id = id.clone();
        let dup_id = id.clone();
        let trash_id = id.clone();
        let on_open = on_event.clone();
        let on_dup = on_event.clone();
        let on_trash = on_event;
        let quiet_link = |link_id: String, label: &'static str| {
            div()
                .id(SharedString::from(link_id))
                .h(px(Geometry::BTN_COMPACT_H))
                .px(px(10.0))
                .rounded(px(if matte { 6.0 } else { 999.0 }))
                .flex()
                .items_center()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg1)
                .cursor_pointer()
                .hover(move |s| s.text_color(hover_fg).bg(hover_bg))
                .child(label)
        };
        if matte {
            // Matte look: Copy and Trash take the place of the date line while the pointer is
            // over the card, so the name is never covered or cut. A click on the picture opens.
            let links = div()
                .absolute()
                .left(px(-8.0))
                .bottom(px(12.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .child(quiet_link(format!("proj-dup-{id}"), "Copy").on_click(
                    move |_, window, cx| {
                        on_dup(ProjectsEvent::DuplicateProject(dup_id.clone()), window, cx);
                    },
                ))
                .child(quiet_link(format!("proj-trash-{id}"), "Trash").on_click(
                    move |_, window, cx| {
                        on_trash(ProjectsEvent::TrashProject(trash_id.clone()), window, cx);
                    },
                ));
            Box::new(move |t| links.opacity(t).into_any_element())
        } else {
            // The actions sit on the footer's own color, and the title fades out under their
            // left edge, so a long title is never cut mid-letter or drawn under a label.
            let footer_solid = match theme.mode {
                _ if matte => theme.bg0,
                ThemeMode::Dark => hex(0x080c15),
                ThemeMode::Light => hex(0xfafafb),
            };
            let title_fade = div().h_full().w(px(36.0)).bg(linear_gradient(
                90.0,
                linear_color_stop(footer_solid.opacity(0.0), 0.0),
                linear_color_stop(footer_solid, 1.0),
            ));
            // Copy and Trash show while the pointer is over the card. Open stays on the open video.
            let links = div()
                .h_full()
                .pl(px(12.0))
                .bg(footer_solid)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .child(quiet_link(format!("proj-dup-{id}"), "Copy").on_click(
                    move |_, window, cx| {
                        on_dup(ProjectsEvent::DuplicateProject(dup_id.clone()), window, cx);
                    },
                ))
                .child(quiet_link(format!("proj-trash-{id}"), "Trash").on_click(
                    move |_, window, cx| {
                        on_trash(ProjectsEvent::TrashProject(trash_id.clone()), window, cx);
                    },
                ));
            let open = div()
                .h_full()
                .pl(px(6.0))
                .bg(footer_solid)
                .flex()
                .items_center()
                .child(
                    crystal_button(
                        SharedString::from(format!("proj-open-{id}")),
                        "Open",
                        CrystalTone::Sapphire,
                        Geometry::BTN_H,
                        theme,
                    )
                    .px(px(16.0))
                    .on_click(move |_, window, cx| {
                        on_open(ProjectsEvent::OpenProject(open_id.clone()), window, cx);
                    }),
                );
            Box::new(move |t| {
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(if matte { 0.0 } else { 14.0 }))
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(title_fade.opacity(t))
                    .child(links.opacity(t))
                    // Open stays on the open video.
                    .child(if is_current { open } else { open.opacity(t) })
                    .into_any_element()
            })
        }
    };

    let swap_meta = matte && !project.trashed;
    let shadows = optical_drop_shadows(card_mat, is_current, theme);
    let title_font = fonts.display.clone();
    let title_ink = theme.fg0;
    let meta_ink = theme.fg2;
    let title = project.title.clone();
    // Copy, Trash and Open ease in over HOVER_IN while the pointer is over the card.
    let card = crate::motion::hover_tween(
        SharedString::from(format!("proj-hover-{}", project.id)),
        move |t| {
            render_card_body(CardBody {
                matte,
                poster_r,
                card_bg,
                card_border,
                shadows,
                poster,
                title_font,
                title_ink,
                meta_ink,
                title,
                meta_text,
                swap_meta,
                is_current,
                footer_actions: footer_actions(t),
                hover: t,
            })
        },
    );
    div().flex_1().min_w(px(0.0)).flex().child(card)
}

/// Everything a card needs once its pieces are built, for drawing it at one hover amount.
struct CardBody {
    matte: bool,
    poster_r: f32,
    card_bg: Hsla,
    card_border: Hsla,
    shadows: Vec<gpui::BoxShadow>,
    poster: Stateful<Div>,
    title_font: SharedString,
    title_ink: Hsla,
    meta_ink: Hsla,
    title: String,
    meta_text: String,
    swap_meta: bool,
    is_current: bool,
    footer_actions: gpui::AnyElement,
    hover: f32,
}

/// A card at one hover amount: the date line fades out as Copy and Trash fade in (matte look).
fn render_card_body(card: CardBody) -> Div {
    let CardBody {
        matte,
        poster_r,
        card_bg,
        card_border,
        shadows,
        poster,
        title_font,
        title_ink,
        meta_ink,
        title,
        meta_text,
        swap_meta,
        is_current,
        footer_actions,
        hover,
    } = card;
    div()
        .flex_1()
        .min_w(px(0.0))
        .relative()
        .rounded(px(if matte { poster_r } else { 20.0 }))
        .bg(card_bg)
        .border_1()
        .border_color(card_border)
        .when(!matte, |el| el.shadow(shadows).overflow_hidden())
        .flex()
        .flex_col()
        .child(poster)
        .child(
            div()
                .w_full()
                .relative()
                .pl(px(if matte { 2.0 } else { 18.0 }))
                .pr(px(if matte { 0.0 } else { 14.0 }))
                .pt(px(if matte { 11.0 } else { 14.0 }))
                .pb(px(18.0))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .when(is_current && !matte, |el| el.pr(px(82.0)))
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .w_full()
                                .font_family(title_font)
                                .text_size(px(16.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(title_ink)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(title),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_size(px(12.5))
                                .text_color(meta_ink)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .when(swap_meta, |el| el.opacity(1.0 - hover))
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
    fn videos_in_folders_sit_under_the_folder_and_loose_ones_come_first() {
        let video = |id: &str, folder: Option<&str>| ProjectMeta {
            id: id.to_string(),
            folder: folder.map(str::to_string),
            ..ProjectMeta::default()
        };
        let all = [
            video("a", Some("Ads")),
            video("b", None),
            video("c", Some("Ads")),
            video("d", Some("Gone")),
        ];
        let refs: Vec<&ProjectMeta> = all.iter().collect();
        let folders = vec!["Ads".to_string(), "Empty".to_string()];
        let sections = folder_sections(&refs, &folders);
        let ids: Vec<(Option<&str>, Vec<&str>)> = sections
            .iter()
            .map(|(f, v)| (*f, v.iter().map(|p| p.id.as_str()).collect()))
            .collect();
        // A folder that is no longer listed keeps its video loose; an empty folder shows nothing.
        assert_eq!(
            ids,
            vec![(None, vec!["b", "d"]), (Some("Ads"), vec!["a", "c"])]
        );
    }

    #[test]
    fn poster_memory_keeps_a_limited_number_of_videos() {
        for n in 0..POSTER_MEMORY_LIMIT + 10 {
            store_poster(&format!("video-{n}"), 1, None);
        }
        let kept = POSTERS.with(|m| m.borrow().entries.len());
        assert_eq!(kept, POSTER_MEMORY_LIMIT);
        // The oldest were forgotten, the newest are known.
        assert!(POSTERS.with(|m| !m.borrow().entries.contains_key("video-0")));
        assert!(POSTERS.with(|m| m.borrow().entries.contains_key("video-100")));
    }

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
