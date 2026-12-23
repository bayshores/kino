//! The team in the side panel: one row for every agent that works on the open video.
//!
//! Two sources, one look: a swarm the person started (`AppState::swarm_session`), or separate
//! agents that joined the video (`AppState::crew`). `team_rows` reads whichever there is into
//! `TeamRow`, and `render_team` draws them. A click opens a row for its own Pause and Stop;
//! Pause all and Stop all stand under the rows (`topbar::render_agent_controls`).
//!
//! The engine does not say how far one agent is, so a row never shows an invented amount: its
//! color says waiting, working or done.

use gpui::{App, Div, FontWeight, Hsla, SharedString, Stateful, Window, div, prelude::*, px};
use kino_agent::swarm::{SwarmRolePreset, SwarmWorkerState, SwarmWorkerStatus};

use crate::cinema::{ButtonSize, SlabTone, button, ink, slab};
use crate::drawer::DrawerEvent;
use crate::lettering::Ink;
use crate::motion::{MotionSpec, entrance, presence_h, tween};
use crate::state::{AppState, CrewMember, format_agent_label};
use crate::swarm_sheet::{
    SwarmEvent, active_swarm_count, model_display_name, role_display_label, role_short_hint,
    worker_status_word,
};
use crate::theme::KinoTheme;

/// What an agent does, for the color of its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Doing {
    Waiting,
    Working,
    Done,
    Failed,
}

