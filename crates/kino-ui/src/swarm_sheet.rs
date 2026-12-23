//! Unified multi-agent Swarm team editor and compact live roster strip.
//!
//! Shares one clean team picker between the Home prompt popover and the Project chat composer
//! switcher popover (zero duplicate prompt boxes, zero blind click-to-cycle buttons, zero circle
//! status dots, zero border hairlines). When a swarm runs, a slim live strip sits above chat
//! while the normal bottom composer launches or steers everyone (or one selected agent).

use gpui::{App, Div, FontWeight, SharedString, Stateful, Window, div, prelude::*, px};
use kino_agent::providers::ProviderKind;
use kino_agent::swarm::{SwarmRolePreset, SwarmWorkerStatus};

use crate::components::{agent_app_mark, chevron_down_mark, chevron_up_mark, control_wash};
use crate::model_switch::{
    MODEL_ROW_H, PROVIDER_KEYS, normalize_provider_key, provider_installed, provider_label,
};
use crate::state::{AppState, SwarmPickerField, SwarmPreset, SwarmSlotDraft};
use crate::theme::{BundledFonts, KinoTheme, ThemeMode, hexa};

/// Minimum and maximum worker slots editable in the Swarm team editor.
pub const MIN_SWARM_SLOTS: usize = 2;
pub const MAX_SWARM_SLOTS: usize = 4;

/// Height of the `Single | Swarm` segmented control at the top of agent popovers.
pub const MODE_TABS_H: f32 = 30.0;

/// Interactive events emitted by the Swarm mode tabs, team editor, and live roster strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwarmEvent {
    SetSwarmMode(bool),
    ApplyPreset(SwarmPreset),
    TogglePicker {
        slot_id: String,
        field: SwarmPickerField,
    },
    SelectRole {
        slot_id: String,
        role: String,
    },
    SelectProvider {
        slot_id: String,
        provider: String,
    },
    SelectModel {
        slot_id: String,
        model: Option<String>,
    },
    AddAgent,
    RemoveAgent(String),
    ToggleExpandWorker(String),
    SetSteerTarget(Option<String>),
    PauseWorker(String),
    StopWorker(String),
    StopAll,
    DismissFinished,
}

/// Plain human-readable word for a swarm worker status (zero circle dots).
pub fn worker_status_word(status: SwarmWorkerStatus) -> &'static str {
    match status {
        SwarmWorkerStatus::Queued => "Queued",
        SwarmWorkerStatus::Running => "Working",
        SwarmWorkerStatus::Paused => "Paused",
        SwarmWorkerStatus::Done => "Done",
        SwarmWorkerStatus::Failed => "Failed",
        SwarmWorkerStatus::Stopped => "Stopped",
    }
}

/// Count of currently active workers in the project's swarm session.
pub fn active_swarm_count(state: &AppState) -> usize {
    state
        .swarm_session
        .as_ref()
        .map(|s| s.workers.iter().filter(|w| w.status.is_active()).count())
        .unwrap_or(0)
}

/// Short label for the composer pill when Swarm mode is selected or a swarm is active.
pub fn swarm_pill_summary(state: &AppState) -> String {
    let active = active_swarm_count(state);
    if active > 0 {
        format!("Swarm \u{00b7} {active} working")
    } else {
        let count = state
            .swarm_slots
            .len()
            .clamp(MIN_SWARM_SLOTS, MAX_SWARM_SLOTS);
        format!("Swarm \u{00b7} {count} agents")
    }
}

fn installed_provider_keys(state: &AppState) -> Vec<&'static str> {
    let pool: Vec<&'static str> = PROVIDER_KEYS
        .iter()
        .copied()
        .filter(|k| provider_installed(state, k))
        .collect();
    if pool.is_empty() {
        vec!["claude-code", "codex"]
    } else {
        pool
    }
}

fn preset_roles(preset: SwarmPreset) -> &'static [SwarmRolePreset] {
    match preset {
        SwarmPreset::Duo => &[SwarmRolePreset::Director, SwarmRolePreset::Motion],
        SwarmPreset::Auto => &[
            SwarmRolePreset::Director,
            SwarmRolePreset::Motion,
            SwarmRolePreset::Sound,
        ],
        SwarmPreset::Full => &[
            SwarmRolePreset::Director,
            SwarmRolePreset::Motion,
            SwarmRolePreset::Sound,
            SwarmRolePreset::Critic,
        ],
    }
}

/// Applies one of the 3 starter team presets spread across installed providers.
pub fn apply_swarm_preset(state: &mut AppState, preset: SwarmPreset) {
    let providers = installed_provider_keys(state);
    let roles = preset_roles(preset);
    state.swarm_slots = roles
        .iter()
        .enumerate()
        .map(|(idx, role)| {
            let prov_key = providers[idx % providers.len()];
            SwarmSlotDraft {
                id: format!("{}-{}", role.as_str(), idx + 1),
                role: role.as_str().to_string(),
                provider: prov_key.to_string(),
                model: None,
                effort: None,
                focus: role.ownership_hint().to_string(),
            }
        })
        .collect();
    state.swarm_picker = None;
}

