//! Active-project model indicator pill and safe mid-chat model/provider switcher.
//!
//! Displays the active project's current provider, model, and effort quietly at the composer's
//! left edge. Clicking toggles an anchored switcher popover above the composer with a pure-Rust
//! token and prompt-cache reset advisory (`analyze_model_switch`) covering all 5 edge cases.

use gpui::{App, Div, FontWeight, SharedString, Stateful, Window, deferred, div, prelude::*, px};

use crate::components::{agent_app_mark, control_wash};
use crate::new_video::{chosen_effort, chosen_model, effort_label};
use crate::state::{AppState, PendingModelSwitch};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};

/// Known provider keys in display order.
pub const PROVIDER_KEYS: [&str; 3] = ["claude-code", "codex", "agy"];

/// Height of every selectable model row inside the switcher list.
pub const MODEL_ROW_H: f32 = 34.0;

/// Events emitted by the composer model pill and its anchored switcher popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelSwitchEvent {
    TogglePopover,
    ClosePopover,
    BrowseProvider(String),
    OpenAgentSettings,
    PickTarget {
        provider: String,
        model: Option<String>,
        effort: Option<String>,
    },
    ConfirmSwitch {
        reset_session: bool,
        stop_active: bool,
    },
    CancelPending,
    /// Unified Swarm team editor events hosted inside the composer popover.
    Swarm(crate::swarm_sheet::SwarmEvent),
}

/// Snapshot of the current model/provider state fed into `analyze_model_switch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSwitchContext {
    pub current_provider: String,
    pub current_model: Option<String>,
    pub current_effort: Option<String>,
    pub current_watches_video: bool,
    pub target_provider: String,
    pub target_model: Option<String>,
    pub target_effort: Option<String>,
    pub target_watches_video: bool,
    pub message_count: usize,
    pub has_session: bool,
    pub any_working: bool,
}

/// Action button layout shown when confirming a model/provider switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchConfirmMode {
    /// Brand-new empty idle chat: apply immediately in one click.
    Immediate,
    /// Active turn is running: offer waiting for next turn or stopping now.
    RunningTurn,
    /// Idle chat switching to a different provider: always starts a fresh session.
    CrossProvider,
    /// Idle chat switching model or effort on the same provider: offer keep vs fresh session.
    SameProvider,
}

/// Pure-Rust analysis of token cost, cache reset, capability, and running-turn impacts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSwitchAdvisory {
    pub requires_confirm: bool,
    pub mode: SwitchConfirmMode,
    pub warnings: Vec<String>,
    pub strong_fresh_hint: bool,
    pub provider_changed: bool,
    pub model_changed: bool,
    pub effort_changed: bool,
    pub video_downgrade: bool,
    pub is_noop: bool,
}

/// Canonical display label for a provider key (`claude-code`, `codex`, `agy`).
pub fn provider_label(key: &str) -> &'static str {
    match key.to_ascii_lowercase().as_str() {
        "codex" => "Codex",
        "agy" | "antigravity" => "Antigravity",
        _ => "Claude Code",
    }
}

/// Normalizes a provider label or key to its canonical settings key.
pub fn normalize_provider_key(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "codex" => "codex",
        "agy" | "antigravity" => "agy",
        _ => "claude-code",
    }
}

/// Whether `provider_key` is installed on this Mac (returns `true` before the first probe).
pub fn provider_installed(state: &AppState, provider_key: &str) -> bool {
    let Some(conns) = state.connections.as_ref() else {
        return true;
    };
    let target = normalize_provider_key(provider_key);
    conns
        .agents
        .iter()
        .find(|(client, _)| normalize_provider_key(client.label()) == target)
        .map(|(_, link)| !matches!(link, kino_agent::connections::AgentLink::NotInstalled))
        .unwrap_or(true)
}

fn effort_rank(effort: Option<&str>) -> u8 {
    match effort
        .map(|e| e.trim().to_ascii_lowercase())
        .as_deref()
        .unwrap_or("")
    {
        "" | "default" => 0,
        "minimal" | "low" => 1,
        "medium" => 2,
        "high" => 3,
        "xhigh" | "extra high" => 4,
        "max" => 5,
        "ultra" => 6,
        _ => 2,
    }
}