/// A small button in an open row: its words, whether it is on, and what it does.
type RowAction = (&'static str, bool, DrawerEvent);

#[derive(Clone)]
struct TeamRow {
    id: String,
    title: String,
    /// What it does now, in its own words when it gave any.
    words: String,
    doing: Doing,
    open: bool,
    toggle: DrawerEvent,
    /// The app and the model it runs on, and its last calls.
    facts: Vec<String>,
    actions: Vec<RowAction>,
}

fn shown_swarm(state: &AppState) -> Option<&[SwarmWorkerState]> {
    state
        .swarm_session
        .as_ref()
        .filter(|s| state.swarm_strip_dismissed_id.as_deref() != Some(s.id.as_str()))
        .map(|s| s.workers.as_slice())
}

/// How many agents work on the open video now. A pause of one agent that rests is no work.
pub(crate) fn agents_at_work(state: &AppState) -> usize {
    match active_swarm_count(state) {
        0 => state.crew.iter().filter(|c| c.working).count(),
        swarm => swarm,
    }
}

/// How many agents Pause and Stop act on, the paused ones too; 0 or 1 is no team.
pub fn team_size(state: &AppState) -> usize {
    let swarm = active_swarm_count(state);
    if swarm > 0 {
        return swarm;
    }
    if state.show_crew_bar() {
        // Pause holds every agent at once, also one that rests.
        let crew = state.crew.iter();
        crew.filter(|c| c.working || state.held).count()
    } else {
        0
    }
}

/// What a role is about, in plain words: "Pacing and story".
fn role_words(role: &str) -> String {
    match SwarmRolePreset::parse(role) {
        Some(preset) => role_short_hint(preset).to_string(),
        None => role_display_label(role),
    }
}

fn worker_row(state: &AppState, worker: &SwarmWorkerState) -> TeamRow {
    let id = worker.spec.id.clone();
    let active = worker.status.is_active();
    let steered = state.swarm_steer_target.as_deref() == Some(id.as_str());
    let swarm = |event| DrawerEvent::Swarm(event);
    let said = worker.error.as_deref().or(worker.summary.as_deref());
    let mut actions = Vec::new();
    if active {
        let target = (!steered).then(|| id.clone());
        actions.push((
            "Steer only",
            steered,
            swarm(SwarmEvent::SetSteerTarget(target)),
        ));
        // A worker that already paused cannot be woken by the engine: only the pause is offered.
        if worker.status == SwarmWorkerStatus::Running {
            actions.push(("Pause", false, swarm(SwarmEvent::PauseWorker(id.clone()))));
        }
        actions.push(("Stop", false, swarm(SwarmEvent::StopWorker(id.clone()))));
    }
    TeamRow {
        title: role_words(&worker.spec.role),
        words: said
            .map(str::trim)
            .filter(|words| !words.is_empty())
            .unwrap_or(worker_status_word(worker.status))
            .to_string(),
        doing: match worker.status {
            SwarmWorkerStatus::Running => Doing::Working,
            SwarmWorkerStatus::Done => Doing::Done,
            SwarmWorkerStatus::Failed => Doing::Failed,
            _ => Doing::Waiting,
        },
        open: state.swarm_expanded_worker.as_deref() == Some(id.as_str()),
        toggle: swarm(SwarmEvent::ToggleExpandWorker(id.clone())),
        facts: vec![
            worker.spec.provider.label().to_string(),
            model_display_name(
                state,
                worker.spec.provider.as_str(),
                worker.spec.model.as_deref(),
            ),
        ],
        actions,
        id,
    }
}

fn member_row(state: &AppState, member: &CrewMember) -> TeamRow {
    let key = format!("crew-{}", member.id);
    let words = if state.held {
        "Paused"
    } else if member.working && !member.task_summary.trim().is_empty() {
        member.task_summary.trim()
    } else {
        member.status.trim()
    };
    let role = member.role.trim();
    let mut facts: Vec<String> = [&member.app, &member.model]
        .into_iter()
        .filter(|fact| !fact.trim().is_empty())
        .cloned()
        .collect();
    facts.extend(member.recent.iter().map(|call| {
        let outcome = if call.ok { "" } else { " failed" };
        if call.why.trim().is_empty() {
            format!("{}{outcome}", call.verb)
        } else {
            format!("{}{outcome}: {}", call.verb, call.why.trim())
        }
    }));
    // The engine pauses and stops everyone at once: the panel's own Pause and Stop do that.
    let watch = DrawerEvent::CrewWatch(member.id.clone());
    let actions = vec![("Watch", member.watched, watch)];
    TeamRow {
        title: if role.is_empty() {
            format_agent_label(member.index, state.crew.len())
        } else {
            role_words(role)
        },
        words: words.to_string(),
        doing: if state.held {
            Doing::Waiting
        } else if member.working {
            Doing::Working
        } else {
            Doing::Done
        },
        open: state.open_steps.contains(&key),
        toggle: DrawerEvent::ToggleWorkSteps(key),
        facts,
        actions,
        id: member.id.clone(),
    }
}

fn team_rows(state: &AppState) -> Vec<TeamRow> {
    if let Some(workers) = shown_swarm(state) {
        workers.iter().map(|w| worker_row(state, w)).collect()
    } else if state.show_crew_bar() {
        state.crew.iter().map(|c| member_row(state, c)).collect()
    } else {
        Vec::new()
    }
}

/// What the panel shows of the team, kept while the rows leave.
#[derive(Clone)]
pub struct TeamView {
    rows: Vec<TeamRow>,
    /// Everyone is done: the rows can be put away.
    finished: bool,
}

/// The team, or `None` with fewer than two agents. A finished swarm stays until it is dismissed.
pub fn team_view(state: &AppState) -> Option<TeamView> {
    let rows = team_rows(state);
    (!rows.is_empty()).then(|| TeamView {
        rows,
        finished: shown_swarm(state).is_some() && active_swarm_count(state) == 0,
    })
}

pub fn render_team<F>(view: TeamView, theme: &KinoTheme, on_event: F) -> Stateful<Div>
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut list = div()
        .id("panel-team")
        .role(gpui::Role::Group)
        .aria_label("Team")
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.0));
    for (place, row) in view.rows.into_iter().enumerate() {
        let id = SharedString::from(format!("team-row-{}", row.id));
        list = list.child(
            entrance(
                SharedString::from(format!("team-in-{}", row.id)),
                render_row(id, row, theme, on_event.clone()),
            )
            .duration(MotionSpec::REVEAL)
            .rise(MotionSpec::ITEM_RISE_PX)
            .delay(MotionSpec::STAGGER * place as u32),
        );
    }
    if view.finished {
        list = list.child(
            button("panel-team-dismiss", "Dismiss team", theme)
                .wide()
                .on_click(move |_, window, cx| {
                    on_event(DrawerEvent::Swarm(SwarmEvent::DismissFinished), window, cx);
                }),
        );
    }
    list
}