/// Returns which preset matches the current slot roles, if any.
pub fn active_preset(state: &AppState) -> Option<SwarmPreset> {
    for preset in SwarmPreset::ALL {
        let want = preset_roles(preset);
        if state.swarm_slots.len() == want.len()
            && state
                .swarm_slots
                .iter()
                .zip(want.iter())
                .all(|(slot, role)| SwarmRolePreset::parse(&slot.role) == Some(*role))
        {
            return Some(preset);
        }
    }
    None
}

/// Builds default starter slots (`Auto`: 3 roles across installed providers) if empty.
pub fn ensure_default_slots(state: &mut AppState) {
    if !state.swarm_slots.is_empty() {
        return;
    }
    apply_swarm_preset(state, SwarmPreset::Auto);
}

/// Sets a slot's role directly and refreshes its default ownership hint.
pub fn select_slot_role(slot: &mut SwarmSlotDraft, role: &str) {
    if let Some(preset) = SwarmRolePreset::parse(role) {
        slot.role = preset.as_str().to_string();
        slot.focus = preset.ownership_hint().to_string();
    } else {
        slot.role = role.trim().to_ascii_lowercase();
    }
}

/// Sets a slot's provider directly, clearing model and effort when switching providers.
pub fn select_slot_provider(slot: &mut SwarmSlotDraft, provider: &str) {
    let next = normalize_provider_key(provider);
    if normalize_provider_key(&slot.provider) != next {
        slot.provider = next.to_string();
        slot.model = None;
        slot.effort = None;
    }
}

/// Sets a slot's model directly (`None` means the provider's default model).
pub fn select_slot_model(slot: &mut SwarmSlotDraft, model: Option<String>) {
    slot.model = model
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("default"));
}

/// Appends a new worker slot up to `MAX_SWARM_SLOTS`. Returns `true` if added.
pub fn add_swarm_slot(state: &mut AppState) -> bool {
    if state.swarm_slots.len() >= MAX_SWARM_SLOTS {
        return false;
    }
    let presets = SwarmRolePreset::ALL;
    let next_preset = presets
        .iter()
        .find(|p| !state.swarm_slots.iter().any(|s| s.role == p.as_str()))
        .copied()
        .unwrap_or(SwarmRolePreset::Critic);
    let providers = installed_provider_keys(state);
    let provider_key = providers[state.swarm_slots.len() % providers.len()];
    let unique_num = state.swarm_slots.len() + 1;
    let mut id = format!("{}-{unique_num}", next_preset.as_str());
    while state.swarm_slots.iter().any(|s| s.id == id) {
        id.push('x');
    }
    state.swarm_slots.push(SwarmSlotDraft {
        id,
        role: next_preset.as_str().to_string(),
        provider: provider_key.to_string(),
        model: None,
        effort: None,
        focus: next_preset.ownership_hint().to_string(),
    });
    true
}

/// Removes a worker slot by id while enforcing `MIN_SWARM_SLOTS`. Returns `true` if removed.
pub fn remove_swarm_slot(state: &mut AppState, slot_id: &str) -> bool {
    if state.swarm_slots.len() <= MIN_SWARM_SLOTS {
        return false;
    }
    let before = state.swarm_slots.len();
    state.swarm_slots.retain(|s| s.id != slot_id);
    if state
        .swarm_picker
        .as_ref()
        .is_some_and(|p| p.slot_id == slot_id)
    {
        state.swarm_picker = None;
    }
    state.swarm_slots.len() < before
}

/// Short readable role label for a role wire id or worker.
pub fn role_display_label(role: &str) -> String {
    SwarmRolePreset::parse(role)
        .map(|p| p.label().to_string())
        .unwrap_or_else(|| {
            let mut chars = role.trim().chars();
            match chars.next() {
                None => "Agent".to_string(),
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            }
        })
}

/// Short 2-to-4 word description shown inside the Role dropdown list.
fn role_short_hint(role: SwarmRolePreset) -> &'static str {
    match role {
        SwarmRolePreset::Director => "Pacing and story",
        SwarmRolePreset::Motion => "Visuals and type",
        SwarmRolePreset::Sound => "Music and SFX",
        SwarmRolePreset::Critic => "Checks and notes",
        SwarmRolePreset::Research => "Refs and media",
    }
}

fn model_display_name(state: &AppState, provider_key: &str, model_id: Option<&str>) -> String {
    let key = normalize_provider_key(provider_key);
    let Some(id) = model_id.filter(|m| !m.trim().is_empty()) else {
        return "Default".to_string();
    };
    state
        .agent_model_lists
        .get(key)
        .and_then(|list| list.models.iter().find(|m| m.id == id))
        .map(|m| m.name.clone())
        .unwrap_or_else(|| id.to_string())
}