fn is_high_effort(effort: Option<&str>) -> bool {
    matches!(
        effort
            .map(|e| e.trim().to_ascii_lowercase())
            .as_deref()
            .unwrap_or(""),
        "high" | "xhigh" | "extra high" | "max" | "ultra"
    )
}

fn clean_opt(value: Option<&str>) -> Option<&str> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
}

/// Evaluates all 5 token, cache-reset, video-capability, and mid-turn switch edge cases.
pub fn analyze_model_switch(ctx: &ModelSwitchContext) -> ModelSwitchAdvisory {
    let cur_provider = normalize_provider_key(&ctx.current_provider);
    let tgt_provider = normalize_provider_key(&ctx.target_provider);
    let cur_model = clean_opt(ctx.current_model.as_deref());
    let tgt_model = clean_opt(ctx.target_model.as_deref());
    let cur_effort = clean_opt(ctx.current_effort.as_deref());
    let tgt_effort = clean_opt(ctx.target_effort.as_deref());

    let provider_changed = cur_provider != tgt_provider;
    let model_changed = provider_changed || cur_model != tgt_model;
    let effort_changed = !provider_changed && cur_effort != tgt_effort;
    let video_downgrade = ctx.current_watches_video && !ctx.target_watches_video;
    let is_noop = !provider_changed && !model_changed && !effort_changed;

    let active_chat = ctx.message_count > 0 || ctx.has_session || ctx.any_working;
    if is_noop || !active_chat {
        return ModelSwitchAdvisory {
            requires_confirm: false,
            mode: SwitchConfirmMode::Immediate,
            warnings: Vec::new(),
            strong_fresh_hint: false,
            provider_changed,
            model_changed,
            effort_changed,
            video_downgrade,
            is_noop,
        };
    }

    let mut warnings = Vec::new();
    let mut strong_fresh_hint = false;

    // 1. Cross-provider switch.
    if provider_changed {
        warnings.push(format!(
            "CLI sessions do not transfer from {} to {}. Prompt cache resets and the new provider starts a fresh session and re-reads project state.",
            provider_label(cur_provider),
            provider_label(tgt_provider),
        ));
    } else if model_changed {
        // 2. Same-provider model change.
        let count = ctx.message_count.max(1);
        let msg_word = if count == 1 { "message" } else { "messages" };
        if ctx.message_count >= 8 {
            strong_fresh_hint = true;
            warnings.push(format!(
                "Prompt cache resets for the new model. Keeping this chat re-sends {count} {msg_word} at full uncached input token cost. Starting a fresh session saves tokens."
            ));
        } else {
            warnings.push(format!(
                "Prompt cache resets for the new model. Keeping this chat re-sends {count} {msg_word} at full uncached input token cost."
            ));
        }
    }

    // 3. Effort / reasoning level change.
    if effort_changed || (provider_changed && is_high_effort(tgt_effort)) {
        if tgt_provider == "agy" && effort_changed {
            warnings.push(
                "On Antigravity, changing effort switches the model variant and resets the prompt cache."
                    .to_string(),
            );
        }
        if is_high_effort(tgt_effort) && effort_rank(tgt_effort) > effort_rank(cur_effort) {
            let level = effort_label(tgt_effort.unwrap_or("high"));
            warnings.push(format!(
                "Moving up to {level} effort increases reasoning output token usage and can invalidate the prompt cache."
            ));
        }
    }

    // 4. Native video-watching downgrade.
    if video_downgrade {
        warnings.push(
            "The new model inspects contact sheets instead of native video, which uses more image tokens on visual checks."
                .to_string(),
        );
    }

    // 5. Active turn running.
    if ctx.any_working {
        warnings.push(
            "A turn is running right now. Stopping mid-turn wastes in-progress tokens.".to_string(),
        );
    }

    let mode = if ctx.any_working {
        SwitchConfirmMode::RunningTurn
    } else if provider_changed {
        SwitchConfirmMode::CrossProvider
    } else {
        SwitchConfirmMode::SameProvider
    };

    ModelSwitchAdvisory {
        requires_confirm: true,
        mode,
        warnings,
        strong_fresh_hint,
        provider_changed,
        model_changed,
        effort_changed,
        video_downgrade,
        is_noop,
    }
}

