//! What went wrong, at the top of the side panel, with the fixes that work from here.
//!
//! `problem_of` reads the problem from the state, `render_problem` draws it. Every fix is
//! something kino can do now: one that cannot help (no old previews to clear) is left out.

use gpui::{App, Div, FontWeight, SharedString, Window, div, prelude::*, px};
use kino_agent::swarm::SwarmWorkerStatus;

use crate::cinema::{button, ink};
use crate::drawer::{DrawerEvent, PanelEvent};
use crate::lettering::Ink;
use crate::state::{AppState, RenderFailReason, format_file_size};
use crate::theme::KinoTheme;

/// A problem that stops the work: what happened, more words when there are any, and the fixes.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub words: String,
    pub detail: Option<String>,
    pub fixes: Vec<(String, PanelEvent)>,
}

/// "6 GB", "1.4 GB": a size without an empty decimal.
fn short_size(bytes: u64) -> String {
    format_file_size(bytes).replace(".0 ", " ")
}

/// The problem to show, or `None`. A running agent or export has moved past an old one.
pub fn problem_of(state: &AppState) -> Option<Problem> {
    let working = state.voice.working || state.crew.iter().any(|c| c.working);
    if state.voice.active_render.is_some() {
        return None;
    }
    if let Some(failed) = state.open_render_failed() {
        let elsewhere = (
            "Save to another disk".to_string(),
            PanelEvent::SaveElsewhere,
        );
        let again = ("Save again".to_string(), PanelEvent::SaveAgain);
        let old = state.settings.preview_cache_used_bytes;
        return Some(match failed.reason {
            RenderFailReason::DiskFull if old > 0 => Problem {
                words: "The film didn't save. Your Mac's disk is full.".into(),
                detail: None,
                fixes: vec![
                    (
                        format!("Clear {} of old previews", short_size(old)),
                        PanelEvent::ClearPreviews,
                    ),
                    elsewhere,
                ],
            },
            RenderFailReason::DiskFull => Problem {
                words: "The film didn't save. Your Mac's disk is full.".into(),
                detail: Some("Make some room, then save again.".into()),
                fixes: vec![again, elsewhere],
            },
            RenderFailReason::Other => Problem {
                words: "The film didn't save.".into(),
                detail: Some(failed.detail.trim().to_string()).filter(|d| !d.is_empty()),
                fixes: vec![again, elsewhere],
            },
        });
    }
    if let Some(name) = state
        .agent_missing
        .as_ref()
        .filter(|_| !working && !state.held)
    {
        return Some(Problem {
            words: format!("{name} was not found on this Mac."),
            detail: None,
            fixes: vec![
                (
                    format!("Set up {name}"),
                    PanelEvent::Drawer(DrawerEvent::OpenAgentSettings),
                ),
                (
                    "Try again".into(),
                    PanelEvent::Drawer(DrawerEvent::RetryAgent),
                ),
            ],
        });
    }
    None
}

/// How many agents of a team that has ended did not finish.
pub fn failed_agents(state: &AppState) -> usize {
    state
        .swarm_session
        .as_ref()
        .filter(|s| state.swarm_strip_dismissed_id.as_deref() != Some(s.id.as_str()))
        .filter(|s| !s.workers.iter().any(|w| w.status.is_active()))
        .map_or(0, |s| {
            let failed = |w: &&_| -> bool {
                let w: &kino_agent::swarm::SwarmWorkerState = w;
                w.status == SwarmWorkerStatus::Failed
            };
            s.workers.iter().filter(failed).count()
        })
}

pub fn render_problem<F>(problem: Problem, theme: &KinoTheme, on_event: F) -> Div
where
    F: Fn(PanelEvent, &mut Window, &mut App) + Clone + 'static,
{
    let mut column = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .text_color(ink(theme))
        .child(
            div()
                .px(px(4.0))
                .pb(px(8.0))
                .text_size(px(24.0))
                .line_height(px(30.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(crate::reach::says(problem.words)),
        );
    if let Some(detail) = problem.detail {
        column = column.child(
            div()
                .px(px(4.0))
                .pb(px(8.0))
                .text_size(px(15.0))
                .line_height(px(22.0))
                .child(crate::reach::says(detail)),
        );
    }
    for (at, (label, event)) in problem.fixes.into_iter().enumerate() {
        let on_event = on_event.clone();
        column = column.child(
            button(SharedString::from(format!("panel-fix-{at}")), label, theme)
                .answer()
                .glow(Ink::stop().accent)
                .on_click(move |_, window, cx| on_event(event.clone(), window, cx)),
        );
    }
    column
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_save_offers_only_fixes_that_can_work() {
        let mut state = crate::fixtures::fixture("problem").expect("problem fixture");
        let fixes = |state: &AppState| {
            problem_of(state)
                .expect("a problem")
                .fixes
                .into_iter()
                .map(|(label, _)| label)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            fixes(&state),
            ["Clear 6 GB of old previews", "Save to another disk"]
        );
        // Nothing to clear: the button would do nothing, so it is not there.
        state.settings.preview_cache_used_bytes = 0;
        assert_eq!(fixes(&state), ["Save again", "Save to another disk"]);
        state.render_failed = Some(crate::state::RenderFailedCard::new(
            &state.project.id,
            "encoder crashed",
        ));
        let other = problem_of(&state).expect("a problem");
        assert_eq!(other.detail.as_deref(), Some("encoder crashed"));
    }
}