fn slot_model_display(state: &AppState, slot: &SwarmSlotDraft) -> String {
    model_display_name(state, &slot.provider, slot.model.as_deref())
}

fn worker_bar_color(status: SwarmWorkerStatus, theme: &KinoTheme) -> gpui::Hsla {
    match status {
        SwarmWorkerStatus::Running => theme.ok,
        SwarmWorkerStatus::Paused => theme.needs_orange,
        SwarmWorkerStatus::Failed => theme.err,
        SwarmWorkerStatus::Done => theme.fg_mid.opacity(0.65),
        SwarmWorkerStatus::Queued | SwarmWorkerStatus::Stopped => theme.fg2.opacity(0.45),
    }
}

/// Surface-aware colors for Swarm mode tabs and team editor so Light mode over dark Home
/// backdrop footage stays just as crisp as Dark mode and Light chat popovers.
#[derive(Clone, Copy)]
struct SwarmPalette {
    dark_surface: bool,
    ink: gpui::Hsla,
    ink_mid: gpui::Hsla,
    ink_dim: gpui::Hsla,
    well_bg: gpui::Hsla,
    row_bg: gpui::Hsla,
    picker_bg: gpui::Hsla,
    selected_bg: gpui::Hsla,
}

impl SwarmPalette {
    fn new(dark_surface: bool, theme: &KinoTheme) -> Self {
        if dark_surface {
            Self {
                dark_surface: true,
                ink: crate::theme::hex(0xf3f5f9),
                ink_mid: hexa(0xeef2f8c4),
                ink_dim: hexa(0xc4cedea6),
                well_bg: hexa(0xffffff0c),
                row_bg: hexa(0xffffff08),
                picker_bg: hexa(0x0b0e14eb),
                selected_bg: hexa(0xffffff24),
            }
        } else {
            Self {
                dark_surface: false,
                ink: theme.fg0,
                ink_mid: theme.fg_mid,
                ink_dim: theme.fg2,
                well_bg: hexa(0x12161f09),
                row_bg: hexa(0x12161f06),
                picker_bg: hexa(0xffffffed),
                selected_bg: theme.fg0.opacity(0.11),
            }
        }
    }
}

/// Compact `Single | Swarm` segmented control shared by the Home and chat agent popovers.
pub fn render_mode_tabs<F>(
    id_prefix: &'static str,
    swarm_mode: bool,
    dark_surface: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Div
where
    F: Fn(SwarmEvent, &mut Window, &mut App) + Clone + 'static,
{
    let pal = SwarmPalette::new(dark_surface, theme);
    let clear = gpui::hsla(0.0, 0.0, 0.0, 0.0);

    let tab = |suffix: &'static str, label: &'static str, target: bool, selected: bool| {
        let on_pick = on_event.clone();
        div()
            .id(SharedString::from(format!("{id_prefix}-{suffix}")))
            .role(gpui::Role::Tab)
            .aria_label(label)
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .h(px(MODE_TABS_H))
            .rounded(px(7.0))
            .bg(if selected { pal.selected_bg } else { clear })
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .font_family(fonts.ui_sans.clone())
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if selected { pal.ink } else { pal.ink_mid })
            .whitespace_nowrap()
            .child(control_wash(7.0, false, theme))
            .on_click(move |_, window, cx| {
                on_pick(SwarmEvent::SetSwarmMode(target), window, cx);
            })
            .child(label)
    };

    div()
        .w_full()
        .p(px(3.0))
        .rounded(px(10.0))
        .bg(pal.well_bg)
        .flex()
        .flex_row()
        .gap(px(2.0))
        .child(tab("single", "Single", false, !swarm_mode))
        .child(tab("swarm", "Swarm", true, swarm_mode))
}

