//! Multi-agent Swarm inline panel inside the chat drawer.
//!
//! Lets the user brain-dump a goal, assemble 2..=4 mixed-provider worker slots (role, provider,
//! model), launch concurrent workers, and monitor or steer the active roster.

use gpui::{App, Div, FontWeight, SharedString, Stateful, Window, div, prelude::*, px};
use kino_agent::providers::ProviderKind;
use kino_agent::swarm::{SwarmRolePreset, SwarmWorkerStatus, default_roster_for_providers};

use crate::components::{ChipTone, agent_app_mark, badge_chip, control_wash};
use crate::input::render_editable_multiline;
use crate::model_switch::{
    PROVIDER_KEYS, normalize_provider_key, provider_installed, provider_label,
};
use crate::state::{AppState, SwarmSlotDraft};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};

/// Minimum and maximum worker slots editable in the Swarm panel.
pub const MIN_SWARM_SLOTS: usize = 2;
pub const MAX_SWARM_SLOTS: usize = 4;

/// Uniform height of each worker configuration row.
pub const SWARM_ROW_H: f32 = 44.0;

/// Interactive events emitted by the Swarm chip and inline panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwarmEvent {
    TogglePanel,
    FocusGoal,
    FocusSteer,
    CycleRole(String),
    CycleProvider(String),
    CycleModel(String),
    AddAgent,
    RemoveAgent(String),
    LaunchSwarm,
    SteerAll,
    PauseWorker(String),
    StopWorker(String),
    StopAll,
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

/// Builds default starter slots cycling across installed providers.
pub fn ensure_default_slots(state: &mut AppState) {
    if !state.swarm_slots.is_empty() {
        return;
    }
    let available: Vec<ProviderKind> = PROVIDER_KEYS
        .iter()
        .filter(|k| provider_installed(state, k))
        .filter_map(|k| ProviderKind::parse(k))
        .collect();
    let fallback = if available.is_empty() {
        vec![ProviderKind::ClaudeCode, ProviderKind::Codex]
    } else {
        available
    };
    let roster = default_roster_for_providers(&fallback);
    state.swarm_slots = roster
        .into_iter()
        .take(MAX_SWARM_SLOTS)
        .map(|spec| SwarmSlotDraft {
            id: spec.id,
            role: spec.role,
            provider: spec.provider.as_str().to_string(),
            model: spec.model,
            effort: spec.effort,
            focus: spec.focus,
        })
        .collect();
}

/// Cycles a slot's role through `Director -> Motion -> Sound -> Critic -> Research`.
pub fn cycle_slot_role(slot: &mut SwarmSlotDraft) {
    let presets = SwarmRolePreset::ALL;
    let current = SwarmRolePreset::parse(&slot.role).unwrap_or(SwarmRolePreset::Director);
    let next_idx = presets
        .iter()
        .position(|p| *p == current)
        .map(|idx| (idx + 1) % presets.len())
        .unwrap_or(0);
    let next = presets[next_idx];
    slot.role = next.as_str().to_string();
    slot.focus = next.ownership_hint().to_string();
}

/// Cycles a slot's provider through installed providers, resetting model when switching.
pub fn cycle_slot_provider(slot: &mut SwarmSlotDraft, installed_keys: &[&str]) {
    let pool: Vec<&str> = if installed_keys.is_empty() {
        PROVIDER_KEYS.to_vec()
    } else {
        installed_keys.to_vec()
    };
    let cur = normalize_provider_key(&slot.provider);
    let next_idx = pool
        .iter()
        .position(|k| normalize_provider_key(k) == cur)
        .map(|idx| (idx + 1) % pool.len())
        .unwrap_or(0);
    let next = pool[next_idx];
    if normalize_provider_key(next) != cur {
        slot.provider = normalize_provider_key(next).to_string();
        slot.model = None;
        slot.effort = None;
    }
}