fn render_row<F>(id: SharedString, row: TeamRow, theme: &KinoTheme, on_event: F) -> Div
where
    F: Fn(DrawerEvent, &mut Window, &mut App) + Clone + 'static,
{
    let ink = ink(theme);
    let silver = crate::cinema::rest_glow(theme);
    let (color, strength): (Hsla, f32) = match row.doing {
        Doing::Waiting => (silver, 0.0),
        Doing::Working => (silver, 0.26),
        Doing::Done => (silver, 0.5),
        Doing::Failed => (Ink::stop().accent, 0.6),
    };
    let toggle = row.toggle.clone();
    let on_toggle = on_event.clone();
    let open = row.open;
    let head = div()
        .id(id.clone())
        .role(gpui::Role::Button)
        .aria_label(format!("{}: {}", row.title, row.words))
        .aria_expanded(open)
        .tab_index(0)
        .relative()
        .w_full()
        .min_h(px(62.0))
        .px(px(14.0))
        .py(px(10.0))
        .rounded(px(12.0))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(3.0))
        .cursor_pointer()
        .focus_visible(|s| s.underline())
        .child(crate::components::control_wash(12.0, false, theme))
        .child(
            div()
                .relative()
                .truncate()
                .text_size(px(16.0))
                .line_height(px(20.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(row.title),
        )
        .child(
            div()
                .relative()
                .min_w(px(0.0))
                .map(|d| if open { d } else { d.truncate() })
                .text_size(px(15.0))
                .line_height(px(19.0))
                .child(row.words),
        )
        .on_click(move |_, window, cx| on_toggle(toggle.clone(), window, cx));

    let mut buttons = div().flex().flex_row().flex_wrap().gap(px(6.0));
    let has_actions = !row.actions.is_empty();
    for (label, on, event) in row.actions {
        let on_event = on_event.clone();
        buttons = buttons.child(
            button(SharedString::from(format!("{id}-{label}")), label, theme)
                .size(ButtonSize::Small)
                .glow(color)
                .lit(if on { 0.8 } else { 0.0 })
                .on_click(move |_, window, cx| on_event(event.clone(), window, cx)),
        );
    }
    let facts = row.facts;
    let more = presence_h(SharedString::from(format!("{id}-more")), open, move |t| {
        div()
            .w_full()
            .px(px(14.0))
            .pb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .opacity(t)
            .text_size(px(14.0))
            .children(facts.into_iter().map(|fact| div().w_full().child(fact)))
            .when(has_actions, |d| d.child(buttons.pt(px(6.0))))
    });

    slab(SlabTone::Shade, theme)
        .relative()
        .w_full()
        .rounded(px(12.0))
        .overflow_hidden()
        .text_color(ink)
        // The color comes up from the left as the agent starts, and settles when it is done.
        .child(
            tween(
                SharedString::from(format!("{id}-tone")),
                strength,
                move |strength| {
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(12.0))
                        .bg(color.opacity(strength))
                },
            )
            .from(0.0)
            .duration(MotionSpec::TRAVEL),
        )
        .child(head)
        .child(more)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_team_row_says_what_its_agent_does_and_what_it_can_be_told() {
        let mut state = crate::fixtures::fixture("team").expect("team fixture");
        assert_eq!(team_size(&state), 3);
        let rows = team_rows(&state);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].doing, Doing::Working);
        assert_eq!(rows[0].actions.len(), 3);
        assert_eq!(rows[3].doing, Doing::Done);
        assert!(
            rows[3].actions.is_empty(),
            "a finished agent has nothing to stop"
        );

        // Without a swarm, the agents that joined on their own make the rows.
        state.swarm_session = None;
        let rows = team_rows(&state);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].words, "Trimming the graph to 5 seconds");
        // The engine has one Pause and one Stop for everyone, so a row offers neither.
        let buttons: Vec<&str> = rows[0].actions.iter().map(|action| action.0).collect();
        assert_eq!(buttons, ["Watch"]);
        state.held = true;
        assert!(team_rows(&state).iter().all(|row| row.words == "Paused"));
        state.crew.truncate(1);
        assert!(team_rows(&state).is_empty());
    }
}