/// Reusable Swarm team editor rendered inside both Home and Project chat agent popovers.
///
/// Offers one-click presets (`Auto`, `Duo`, `Full`), optional `+ Add` up to 4 agents, uniform
/// 2-line matte slot rows, and real inline selectable dropdown lists for Role, Provider, and Model.
pub fn render_swarm_team_editor<F>(
    id_prefix: &'static str,
    state: &AppState,
    dark_surface: bool,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    max_list_h: f32,
    on_event: F,
) -> Div
where
    F: Fn(SwarmEvent, &mut Window, &mut App) + Clone + 'static,
{
    let pal = SwarmPalette::new(dark_surface, theme);
    let clear = gpui::hsla(0.0, 0.0, 0.0, 0.0);
    let video_badge_col = if pal.dark_surface {
        crate::theme::hex(0x58e4b5)
    } else {
        theme.ok
    };

    let current_preset = active_preset(state);
    let can_add = state.swarm_slots.len() < MAX_SWARM_SLOTS;
    let can_remove = state.swarm_slots.len() > MIN_SWARM_SLOTS;
    let active_count = active_swarm_count(state);

    // Preset bar + optional Add button on one aligned row.
    let mut presets_group = div()
        .p(px(2.0))
        .rounded(px(8.0))
        .bg(pal.well_bg)
        .flex()
        .flex_row()
        .gap(px(2.0));
    for preset in SwarmPreset::ALL {
        let is_picked = current_preset == Some(preset);
        let on_preset = on_event.clone();
        presets_group = presets_group.child(
            div()
                .id(SharedString::from(format!(
                    "{id_prefix}-preset-{}",
                    preset.label().to_ascii_lowercase()
                )))
                .role(gpui::Role::Button)
                .relative()
                .h(px(26.0))
                .px(px(10.0))
                .rounded(px(6.0))
                .bg(if is_picked { pal.selected_bg } else { clear })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if is_picked { pal.ink } else { pal.ink_mid })
                .whitespace_nowrap()
                .child(control_wash(6.0, false, theme))
                .on_click(move |_, window, cx| {
                    on_preset(SwarmEvent::ApplyPreset(preset), window, cx);
                })
                .child(preset.label()),
        );
    }

    let on_add = on_event.clone();
    let top_row = div()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(presets_group)
        .when(can_add, |d| {
            d.child(
                div()
                    .id(SharedString::from(format!("{id_prefix}-add-agent")))
                    .role(gpui::Role::Button)
                    .relative()
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .bg(pal.well_bg)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.ink)
                    .whitespace_nowrap()
                    .child(control_wash(8.0, false, theme))
                    .on_click(move |_, window, cx| {
                        on_add(SwarmEvent::AddAgent, window, cx);
                    })
                    .child("+ Add"),
            )
        });

    // Scrollable roster of 2..=4 slots with inline dropdown pickers.
    let mut slots_list = div()
        .id(SharedString::from(format!("{id_prefix}-slots-scroll")))
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .max_h(px(max_list_h))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(6.0));

    for slot in &state.swarm_slots {
        let slot_id = slot.id.clone();
        let role_label = role_display_label(&slot.role);
        let provider_key = normalize_provider_key(&slot.provider);
        let provider_name = provider_label(provider_key);
        let model_name = slot_model_display(state, slot);
        let open_field = state
            .swarm_picker
            .as_ref()
            .filter(|p| p.slot_id == slot_id)
            .map(|p| p.field);

        let role_open = open_field == Some(SwarmPickerField::Role);
        let prov_open = open_field == Some(SwarmPickerField::Provider);
        let model_open = open_field == Some(SwarmPickerField::Model);

        let on_role_btn = on_event.clone();
        let on_prov_btn = on_event.clone();
        let on_model_btn = on_event.clone();
        let on_rm = on_event.clone();
        let id_role_btn = slot_id.clone();
        let id_prov_btn = slot_id.clone();
        let id_model_btn = slot_id.clone();
        let id_rm = slot_id.clone();

        let picker_chevron = |is_open: bool, fg: gpui::Hsla| {
            if is_open {
                chevron_up_mark(fg).into_any_element()
            } else {
                chevron_down_mark(fg).into_any_element()
            }
        };

        let chevron_ink = pal.ink_mid.opacity(0.82);
        let mut card = div()
            .id(SharedString::from(format!("{id_prefix}-slot-{slot_id}")))
            .w_full()
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(10.0))
            .bg(pal.row_bg)
            .flex()
            .flex_col()
            .gap(px(6.0))
            // Line 1: Role picker on the left, Remove button on the right (when > 2 slots).
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "{id_prefix}-role-btn-{slot_id}"
                            )))
                            .role(gpui::Role::Button)
                            .aria_label(format!("Role: {role_label}"))
                            .aria_expanded(role_open)
                            .relative()
                            .h(px(28.0))
                            .px(px(8.0))
                            .rounded(px(7.0))
                            .bg(if role_open { pal.selected_bg } else { clear })
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.ink)
                            .whitespace_nowrap()
                            .child(control_wash(7.0, false, theme))
                            .on_click(move |_, window, cx| {
                                on_role_btn(
                                    SwarmEvent::TogglePicker {
                                        slot_id: id_role_btn.clone(),
                                        field: SwarmPickerField::Role,
                                    },
                                    window,
                                    cx,
                                );
                            })
                            .child(role_label)
                            .child(picker_chevron(role_open, chevron_ink)),
                    )
                    .when(can_remove, |d| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-rm-{slot_id}")))
                                .role(gpui::Role::Button)
                                .relative()
                                .h(px(24.0))
                                .px(px(7.0))
                                .rounded(px(6.0))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .text_color(pal.ink_dim)
                                .child(control_wash(6.0, false, theme))
                                .on_click(move |_, window, cx| {
                                    on_rm(SwarmEvent::RemoveAgent(id_rm.clone()), window, cx);
                                })
                                .child("Remove"),
                        )
                    }),
            )
            // Line 2: Provider picker + full-width Model picker, aligned to the same left edge.
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "{id_prefix}-prov-btn-{slot_id}"
                            )))
                            .role(gpui::Role::Button)
                            .aria_label(format!("Provider: {provider_name}"))
                            .aria_expanded(prov_open)
                            .relative()
                            .h(px(30.0))
                            .px(px(8.0))
                            .rounded(px(7.0))
                            .bg(if prov_open {
                                pal.selected_bg
                            } else {
                                pal.well_bg
                            })
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if prov_open { pal.ink } else { pal.ink_mid })
                            .whitespace_nowrap()
                            .flex_shrink_0()
                            .child(control_wash(7.0, false, theme))
                            .on_click(move |_, window, cx| {
                                on_prov_btn(
                                    SwarmEvent::TogglePicker {
                                        slot_id: id_prov_btn.clone(),
                                        field: SwarmPickerField::Provider,
                                    },
                                    window,
                                    cx,
                                );
                            })
                            .child(agent_app_mark(provider_name, pal.ink_mid))
                            .child(provider_name)
                            .child(picker_chevron(prov_open, chevron_ink)),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "{id_prefix}-model-btn-{slot_id}"
                            )))
                            .role(gpui::Role::Button)
                            .aria_label(format!("Model: {model_name}"))
                            .aria_expanded(model_open)
                            .relative()
                            .flex_1()
                            .min_w(px(0.0))
                            .h(px(30.0))
                            .px(px(9.0))
                            .rounded(px(7.0))
                            .bg(if model_open {
                                pal.selected_bg
                            } else {
                                pal.well_bg
                            })
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if model_open { pal.ink } else { pal.ink_mid })
                            .child(control_wash(7.0, false, theme))
                            .on_click(move |_, window, cx| {
                                on_model_btn(
                                    SwarmEvent::TogglePicker {
                                        slot_id: id_model_btn.clone(),
                                        field: SwarmPickerField::Model,
                                    },
                                    window,
                                    cx,
                                );
                            })
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .flex_1()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(model_name),
                            )
                            .child(picker_chevron(model_open, chevron_ink)),
                    ),
            );

        // Real inline dropdown list when a picker field is open for this slot.
        if let Some(field) = open_field {
            let mut dropdown = div()
                .id(SharedString::from(format!(
                    "{id_prefix}-picker-{slot_id}-{field:?}"
                )))
                .w_full()
                .max_h(px(150.0))
                .overflow_y_scroll()
                .p(px(4.0))
                .rounded(px(8.0))
                .bg(pal.picker_bg)
                .flex()
                .flex_col()
                .gap(px(2.0));

            match field {
                SwarmPickerField::Role => {
                    let cur_role = SwarmRolePreset::parse(&slot.role);
                    for preset in SwarmRolePreset::ALL {
                        let is_picked = cur_role == Some(preset);
                        let on_pick = on_event.clone();
                        let sid = slot_id.clone();
                        let role_key = preset.as_str().to_string();
                        dropdown = dropdown.child(
                            div()
                                .id(SharedString::from(format!(
                                    "{id_prefix}-opt-role-{slot_id}-{}",
                                    preset.as_str()
                                )))
                                .relative()
                                .w_full()
                                .h(px(MODEL_ROW_H))
                                .px(px(10.0))
                                .rounded(px(7.0))
                                .bg(if is_picked { pal.selected_bg } else { clear })
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .cursor_pointer()
                                .child(control_wash(7.0, false, theme))
                                .on_click(move |_, window, cx| {
                                    on_pick(
                                        SwarmEvent::SelectRole {
                                            slot_id: sid.clone(),
                                            role: role_key.clone(),
                                        },
                                        window,
                                        cx,
                                    );
                                })
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if is_picked { pal.ink } else { pal.ink_mid })
                                        .child(preset.label()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(pal.ink_dim)
                                        .whitespace_nowrap()
                                        .child(role_short_hint(preset)),
                                ),
                        );
                    }
                }
                SwarmPickerField::Provider => {
                    for key in PROVIDER_KEYS {
                        let is_picked = provider_key == key;
                        let is_inst = provider_installed(state, key);
                        let label = provider_label(key);
                        let on_pick = on_event.clone();
                        let sid = slot_id.clone();
                        dropdown = dropdown.child(
                            div()
                                .id(SharedString::from(format!(
                                    "{id_prefix}-opt-prov-{slot_id}-{key}"
                                )))
                                .relative()
                                .w_full()
                                .h(px(MODEL_ROW_H))
                                .px(px(10.0))
                                .rounded(px(7.0))
                                .bg(if is_picked { pal.selected_bg } else { clear })
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .cursor_pointer()
                                .child(control_wash(7.0, false, theme))
                                .on_click(move |_, window, cx| {
                                    on_pick(
                                        SwarmEvent::SelectProvider {
                                            slot_id: sid.clone(),
                                            provider: key.to_string(),
                                        },
                                        window,
                                        cx,
                                    );
                                })
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(7.0))
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if is_picked {
                                            pal.ink
                                        } else if is_inst {
                                            pal.ink_mid
                                        } else {
                                            pal.ink_dim.opacity(0.65)
                                        })
                                        .child(agent_app_mark(
                                            label,
                                            if is_picked { pal.ink } else { pal.ink_mid },
                                        ))
                                        .child(label),
                                )
                                .when(!is_inst, |d| {
                                    d.child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(pal.ink_dim.opacity(0.75))
                                            .whitespace_nowrap()
                                            .child("Not installed"),
                                    )
                                }),
                        );
                    }
                }
                SwarmPickerField::Model => {
                    let mut rows: Vec<(Option<String>, String, bool)> =
                        vec![(None, "Default".to_string(), false)];
                    if let Some(list) = state.agent_model_lists.get(provider_key) {
                        for choice in &list.models {
                            rows.push((
                                Some(choice.id.clone()),
                                choice.name.clone(),
                                choice.watches_video,
                            ));
                        }
                    }
                    for (model_id, name, watches_video) in rows {
                        let is_picked = slot.model.as_deref() == model_id.as_deref();
                        let row_key = model_id.as_deref().unwrap_or("default").to_string();
                        let pick_model = model_id.clone();
                        let on_pick = on_event.clone();
                        let sid = slot_id.clone();
                        dropdown = dropdown.child(
                            div()
                                .id(SharedString::from(format!(
                                    "{id_prefix}-opt-model-{slot_id}-{row_key}"
                                )))
                                .relative()
                                .w_full()
                                .h(px(MODEL_ROW_H))
                                .px(px(10.0))
                                .rounded(px(7.0))
                                .bg(if is_picked { pal.selected_bg } else { clear })
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .cursor_pointer()
                                .child(control_wash(7.0, false, theme))
                                .on_click(move |_, window, cx| {
                                    on_pick(
                                        SwarmEvent::SelectModel {
                                            slot_id: sid.clone(),
                                            model: pick_model.clone(),
                                        },
                                        window,
                                        cx,
                                    );
                                })
                                .child(
                                    div()
                                        .min_w(px(0.0))
                                        .flex_1()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if is_picked { pal.ink } else { pal.ink_mid })
                                        .child(name),
                                )
                                .when(watches_video, |d| {
                                    d.child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(video_badge_col)
                                            .whitespace_nowrap()
                                            .child("Video"),
                                    )
                                }),
                        );
                    }
                }
            }
            card = card.child(dropdown);
        }

        slots_list = slots_list.child(card);
    }

    let hint = if active_count > 0 {
        "Type below to steer your team."
    } else {
        "Type in the prompt box and send to launch."
    };

    div()
        .w_full()
        .h_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .font_family(fonts.ui_sans.clone())
        .child(top_row)
        .child(slots_list)
        .child(
            div()
                .flex_shrink_0()
                .w_full()
                .px(px(2.0))
                .text_size(px(11.5))
                .text_color(pal.ink_dim)
                .child(hint),
        )
}