/// Cycles a slot's model through `Default` plus the provider's known models.
pub fn cycle_slot_model(slot: &mut SwarmSlotDraft, model_ids: &[String]) {
    if model_ids.is_empty() {
        slot.model = None;
        return;
    }
    let next = match slot.model.as_deref() {
        None => Some(model_ids[0].clone()),
        Some(cur) => model_ids
            .iter()
            .position(|m| m == cur)
            .and_then(|idx| model_ids.get(idx + 1).cloned()),
    };
    slot.model = next;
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
    let installed: Vec<&str> = PROVIDER_KEYS
        .iter()
        .copied()
        .filter(|k| provider_installed(state, k))
        .collect();
    let provider_key = if installed.is_empty() {
        PROVIDER_KEYS[state.swarm_slots.len() % PROVIDER_KEYS.len()]
    } else {
        installed[state.swarm_slots.len() % installed.len()]
    };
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
    state.swarm_slots.len() < before
}

fn slot_model_display(state: &AppState, slot: &SwarmSlotDraft) -> String {
    let key = normalize_provider_key(&slot.provider);
    let Some(id) = slot.model.as_deref() else {
        return "Default".to_string();
    };
    state
        .agent_model_lists
        .get(key)
        .and_then(|list| list.models.iter().find(|m| m.id == id))
        .map(|m| m.name.clone())
        .unwrap_or_else(|| id.to_string())
}

/// Quiet `Swarm` chip rendered in the chat drawer header (`Swarm` or `Swarm N`).
pub fn render_swarm_chip<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Stateful<Div>
where
    F: Fn(SwarmEvent, &mut Window, &mut App) + Clone + 'static,
{
    crate::ui_rules::claim_control(crate::ui_rules::ControlRole::SwarmPanel, "chat-swarm-chip");
    let active_count = active_swarm_count(state);
    let open = state.swarm_open;
    let dark = theme.mode == ThemeMode::Dark;
    let label = if active_count > 0 {
        format!("Swarm {active_count}")
    } else {
        "Swarm".to_string()
    };
    let (bg, fg) = if open {
        (theme.fg0.opacity(if dark { 0.14 } else { 0.10 }), theme.fg0)
    } else if active_count > 0 {
        (theme.ok.opacity(0.14), theme.ok)
    } else {
        (
            theme.fg0.opacity(if dark { 0.05 } else { 0.045 }),
            theme.fg_mid,
        )
    };
    let r = if crate::theme::matte_look() {
        8.0
    } else {
        999.0
    };
    div()
        .id("chat-swarm-chip")
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .aria_expanded(open)
        .relative()
        .h(px(Geometry::BTN_COMPACT_H))
        .px(px(10.0))
        .rounded(px(r))
        .bg(bg)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .font_family(fonts.ui_sans.clone())
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .whitespace_nowrap()
        .cursor_pointer()
        .child(control_wash(r, false, theme))
        .on_click(move |_, window, cx| on_event(SwarmEvent::TogglePanel, window, cx))
        .child(label)
}