/// Returns the active provider key shown in the composer pill.
pub fn active_provider_key(state: &AppState) -> &'static str {
    if let Some(chat_provider) = state.active_chat_provider.as_deref()
        && !chat_provider.trim().is_empty()
    {
        return normalize_provider_key(chat_provider);
    }
    normalize_provider_key(&state.settings.selected_agent_app)
}

/// Resolves whether the given provider/model combo supports native video watching.
pub fn model_watches_video(state: &AppState, provider_key: &str, model_id: Option<&str>) -> bool {
    let key = normalize_provider_key(provider_key);
    let Some(list) = state.agent_model_lists.get(key) else {
        return false;
    };
    if let Some(id) = clean_opt(model_id) {
        return list
            .models
            .iter()
            .find(|m| m.id == id)
            .is_some_and(|m| m.watches_video);
    }
    list.models.first().is_some_and(|m| m.watches_video)
}

/// Builds a `ModelSwitchContext` from the live `AppState` and a pending target selection.
pub fn switch_context_for(state: &AppState, target: &PendingModelSwitch) -> ModelSwitchContext {
    let cur_key = active_provider_key(state);
    let cur_model = state.settings.agent_models.get(cur_key).cloned();
    let cur_effort = state.settings.agent_efforts.get(cur_key).cloned();
    let cur_watches = model_watches_video(state, cur_key, cur_model.as_deref());
    let tgt_watches = model_watches_video(state, &target.provider, target.model.as_deref());
    let any_working = state.voice.working || state.crew.iter().any(|c| c.working);
    let message_count = state
        .active_chat_message_count
        .max(state.chat_messages.len());

    ModelSwitchContext {
        current_provider: cur_key.to_string(),
        current_model: cur_model,
        current_effort: cur_effort,
        current_watches_video: cur_watches,
        target_provider: target.provider.clone(),
        target_model: target.model.clone(),
        target_effort: target.effort.clone(),
        target_watches_video: tgt_watches,
        message_count,
        has_session: state.active_chat_has_session,
        any_working,
    }
}

/// Short display label for the active composer pill (`Claude Code · Opus 4.6 · High`).
pub fn active_model_pill_label(state: &AppState) -> String {
    let key = active_provider_key(state);
    let provider = provider_label(key);
    let model = chosen_model(state, provider).map(|m| m.name);
    let effort = chosen_effort(state, provider).map(|e| effort_label(&e));
    match (model, effort) {
        (Some(name), Some(level)) => format!("{provider} \u{00b7} {name} \u{00b7} {level}"),
        (Some(name), None) => format!("{provider} \u{00b7} {name}"),
        (None, Some(level)) => format!("{provider} \u{00b7} Default \u{00b7} {level}"),
        (None, None) => format!("{provider} \u{00b7} Default"),
    }
}

fn effort_options_for_model(
    state: &AppState,
    provider_key: &str,
    model_id: Option<&str>,
) -> Vec<String> {
    let Some(list) = state.agent_model_lists.get(provider_key) else {
        return Vec::new();
    };
    match clean_opt(model_id) {
        Some(id) => list
            .models
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.efforts.clone())
            .unwrap_or_default(),
        None => list.default_efforts.clone(),
    }
}