/// Compact live Swarm strip docked directly above the chat message stream while a session exists
/// and has not been dismissed. Clicking any worker pill expands its details and actions.
pub fn render_swarm_live_strip<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Option<Stateful<Div>>
where
    F: Fn(SwarmEvent, &mut Window, &mut App) + Clone + 'static,
{
    let session = state.swarm_session.as_ref()?;
    if state.swarm_strip_dismissed_id.as_deref() == Some(session.id.as_str()) {
        return None;
    }

    let dark = theme.mode == ThemeMode::Dark;
    let strip_bg = if dark {
        hexa(0xffffff07)
    } else {
        hexa(0x12161f06)
    };
    let pill_bg = if dark {
        hexa(0xffffff09)
    } else {
        hexa(0x12161f08)
    };
    let pill_open_bg = theme.fg0.opacity(if dark { 0.14 } else { 0.10 });
    let detail_bg = if dark {
        hexa(0xffffff06)
    } else {
        hexa(0x12161f06)
    };

    let active_count = session
        .workers
        .iter()
        .filter(|w| w.status.is_active())
        .count();
    let any_active = active_count > 0;
    let heading = if any_active {
        format!("Swarm \u{00b7} {active_count} working")
    } else {
        "Swarm finished".to_string()
    };

    let on_hdr_action = on_event.clone();
    let header_action = if any_active {
        div()
            .id("swarm-strip-stop-all")
            .role(gpui::Role::Button)
            .relative()
            .h(px(24.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .bg(theme.err.opacity(0.13))
            .flex()
            .items_center()
            .cursor_pointer()
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.err)
            .whitespace_nowrap()
            .child(control_wash(6.0, false, theme))
            .on_click(move |_, window, cx| {
                on_hdr_action(SwarmEvent::StopAll, window, cx);
            })
            .child("Stop all")
    } else {
        div()
            .id("swarm-strip-dismiss")
            .role(gpui::Role::Button)
            .relative()
            .h(px(24.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .bg(pill_bg)
            .flex()
            .items_center()
            .cursor_pointer()
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.fg_mid)
            .whitespace_nowrap()
            .child(control_wash(6.0, false, theme))
            .on_click(move |_, window, cx| {
                on_hdr_action(SwarmEvent::DismissFinished, window, cx);
            })
            .child("Dismiss")
    };

    let mut pills = div().w_full().flex().flex_row().flex_wrap().gap(px(6.0));

    for worker in &session.workers {
        let wid = worker.spec.id.clone();
        let is_expanded = state.swarm_expanded_worker.as_deref() == Some(wid.as_str());
        let is_targeted = state.swarm_steer_target.as_deref() == Some(wid.as_str());
        let role = role_display_label(&worker.spec.role);
        let status_word = worker_status_word(worker.status);
        let bar_col = worker_bar_color(worker.status, theme);
        let on_expand = on_event.clone();

        pills = pills.child(
            div()
                .id(SharedString::from(format!("swarm-pill-{wid}")))
                .role(gpui::Role::Button)
                .aria_expanded(is_expanded)
                .relative()
                .h(px(30.0))
                .pl(px(7.0))
                .pr(px(10.0))
                .rounded(px(8.0))
                .bg(if is_expanded || is_targeted {
                    pill_open_bg
                } else {
                    pill_bg
                })
                .flex()
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .cursor_pointer()
                .whitespace_nowrap()
                .child(control_wash(8.0, false, theme))
                .on_click(move |_, window, cx| {
                    on_expand(SwarmEvent::ToggleExpandWorker(wid.clone()), window, cx);
                })
                .child(div().w(px(2.5)).h(px(14.0)).rounded(px(2.0)).bg(bar_col))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg0)
                        .child(role),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(if worker.status == SwarmWorkerStatus::Running {
                            theme.ok
                        } else if worker.status == SwarmWorkerStatus::Paused {
                            theme.needs_orange
                        } else if worker.status == SwarmWorkerStatus::Failed {
                            theme.err
                        } else {
                            theme.fg2
                        })
                        .child(status_word),
                ),
        );
    }

    let mut strip = div()
        .id("swarm-live-strip")
        .mx(px(14.0))
        .mb(px(6.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(12.0))
        .bg(strip_bg)
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(7.0))
        .font_family(fonts.ui_sans.clone())
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child(heading),
                )
                .child(header_action),
        )
        .child(pills);

    if let Some(exp_id) = state.swarm_expanded_worker.as_deref()
        && let Some(worker) = session.workers.iter().find(|w| w.spec.id == exp_id)
    {
        let role = role_display_label(&worker.spec.role);
        let prov = worker.spec.provider.label();
        let model = model_display_name(
            state,
            worker.spec.provider.as_str(),
            worker.spec.model.as_deref(),
        );
        let status_word = worker_status_word(worker.status);
        let status_col = match worker.status {
            SwarmWorkerStatus::Running => theme.ok,
            SwarmWorkerStatus::Paused => theme.needs_orange,
            SwarmWorkerStatus::Failed => theme.err,
            SwarmWorkerStatus::Done => theme.fg_mid,
            SwarmWorkerStatus::Queued | SwarmWorkerStatus::Stopped => theme.fg2,
        };
        let detail_text = worker
            .summary
            .as_deref()
            .or(worker.error.as_deref())
            .unwrap_or("")
            .trim()
            .to_string();
        let wid = worker.spec.id.clone();
        let is_targeted = state.swarm_steer_target.as_deref() == Some(wid.as_str());
        let wid_target = wid.clone();
        let wid_pause = wid.clone();
        let wid_stop = wid;
        let on_target = on_event.clone();
        let on_pause = on_event.clone();
        let on_stop = on_event;

        let mut detail = div()
            .w_full()
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(9.0))
            .bg(detail_bg)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex_1()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg0)
                            .child(format!("{role} \u{00b7} {prov} \u{00b7} {model}")),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(status_col)
                            .whitespace_nowrap()
                            .child(status_word),
                    ),
            );

        if !detail_text.is_empty() {
            detail = detail.child(
                div()
                    .w_full()
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .text_color(theme.fg_mid)
                    .child(detail_text),
            );
        }

        if worker.status.is_active() {
            let next_target = if is_targeted { None } else { Some(wid_target) };
            detail = detail.child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "swarm-target-{}",
                                worker.spec.id
                            )))
                            .role(gpui::Role::Button)
                            .relative()
                            .h(px(26.0))
                            .px(px(9.0))
                            .rounded(px(7.0))
                            .bg(if is_targeted { pill_open_bg } else { pill_bg })
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_targeted { theme.fg0 } else { theme.fg_mid })
                            .whitespace_nowrap()
                            .child(control_wash(7.0, false, theme))
                            .on_click(move |_, window, cx| {
                                on_target(
                                    SwarmEvent::SetSteerTarget(next_target.clone()),
                                    window,
                                    cx,
                                );
                            })
                            .child(if is_targeted {
                                "Steering"
                            } else {
                                "Steer only"
                            }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("swarm-pause-{wid_pause}")))
                            .role(gpui::Role::Button)
                            .relative()
                            .h(px(26.0))
                            .px(px(9.0))
                            .rounded(px(7.0))
                            .bg(pill_bg)
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg_mid)
                            .whitespace_nowrap()
                            .child(control_wash(7.0, false, theme))
                            .on_click(move |_, window, cx| {
                                on_pause(SwarmEvent::PauseWorker(wid_pause.clone()), window, cx);
                            })
                            .child(if worker.status == SwarmWorkerStatus::Paused {
                                "Resume"
                            } else {
                                "Pause"
                            }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("swarm-stop-{wid_stop}")))
                            .role(gpui::Role::Button)
                            .relative()
                            .h(px(26.0))
                            .px(px(9.0))
                            .rounded(px(7.0))
                            .bg(theme.err.opacity(0.12))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.err)
                            .whitespace_nowrap()
                            .child(control_wash(7.0, false, theme))
                            .on_click(move |_, window, cx| {
                                on_stop(SwarmEvent::StopWorker(wid_stop.clone()), window, cx);
                            })
                            .child("Stop"),
                    ),
            );
        }

        strip = strip.child(detail);
    }

    Some(strip)
}