/// Renders the inline Swarm panel when `state.swarm_open` is true.
pub fn render_swarm_panel<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    goal_focused: bool,
    steer_focused: bool,
    on_event: F,
) -> Option<Stateful<Div>>
where
    F: Fn(SwarmEvent, &mut Window, &mut App) + Clone + 'static,
{
    if !state.swarm_open {
        return None;
    }
    let dark = theme.mode == ThemeMode::Dark;
    let panel_bg = if dark {
        hexa(0xffffff07)
    } else {
        hexa(0x12161f06)
    };
    let row_bg = if dark {
        hexa(0xffffff08)
    } else {
        hexa(0x12161f08)
    };
    let input_bg = if dark {
        hexa(0x0f111688)
    } else {
        hex(0xffffff)
    };
    let can_remove = state.swarm_slots.len() > MIN_SWARM_SLOTS;
    let can_add = state.swarm_slots.len() < MAX_SWARM_SLOTS;
    let on_close = on_event.clone();
    let on_goal = on_event.clone();

    let mut panel = div()
        .id("swarm-inline-panel")
        .mx(px(14.0))
        .mb(px(8.0))
        .p(px(12.0))
        .overflow_y_scroll()
        .rounded(px(14.0))
        .bg(panel_bg)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .font_family(fonts.ui_sans.clone())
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
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child("Swarm"),
                )
                .child(
                    div()
                        .id("swarm-close")
                        .h(px(26.0))
                        .px(px(8.0))
                        .rounded(px(7.0))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .text_color(theme.fg_mid)
                        .child(control_wash(7.0, false, theme))
                        .on_click(move |_, window, cx| {
                            on_close(SwarmEvent::TogglePanel, window, cx)
                        })
                        .child("Close"),
                ),
        )
        .child(
            div()
                .id("swarm-goal-input")
                .w_full()
                .min_h(px(44.0))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(10.0))
                .bg(input_bg)
                .cursor_text()
                .on_click(move |_, window, cx| on_goal(SwarmEvent::FocusGoal, window, cx))
                .child(render_editable_multiline(
                    &state.swarm_goal_draft,
                    "Brain dump your goal...",
                    goal_focused,
                    theme.fg2,
                    theme.fg0,
                    theme,
                )),
        );

    // Editable 2..=4 mixed-provider worker rows (uniform 44px height, shared left edge).
    let mut slots_box = div().w_full().flex().flex_col().gap(px(6.0));
    for slot in &state.swarm_slots {
        let slot_id = slot.id.clone();
        let role_label = SwarmRolePreset::parse(&slot.role)
            .map(SwarmRolePreset::label)
            .unwrap_or(&slot.role)
            .to_string();
        let provider_key = normalize_provider_key(&slot.provider);
        let provider_name = provider_label(provider_key);
        let model_name = slot_model_display(state, slot);

        let on_role = on_event.clone();
        let on_prov = on_event.clone();
        let on_model = on_event.clone();
        let on_rm = on_event.clone();
        let id_role = slot_id.clone();
        let id_prov = slot_id.clone();
        let id_model = slot_id.clone();
        let id_rm = slot_id.clone();

        slots_box = slots_box.child(
            div()
                .id(SharedString::from(format!("swarm-slot-{slot_id}")))
                .w_full()
                .h(px(SWARM_ROW_H))
                .px(px(8.0))
                .rounded(px(10.0))
                .bg(row_bg)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .id(SharedString::from(format!("swarm-role-{slot_id}")))
                        .h(px(Geometry::BTN_COMPACT_H))
                        .px(px(9.0))
                        .rounded(px(8.0))
                        .bg(theme.fg0.opacity(if dark { 0.11 } else { 0.08 }))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .whitespace_nowrap()
                        .child(control_wash(8.0, false, theme))
                        .on_click(move |_, window, cx| {
                            on_role(SwarmEvent::CycleRole(id_role.clone()), window, cx);
                        })
                        .child(role_label),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("swarm-provider-{slot_id}")))
                        .h(px(Geometry::BTN_COMPACT_H))
                        .px(px(8.0))
                        .rounded(px(8.0))
                        .bg(theme.fg0.opacity(if dark { 0.06 } else { 0.05 }))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg_mid)
                        .whitespace_nowrap()
                        .child(control_wash(8.0, false, theme))
                        .on_click(move |_, window, cx| {
                            on_prov(SwarmEvent::CycleProvider(id_prov.clone()), window, cx);
                        })
                        .child(agent_app_mark(provider_name, theme.fg_mid))
                        .child(provider_name),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("swarm-model-{slot_id}")))
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(Geometry::BTN_COMPACT_H))
                        .px(px(8.0))
                        .rounded(px(8.0))
                        .bg(theme.fg0.opacity(if dark { 0.04 } else { 0.035 }))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .text_color(theme.fg1)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(control_wash(8.0, false, theme))
                        .on_click(move |_, window, cx| {
                            on_model(SwarmEvent::CycleModel(id_model.clone()), window, cx);
                        })
                        .child(model_name),
                )
                .when(can_remove, |d| {
                    d.child(
                        div()
                            .id(SharedString::from(format!("swarm-remove-{slot_id}")))
                            .h(px(Geometry::BTN_COMPACT_H))
                            .px(px(7.0))
                            .rounded(px(8.0))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .text_color(theme.fg1)
                            .bg(theme.fg0.opacity(if dark { 0.05 } else { 0.04 }))
                            .child(control_wash(8.0, false, theme))
                            .on_click(move |_, window, cx| {
                                on_rm(SwarmEvent::RemoveAgent(id_rm.clone()), window, cx);
                            })
                            .child("Remove"),
                    )
                }),
        );
    }
    panel = panel.child(slots_box);

    // Add agent + Launch swarm row (36px primary button, zero arrows).
    let on_add = on_event.clone();
    let on_launch = on_event.clone();
    panel = panel.child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(if can_add {
                div()
                    .id("swarm-add-agent")
                    .h(px(Geometry::BTN_COMPACT_H))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .bg(theme.fg0.opacity(0.06))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.fg_mid)
                    .child(control_wash(8.0, false, theme))
                    .on_click(move |_, window, cx| on_add(SwarmEvent::AddAgent, window, cx))
                    .child("+ Add agent")
                    .into_any_element()
            } else {
                div().into_any_element()
            })
            .child(
                div()
                    .id("swarm-launch")
                    .h(px(36.0))
                    .px(px(14.0))
                    .rounded(px(9.0))
                    .bg(hex(0x2563eb))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hex(0xffffff))
                    .whitespace_nowrap()
                    .child(control_wash(9.0, true, theme))
                    .on_click(move |_, window, cx| on_launch(SwarmEvent::LaunchSwarm, window, cx))
                    .child("Launch swarm"),
            ),
    );

    // Active or recent session live roster.
    if let Some(session) = &state.swarm_session {
        let any_active = session.workers.iter().any(|w| w.status.is_active());
        let mut roster = div().w_full().pt(px(6.0)).flex().flex_col().gap(px(6.0));

        let on_stop_all = on_event.clone();
        roster = roster.child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child("Active roster"),
                )
                .when(any_active, |d| {
                    d.child(
                        div()
                            .id("swarm-stop-all")
                            .h(px(26.0))
                            .px(px(9.0))
                            .rounded(px(7.0))
                            .bg(theme.err.opacity(0.14))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.err)
                            .on_click(move |_, window, cx| {
                                on_stop_all(SwarmEvent::StopAll, window, cx);
                            })
                            .child("Stop all"),
                    )
                }),
        );

        for (slot_num, worker) in session.workers.iter().enumerate() {
            let role_label = SwarmRolePreset::parse(&worker.spec.role)
                .map(SwarmRolePreset::label)
                .unwrap_or(&worker.spec.role);
            let prov_label = worker.spec.provider.label();
            let model_tag = worker
                .spec
                .model
                .as_deref()
                .filter(|m| !m.trim().is_empty())
                .unwrap_or("Default");
            let status_word = worker_status_word(worker.status);
            let status_color = match worker.status {
                SwarmWorkerStatus::Running => theme.ok,
                SwarmWorkerStatus::Paused => theme.needs_orange,
                SwarmWorkerStatus::Failed => theme.err,
                SwarmWorkerStatus::Done => theme.fg_mid,
                SwarmWorkerStatus::Queued | SwarmWorkerStatus::Stopped => theme.fg2,
            };
            let wid = worker.spec.id.clone();
            let wid_stop = wid.clone();
            let on_pause = on_event.clone();
            let on_stop = on_event.clone();
            let badge_text = format!("Agent {}", slot_num + 1);
            let detail = format!("{role_label} \u{00b7} {prov_label} \u{00b7} {model_tag}");

            roster = roster.child(
                div()
                    .id(SharedString::from(format!("swarm-worker-{wid}")))
                    .w_full()
                    .px(px(9.0))
                    .py(px(7.0))
                    .rounded(px(10.0))
                    .bg(row_bg)
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(7.0))
                            .child(badge_chip(
                                badge_text,
                                ChipTone::Agent(slot_num),
                                theme,
                                fonts,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg0)
                                    .child(detail),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(status_color)
                                    .whitespace_nowrap()
                                    .child(status_word),
                            ),
                    )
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
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(px(11.5))
                                    .text_color(theme.fg2)
                                    .child(
                                        worker
                                            .summary
                                            .as_deref()
                                            .or(worker.error.as_deref())
                                            .unwrap_or("")
                                            .to_string(),
                                    ),
                            )
                            .when(worker.status.is_active(), |d| {
                                d.child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "swarm-pause-{wid}"
                                                )))
                                                .h(px(24.0))
                                                .px(px(7.0))
                                                .rounded(px(6.0))
                                                .bg(theme.fg0.opacity(0.06))
                                                .flex()
                                                .items_center()
                                                .cursor_pointer()
                                                .text_size(px(11.5))
                                                .text_color(theme.fg_mid)
                                                .child(control_wash(6.0, false, theme))
                                                .on_click(move |_, window, cx| {
                                                    on_pause(
                                                        SwarmEvent::PauseWorker(wid.clone()),
                                                        window,
                                                        cx,
                                                    );
                                                })
                                                .child(
                                                    if worker.status == SwarmWorkerStatus::Paused {
                                                        "Resume"
                                                    } else {
                                                        "Pause"
                                                    },
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "swarm-stop-{wid_stop}"
                                                )))
                                                .h(px(24.0))
                                                .px(px(7.0))
                                                .rounded(px(6.0))
                                                .bg(theme.err.opacity(0.12))
                                                .flex()
                                                .items_center()
                                                .cursor_pointer()
                                                .text_size(px(11.5))
                                                .text_color(theme.err)
                                                .child(control_wash(6.0, false, theme))
                                                .on_click(move |_, window, cx| {
                                                    on_stop(
                                                        SwarmEvent::StopWorker(wid_stop.clone()),
                                                        window,
                                                        cx,
                                                    );
                                                })
                                                .child("Stop"),
                                        ),
                                )
                            }),
                    ),
            );
        }

        if any_active {
            let on_steer_focus = on_event.clone();
            let on_steer_send = on_event;
            roster = roster.child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("swarm-steer-input")
                            .flex_1()
                            .min_w(px(0.0))
                            .h(px(Geometry::BTN_COMPACT_H))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .bg(input_bg)
                            .flex()
                            .items_center()
                            .cursor_text()
                            .on_click(move |_, window, cx| {
                                on_steer_focus(SwarmEvent::FocusSteer, window, cx);
                            })
                            .child(render_editable_multiline(
                                &state.swarm_steer_draft,
                                "Steer all agents...",
                                steer_focused,
                                theme.fg2,
                                theme.fg0,
                                theme,
                            )),
                    )
                    .child(
                        div()
                            .id("swarm-steer-send")
                            .h(px(Geometry::BTN_COMPACT_H))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .bg(theme.fg0.opacity(0.11))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.fg0)
                            .whitespace_nowrap()
                            .child(control_wash(8.0, false, theme))
                            .on_click(move |_, window, cx| {
                                on_steer_send(SwarmEvent::SteerAll, window, cx);
                            })
                            .child("Steer all"),
                    ),
            );
        }
        panel = panel.child(roster);
    }

    Some(panel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_slots_and_add_remove_respect_bounds() {
        let mut state = AppState::demo_empty_1s();
        ensure_default_slots(&mut state);
        assert_eq!(state.swarm_slots.len(), 3);

        assert!(add_swarm_slot(&mut state));
        assert_eq!(state.swarm_slots.len(), MAX_SWARM_SLOTS);
        assert!(!add_swarm_slot(&mut state));

        let first_id = state.swarm_slots[0].id.clone();
        assert!(remove_swarm_slot(&mut state, &first_id));
        let second_id = state.swarm_slots[0].id.clone();
        assert!(remove_swarm_slot(&mut state, &second_id));
        assert_eq!(state.swarm_slots.len(), MIN_SWARM_SLOTS);

        let third_id = state.swarm_slots[0].id.clone();
        assert!(!remove_swarm_slot(&mut state, &third_id));
    }

    #[test]
    fn role_provider_and_model_cycling_work_cleanly() {
        let mut slot = SwarmSlotDraft {
            id: "s1".to_string(),
            role: "director".to_string(),
            provider: "claude-code".to_string(),
            model: Some("opus".to_string()),
            effort: Some("high".to_string()),
            focus: "story".to_string(),
        };

        cycle_slot_role(&mut slot);
        assert_eq!(slot.role, "motion");
        cycle_slot_role(&mut slot);
        assert_eq!(slot.role, "sound");

        cycle_slot_provider(&mut slot, &["claude-code", "codex", "agy"]);
        assert_eq!(slot.provider, "codex");
        assert!(slot.model.is_none());
        assert!(slot.effort.is_none());

        let models = vec!["gpt-5".to_string(), "gpt-5-mini".to_string()];
        cycle_slot_model(&mut slot, &models);
        assert_eq!(slot.model.as_deref(), Some("gpt-5"));
        cycle_slot_model(&mut slot, &models);
        assert_eq!(slot.model.as_deref(), Some("gpt-5-mini"));
        cycle_slot_model(&mut slot, &models);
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