/// Quiet pill aligned with the composer's left edge showing the active model and effort.
pub fn render_model_pill<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    on_event: F,
) -> Stateful<Div>
where
    F: Fn(ModelSwitchEvent, &mut Window, &mut App) + Clone + 'static,
{
    crate::ui_rules::claim_control(
        crate::ui_rules::ControlRole::ModelSwitcher,
        "chat-model-pill",
    );
    let open = state.model_switch_open;
    let dark = theme.mode == ThemeMode::Dark;
    let active_swarm = crate::swarm_sheet::active_swarm_count(state);
    let in_swarm = state.swarm_mode || active_swarm > 0;
    let label = if in_swarm {
        crate::swarm_sheet::swarm_pill_summary(state)
    } else {
        active_model_pill_label(state)
    };
    let provider_key = active_provider_key(state);
    let (bg, fg) = if open {
        (theme.fg0.opacity(if dark { 0.14 } else { 0.10 }), theme.fg0)
    } else if active_swarm > 0 {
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
    let mut pill = div()
        .id("chat-model-pill")
        .role(gpui::Role::Button)
        .aria_label(if in_swarm {
            label.clone()
        } else {
            format!("Active model: {label}")
        })
        .aria_expanded(open)
        .relative()
        .h(px(Geometry::BTN_COMPACT_H))
        .max_w(px(300.0))
        .px(px(10.0))
        .rounded(px(r))
        .bg(bg)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .font_family(fonts.ui_sans.clone())
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .whitespace_nowrap()
        .overflow_hidden()
        .cursor_pointer()
        .child(control_wash(r, false, theme))
        .on_click(move |_, window, cx| on_event(ModelSwitchEvent::TogglePopover, window, cx));
    if !in_swarm {
        pill = pill.child(agent_app_mark(provider_label(provider_key), fg));
    }
    pill.child(
        div()
            .min_w(px(0.0))
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .child(label),
    )
}

/// Anchored Model & Provider Switcher popover painted cleanly above the composer.
pub fn render_model_popover<F>(
    state: &AppState,
    theme: &KinoTheme,
    fonts: &BundledFonts,
    width: f32,
    on_event: F,
) -> Option<gpui::AnyElement>
where
    F: Fn(ModelSwitchEvent, &mut Window, &mut App) + Clone + 'static,
{
    if !state.model_switch_open {
        return None;
    }
    let dark = theme.mode == ThemeMode::Dark;
    let cur_key = active_provider_key(state);
    let browse_key = state
        .model_switch_provider
        .as_deref()
        .map(normalize_provider_key)
        .unwrap_or(cur_key);
    let installed = provider_installed(state, browse_key);

    let pop_w = (width - 24.0).clamp(320.0, 420.0);
    let surface_bg = if dark { hex(0x181a1f) } else { hex(0xfafbfc) };
    let border_col = if dark {
        hexa(0xffffff1c)
    } else {
        hexa(0x12161f18)
    };
    let well_bg = if dark {
        hexa(0xffffff08)
    } else {
        hexa(0x12161f08)
    };
    let selected_bg = if dark {
        hexa(0x3a82f62e)
    } else {
        hexa(0x2563eb1c)
    };

    // Provider segmented selector row.
    let mut provider_row = div()
        .w_full()
        .p(px(3.0))
        .rounded(px(10.0))
        .bg(well_bg)
        .flex()
        .flex_row()
        .gap(px(2.0));

    for key in PROVIDER_KEYS {
        let label = provider_label(key);
        let is_selected = browse_key == key;
        let is_installed = provider_installed(state, key);
        let on_pick = on_event.clone();
        let fg = if is_selected {
            theme.fg0
        } else if is_installed {
            theme.fg_mid
        } else {
            theme.fg2.opacity(0.6)
        };
        provider_row = provider_row.child(
            div()
                .id(SharedString::from(format!("ms-provider-{key}")))
                .flex_1()
                .min_w(px(0.0))
                .h(px(Geometry::BTN_COMPACT_H))
                .px(px(6.0))
                .rounded(px(8.0))
                .bg(if is_selected {
                    theme.fg0.opacity(if dark { 0.14 } else { 0.10 })
                } else {
                    gpui::hsla(0.0, 0.0, 0.0, 0.0)
                })
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(5.0))
                .cursor_pointer()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .whitespace_nowrap()
                .on_click(move |_, window, cx| {
                    on_pick(
                        ModelSwitchEvent::BrowseProvider(key.to_string()),
                        window,
                        cx,
                    );
                })
                .child(agent_app_mark(label, fg))
                .child(
                    div()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(label),
                ),
        );
    }

    // Current selection being highlighted inside the browsed provider.
    let pending = state.model_switch_pending.as_ref();
    let active_model_id: Option<String> = if let Some(p) = pending
        && normalize_provider_key(&p.provider) == browse_key
    {
        p.model.clone()
    } else {
        state.settings.agent_models.get(browse_key).cloned()
    };
    let active_effort_id: Option<String> = if let Some(p) = pending
        && normalize_provider_key(&p.provider) == browse_key
    {
        p.effort.clone()
    } else {
        state.settings.agent_efforts.get(browse_key).cloned()
    };

    let mut body = div().w_full().flex().flex_col().gap(px(10.0));

    if !installed {
        let on_setup = on_event.clone();
        body = body.child(
            div()
                .w_full()
                .py(px(12.0))
                .px(px(10.0))
                .rounded(px(10.0))
                .bg(well_bg)
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.5))
                        .text_color(theme.fg_mid)
                        .child(format!(
                            "{} is not installed on this Mac.",
                            provider_label(browse_key)
                        )),
                )
                .child(
                    div()
                        .id("ms-setup-provider")
                        .h(px(Geometry::BTN_COMPACT_H))
                        .px(px(12.0))
                        .rounded(px(8.0))
                        .bg(theme.fg0.opacity(0.10))
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.fg0)
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            on_setup(ModelSwitchEvent::OpenAgentSettings, window, cx);
                        })
                        .child("Set up"),
                ),
        );
    } else {
        // Scrollable model list (34px uniform rows, zero dots, zero hairlines).
        let mut model_rows: Vec<(Option<String>, String, bool)> =
            vec![(None, "Default".to_string(), false)];
        if let Some(list) = state.agent_model_lists.get(browse_key) {
            for choice in &list.models {
                model_rows.push((
                    Some(choice.id.clone()),
                    choice.name.clone(),
                    choice.watches_video,
                ));
            }
        }
        let mut list_div = div()
            .id("ms-model-scroll")
            .w_full()
            .max_h(px(180.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0));

        for (model_id, name, watches_video) in model_rows {
            let is_picked = active_model_id.as_deref() == model_id.as_deref();
            let pick_id = model_id.clone();
            let next_effort = {
                let levels = effort_options_for_model(state, browse_key, model_id.as_deref());
                active_effort_id
                    .as_deref()
                    .filter(|e| levels.iter().any(|l| l == e))
                    .map(str::to_string)
            };
            let on_pick = on_event.clone();
            let row_key = model_id.as_deref().unwrap_or("default");
            list_div = list_div.child(
                div()
                    .id(SharedString::from(format!(
                        "ms-model-{browse_key}-{row_key}"
                    )))
                    .w_full()
                    .h(px(MODEL_ROW_H))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .bg(if is_picked {
                        selected_bg
                    } else {
                        gpui::hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .child(control_wash(8.0, false, theme))
                    .on_click(move |_, window, cx| {
                        on_pick(
                            ModelSwitchEvent::PickTarget {
                                provider: browse_key.to_string(),
                                model: pick_id.clone(),
                                effort: next_effort.clone(),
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
                            .text_color(if is_picked { theme.fg0 } else { theme.fg_mid })
                            .child(name),
                    )
                    .when(watches_video, |d| {
                        d.child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.ok)
                                .whitespace_nowrap()
                                .child("Video"),
                        )
                    }),
            );
        }
        body = body.child(list_div);

        // Effort selector row when the selected model offers effort levels.
        let levels = effort_options_for_model(state, browse_key, active_model_id.as_deref());
        if !levels.is_empty() {
            let mut effort_row = div()
                .w_full()
                .p(px(3.0))
                .rounded(px(9.0))
                .bg(well_bg)
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(2.0));
            let choices: Vec<Option<String>> = std::iter::once(None)
                .chain(levels.into_iter().map(Some))
                .collect();
            for level in choices {
                let is_picked = active_effort_id.as_deref() == level.as_deref();
                let label = level
                    .as_deref()
                    .map(effort_label)
                    .unwrap_or_else(|| "Default".to_string());
                let level_key = level.as_deref().unwrap_or("default").to_string();
                let pick_model = active_model_id.clone();
                let pick_effort = level.clone();
                let on_pick = on_event.clone();
                effort_row = effort_row.child(
                    div()
                        .id(SharedString::from(format!("ms-effort-{level_key}")))
                        .flex_1()
                        .min_w(px(46.0))
                        .h(px(28.0))
                        .px(px(6.0))
                        .rounded(px(7.0))
                        .bg(if is_picked {
                            theme.fg0.opacity(if dark { 0.16 } else { 0.12 })
                        } else {
                            gpui::hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if is_picked { theme.fg0 } else { theme.fg_mid })
                        .whitespace_nowrap()
                        .on_click(move |_, window, cx| {
                            on_pick(
                                ModelSwitchEvent::PickTarget {
                                    provider: browse_key.to_string(),
                                    model: pick_model.clone(),
                                    effort: pick_effort.clone(),
                                },
                                window,
                                cx,
                            );
                        })
                        .child(label),
                );
            }
            body = body.child(effort_row);
        }
    }

    // Token / cache-reset confirmation block when switching on an active chat.
    if let Some(target) = pending {
        let ctx = switch_context_for(state, target);
        let advisory = analyze_model_switch(&ctx);
        if advisory.requires_confirm {
            let warn_bg = if dark {
                hexa(0x5c3d1a55)
            } else {
                hexa(0xbd641816)
            };
            let warn_fg = if dark { hex(0xffe0b8) } else { hex(0x7c3a06) };
            let mut warn_box = div()
                .w_full()
                .p(px(10.0))
                .rounded(px(10.0))
                .bg(warn_bg)
                .flex()
                .flex_col()
                .gap(px(6.0));
            for line in &advisory.warnings {
                warn_box = warn_box.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(warn_fg)
                        .line_height(px(16.0))
                        .child(line.clone()),
                );
            }

            let mut actions = div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .pt(px(2.0));

            let on_primary = on_event.clone();
            let on_secondary = on_event.clone();
            let on_cancel = on_event.clone();

            let action_btn =
                |id: &'static str, label: &'static str, bg: gpui::Hsla, fg: gpui::Hsla| {
                    div()
                        .id(id)
                        .h(px(Geometry::BTN_COMPACT_H))
                        .px(px(11.0))
                        .rounded(px(8.0))
                        .bg(bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .whitespace_nowrap()
                        .child(control_wash(8.0, true, theme))
                        .child(label)
                };
            let sapphire_bg = hex(0x2563eb);
            let amber_bg = if dark { hex(0xc2610c) } else { hex(0xb45309) };
            let neutral_bg = theme.fg0.opacity(if dark { 0.12 } else { 0.08 });
            let white_ink = hex(0xffffff);

            match advisory.mode {
                SwitchConfirmMode::RunningTurn => {
                    actions = actions
                        .child(
                            action_btn(
                                "ms-confirm-next-turn",
                                "Apply next turn",
                                sapphire_bg,
                                white_ink,
                            )
                            .on_click(move |_, window, cx| {
                                on_primary(
                                    ModelSwitchEvent::ConfirmSwitch {
                                        reset_session: advisory.provider_changed,
                                        stop_active: false,
                                    },
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .child(
                            action_btn(
                                "ms-confirm-stop-now",
                                "Stop & switch now",
                                amber_bg,
                                white_ink,
                            )
                            .on_click(move |_, window, cx| {
                                on_secondary(
                                    ModelSwitchEvent::ConfirmSwitch {
                                        reset_session: advisory.provider_changed,
                                        stop_active: true,
                                    },
                                    window,
                                    cx,
                                );
                            }),
                        );
                }
                SwitchConfirmMode::SameProvider => {
                    let (keep_bg, keep_fg, fresh_bg, fresh_fg) = if advisory.strong_fresh_hint {
                        (neutral_bg, theme.fg0, sapphire_bg, white_ink)
                    } else {
                        (sapphire_bg, white_ink, neutral_bg, theme.fg0)
                    };
                    actions = actions
                        .child(
                            action_btn("ms-confirm-keep", "Switch & keep chat", keep_bg, keep_fg)
                                .on_click(move |_, window, cx| {
                                    on_primary(
                                        ModelSwitchEvent::ConfirmSwitch {
                                            reset_session: false,
                                            stop_active: false,
                                        },
                                        window,
                                        cx,
                                    );
                                }),
                        )
                        .child(
                            action_btn(
                                "ms-confirm-fresh",
                                "Fresh session (saves tokens)",
                                fresh_bg,
                                fresh_fg,
                            )
                            .on_click(move |_, window, cx| {
                                on_secondary(
                                    ModelSwitchEvent::ConfirmSwitch {
                                        reset_session: true,
                                        stop_active: false,
                                    },
                                    window,
                                    cx,
                                );
                            }),
                        );
                }
                SwitchConfirmMode::CrossProvider => {
                    actions = actions.child(
                        action_btn(
                            "ms-confirm-cross",
                            "Switch provider (fresh session)",
                            sapphire_bg,
                            white_ink,
                        )
                        .on_click(move |_, window, cx| {
                            on_primary(
                                ModelSwitchEvent::ConfirmSwitch {
                                    reset_session: true,
                                    stop_active: false,
                                },
                                window,
                                cx,
                            );
                        }),
                    );
                }
                SwitchConfirmMode::Immediate => {}
            }

            actions = actions.child(
                div()
                    .id("ms-confirm-cancel")
                    .h(px(Geometry::BTN_COMPACT_H))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.fg_mid)
                    .child(control_wash(8.0, false, theme))
                    .on_click(move |_, window, cx| {
                        on_cancel(ModelSwitchEvent::CancelPending, window, cx);
                    })
                    .child("Cancel"),
            );

            warn_box = warn_box.child(actions);
            body = body.child(warn_box);
        }
    }

    let on_mode = on_event.clone();
    let mode_tabs = crate::swarm_sheet::render_mode_tabs(
        "ms-mode",
        state.swarm_mode,
        dark,
        theme,
        fonts,
        move |ev, window, cx| {
            on_mode(ModelSwitchEvent::Swarm(ev), window, cx);
        },
    );
    let on_swarm = on_event.clone();
    let on_close = on_event;
    let sheet = div()
        .id("ms-popover")
        .absolute()
        .left(px(12.0))
        .bottom(px(106.0))
        .w(px(pop_w))
        .p(px(12.0))
        .rounded(px(16.0))
        .bg(surface_bg)
        .border_1()
        .border_color(border_col)
        .shadow(vec![gpui::BoxShadow {
            color: hexa(if dark { 0x00000080 } else { 0x10182828 }),
            offset: gpui::point(px(0.0), px(12.0)),
            blur_radius: px(28.0),
            spread_radius: px(-4.0),
            inset: false,
        }])
        .flex()
        .flex_col()
        .gap(px(10.0))
        .font_family(fonts.ui_sans.clone())
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg0)
                        .child(if state.swarm_mode { "Swarm" } else { "Model" }),
                )
                .child(
                    div()
                        .id("ms-close")
                        .relative()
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
                            on_close(ModelSwitchEvent::ClosePopover, window, cx);
                        })
                        .child("Close"),
                ),
        )
        .child(mode_tabs);

    let sheet = if state.swarm_mode {
        sheet.child(crate::swarm_sheet::render_swarm_team_editor(
            "ms-swarm",
            state,
            dark,
            theme,
            fonts,
            248.0,
            move |ev, window, cx| {
                on_swarm(ModelSwitchEvent::Swarm(ev), window, cx);
            },
        ))
    } else {
        sheet.child(provider_row).child(body)
    };

    Some(deferred(sheet).with_priority(3).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_ctx() -> ModelSwitchContext {
        ModelSwitchContext {
            current_provider: "claude-code".to_string(),
            current_model: Some("opus".to_string()),
            current_effort: Some("medium".to_string()),
            current_watches_video: true,
            target_provider: "claude-code".to_string(),
            target_model: Some("opus".to_string()),
            target_effort: Some("medium".to_string()),
            target_watches_video: true,
            message_count: 4,
            has_session: true,
            any_working: false,
        }
    }

    #[test]
    fn empty_idle_chat_applies_immediately() {
        let mut ctx = base_ctx();
        ctx.target_model = Some("sonnet".to_string());
        ctx.message_count = 0;
        ctx.has_session = false;
        ctx.any_working = false;

        let adv = analyze_model_switch(&ctx);
        assert!(!adv.requires_confirm);
        assert_eq!(adv.mode, SwitchConfirmMode::Immediate);
        assert!(adv.warnings.is_empty());
    }

    #[test]
    fn cross_provider_switch_warns_fresh_session() {
        let mut ctx = base_ctx();
        ctx.target_provider = "codex".to_string();
        ctx.target_model = None;
        ctx.target_effort = None;

        let adv = analyze_model_switch(&ctx);
        assert!(adv.requires_confirm);
        assert_eq!(adv.mode, SwitchConfirmMode::CrossProvider);
        assert!(adv.provider_changed);
        assert!(
            adv.warnings
                .iter()
                .any(|w| w.contains("do not transfer") && w.contains("fresh session"))
        );
    }

    #[test]
    fn same_provider_model_change_warns_and_hints_fresh_at_eight_messages() {
        let mut ctx = base_ctx();
        ctx.target_model = Some("sonnet".to_string());
        ctx.message_count = 5;

        let small = analyze_model_switch(&ctx);
        assert!(small.requires_confirm);
        assert_eq!(small.mode, SwitchConfirmMode::SameProvider);
        assert!(!small.strong_fresh_hint);
        assert!(small.warnings.iter().any(|w| w.contains("5 messages")));

        ctx.message_count = 8;
        let large = analyze_model_switch(&ctx);
        assert!(large.strong_fresh_hint);
        assert!(
            large
                .warnings
                .iter()
                .any(|w| w.contains("8 messages") && w.contains("saves tokens"))
        );
    }

    #[test]
    fn effort_change_warns_for_antigravity_and_high_effort_increase() {
        let mut ctx = base_ctx();
        ctx.current_provider = "agy".to_string();
        ctx.target_provider = "agy".to_string();
        ctx.current_effort = Some("low".to_string());
        ctx.target_effort = Some("high".to_string());

        let adv = analyze_model_switch(&ctx);
        assert!(adv.requires_confirm);
        assert!(adv.effort_changed);
        assert!(adv.warnings.iter().any(|w| w.contains("Antigravity")));
        assert!(
            adv.warnings
                .iter()
                .any(|w| w.contains("reasoning output token"))
        );
    }

    #[test]
    fn video_downgrade_and_running_turn_are_flagged() {
        let mut ctx = base_ctx();
        ctx.target_model = Some("haiku".to_string());
        ctx.target_watches_video = false;
        ctx.any_working = true;

        let adv = analyze_model_switch(&ctx);
        assert!(adv.requires_confirm);
        assert!(adv.video_downgrade);
        assert_eq!(adv.mode, SwitchConfirmMode::RunningTurn);
        assert!(adv.warnings.iter().any(|w| w.contains("contact sheets")));
        assert!(
            adv.warnings
                .iter()
                .any(|w| w.contains("Stopping mid-turn wastes in-progress tokens"))
        );
    }

    #[test]
    fn advisories_never_contain_em_dashes() {
        let mut ctx = base_ctx();
        ctx.current_provider = "claude-code".to_string();
        ctx.target_provider = "codex".to_string();
        ctx.target_watches_video = false;
        ctx.target_effort = Some("xhigh".to_string());
        ctx.any_working = true;
        let adv = analyze_model_switch(&ctx);
        for w in adv.warnings {
            assert!(!w.contains('\u{2014}'));
        }
    }
}