/// Resolves the role label of the active steer target if one is selected and still active.
pub fn active_steer_target_label(state: &AppState) -> Option<String> {
    let target_id = state.swarm_steer_target.as_deref()?;
    let session = state.swarm_session.as_ref()?;
    let worker = session
        .workers
        .iter()
        .find(|w| w.spec.id == target_id && w.status.is_active())?;
    Some(role_display_label(&worker.spec.role))
}

/// Returns the provider kind label for tests and callers.
pub fn default_provider_kind() -> ProviderKind {
    ProviderKind::ClaudeCode
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_and_add_remove_respect_bounds() {
        let mut state = AppState::demo_empty_1s();
        ensure_default_slots(&mut state);
        assert_eq!(state.swarm_slots.len(), 3);
        assert_eq!(active_preset(&state), Some(SwarmPreset::Auto));

        apply_swarm_preset(&mut state, SwarmPreset::Duo);
        assert_eq!(state.swarm_slots.len(), 2);
        assert_eq!(active_preset(&state), Some(SwarmPreset::Duo));

        apply_swarm_preset(&mut state, SwarmPreset::Full);
        assert_eq!(state.swarm_slots.len(), 4);
        assert_eq!(active_preset(&state), Some(SwarmPreset::Full));
        assert!(!add_swarm_slot(&mut state));

        let first_id = state.swarm_slots[0].id.clone();
        assert!(remove_swarm_slot(&mut state, &first_id));
        assert_eq!(state.swarm_slots.len(), 3);
        assert_eq!(active_preset(&state), None);

        let second_id = state.swarm_slots[0].id.clone();
        assert!(remove_swarm_slot(&mut state, &second_id));
        assert_eq!(state.swarm_slots.len(), MIN_SWARM_SLOTS);

        let third_id = state.swarm_slots[0].id.clone();
        assert!(!remove_swarm_slot(&mut state, &third_id));
    }

    #[test]
    fn direct_role_provider_and_model_selection_work() {
        let mut slot = SwarmSlotDraft {
            id: "s1".to_string(),
            role: "director".to_string(),
            provider: "claude-code".to_string(),
            model: Some("opus".to_string()),
            effort: Some("high".to_string()),
            focus: "story".to_string(),
        };

        select_slot_role(&mut slot, "sound");
        assert_eq!(slot.role, "sound");
        assert_eq!(slot.focus, SwarmRolePreset::Sound.ownership_hint());

        select_slot_provider(&mut slot, "codex");
        assert_eq!(slot.provider, "codex");
        assert!(slot.model.is_none());
        assert!(slot.effort.is_none());

        select_slot_model(&mut slot, Some("gpt-5".to_string()));
        assert_eq!(slot.model.as_deref(), Some("gpt-5"));
        select_slot_model(&mut slot, None);
        assert!(slot.model.is_none());
    }

    #[test]
    fn status_words_are_plain_and_em_dash_free() {
        for status in [
            SwarmWorkerStatus::Queued,
            SwarmWorkerStatus::Running,
            SwarmWorkerStatus::Paused,
            SwarmWorkerStatus::Done,
            SwarmWorkerStatus::Failed,
            SwarmWorkerStatus::Stopped,
        ] {
            let word = worker_status_word(status);
            assert!(!word.is_empty());
            assert!(!word.contains('\u{2014}'));
        }
    }
}
