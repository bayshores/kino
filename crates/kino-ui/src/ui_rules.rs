//! Layout rules every screen follows, checked by reading the crate's source as text: hover and
//! picks never move or resize a box (AGENTS.md, "UI stays put"), and no screen shows two
//! controls for the same job at the same time (Rule R6). Each rule names the helper
//! that does it right. A line that must break a rule says why, on that line or the one above:
//! `// steady-layout: allow <reason>`.

/// What job a visible control performs on a screen.
///
/// Rule R6: no single screen may show two controls claiming the same `ControlRole` at once.
/// In debug builds and tests, `begin_screen_audit`, `claim_control`, and `finish_screen_audit`
/// catch duplicates automatically with a clear error naming the screen and both control IDs.
/// In release builds, these functions compile away to zero-cost no-ops.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ControlRole {
    ProjectPicker,
    ThemePicker,
    SettingsAccess,
    ExportVideo,
    ToggleTimeline,
    ToggleNotes,
    PauseAgent,
    FollowAgent,
    StageBackdrop,
    PerformancePresets,
    NewVideoAction,
    ShortcutsAccess,
    AgentActivityStatus,
    ModelSwitcher,
    ScreenRecorder,
    ApprovalMode,
}

impl ControlRole {
    /// Plain-English name for error messages.
    pub fn label(self) -> &'static str {
        match self {
            Self::ProjectPicker => "project/video picker",
            Self::ThemePicker => "light/dark theme picker",
            Self::SettingsAccess => "Settings button",
            Self::ExportVideo => "Export button",
            Self::ToggleTimeline => "timeline toggle",
            Self::ToggleNotes => "notes toggle",
            Self::PauseAgent => "pause/resume agent button",
            Self::FollowAgent => "follow edits button",
            Self::StageBackdrop => "Home background switcher",
            Self::PerformancePresets => "performance preset selector",
            Self::NewVideoAction => "new video action",
            Self::ShortcutsAccess => "keyboard shortcuts button",
            Self::AgentActivityStatus => "live agent status meter",
            Self::ModelSwitcher => "active model switcher",
            Self::ScreenRecorder => "screen recorder control",
            Self::ApprovalMode => "Ask or Auto switch",
        }
    }
}

/// A duplicate control detected while rendering one screen frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicateControl {
    pub screen: &'static str,
    pub role: ControlRole,
    pub first_id: &'static str,
    pub second_id: &'static str,
}

impl std::fmt::Display for DuplicateControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Duplicate {} on screen '{}': '{}' and '{}' are both visible at the same time",
            self.role.label(),
            self.screen,
            self.first_id,
            self.second_id
        )
    }
}

#[cfg(any(debug_assertions, test))]
mod audit {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::{ControlRole, DuplicateControl};

    struct ScreenAudit {
        screen: &'static str,
        claimed: BTreeMap<ControlRole, &'static str>,
        duplicates: Vec<DuplicateControl>,
    }

    thread_local! {
        static ACTIVE_AUDIT: RefCell<Option<ScreenAudit>> = const { RefCell::new(None) };
    }

    pub fn begin_screen_audit(screen: &'static str) {
        ACTIVE_AUDIT.with(|slot| {
            *slot.borrow_mut() = Some(ScreenAudit {
                screen,
                claimed: BTreeMap::new(),
                duplicates: Vec::new(),
            });
        });
    }

    pub fn claim_control(role: ControlRole, id: &'static str) {
        ACTIVE_AUDIT.with(|slot| {
            let mut guard = slot.borrow_mut();
            let Some(audit) = guard.as_mut() else {
                return;
            };
            if let Some(&first_id) = audit.claimed.get(&role) {
                audit.duplicates.push(DuplicateControl {
                    screen: audit.screen,
                    role,
                    first_id,
                    second_id: id,
                });
            } else {
                audit.claimed.insert(role, id);
            }
        });
    }

    /// Builds a page that only shows while it leaves (a still copy whose controls do nothing):
    /// the controls in it claim no job, so they never clash with the page that replaces it.
    pub fn without_claims<R>(build: impl FnOnce() -> R) -> R {
        let held = ACTIVE_AUDIT.take();
        let built = build();
        ACTIVE_AUDIT.set(held);
        built
    }

    pub fn finish_screen_audit() -> Vec<DuplicateControl> {
        ACTIVE_AUDIT.with(|slot| {
            slot.borrow_mut()
                .take()
                .map_or_else(Vec::new, |a| a.duplicates)
        })
    }
}

#[cfg(any(debug_assertions, test))]
pub use audit::{begin_screen_audit, claim_control, finish_screen_audit, without_claims};

#[cfg(not(any(debug_assertions, test)))]
#[inline]
pub fn begin_screen_audit(_screen: &'static str) {}

#[cfg(not(any(debug_assertions, test)))]
#[inline]
pub fn claim_control(_role: ControlRole, _id: &'static str) {}

#[cfg(not(any(debug_assertions, test)))]
#[inline]
pub fn without_claims<R>(build: impl FnOnce() -> R) -> R {
    build()
}

#[cfg(not(any(debug_assertions, test)))]
#[inline]
pub fn finish_screen_audit() -> Vec<DuplicateControl> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    const ALLOW: &str = "steady-layout: allow";

    /// Events sent from `on_hover`, each with where it is shown to keep every box still. A new
    /// hover that changes state must be added here with that proof (a `headless_render` steady
    /// check, or why it takes no room).
    const STEADY_HOVER_EVENTS: &[(&str, &str)] = &[
        (
            "PointAgentModels",
            "agent menu keeps one size: headless_render steady:agent-menu",
        ),
        ("HoverTool", "the tool card badge is absolutely placed"),
        (
            "WatchDecisionOption",
            "sizes come from the window alone and the outline is absolutely placed",
        ),
    ];

    /// Calls whose first argument is an id that keeps motion state between frames.
    const STATEFUL_CALLS: &[&str] = &[
        "tween(",
        "tween_on(",
        "presence(",
        "presence_w(",
        "presence_h(",
        "presence_keep(",
        "presence_keep_h(",
        "key_fade(",
        "hover_tween(",
        "hover_wash(",
        "text_swap(",
        "steady_rim(",
        "cinema::button(",
        "cinema::choice_row(",
    ];

    /// Names that mean "position in a list", not "which item".
    const POSITION_NAMES: &[&str] = &["idx", "index", "i", "ix", "pos", "position", "row", "col"];

    struct Source {
        file: String,
        lines: Vec<String>,
    }

    fn sources() -> Vec<Source> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files: Vec<_> = fs::read_dir(&dir)
            .expect("read src")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "rs"))
            .filter(|p| p.file_name().is_some_and(|n| n != "ui_rules.rs"))
            .collect();
        files.sort();
        files
            .into_iter()
            .map(|path| Source {
                file: path.file_name().unwrap().to_string_lossy().into_owned(),
                lines: fs::read_to_string(&path)
                    .expect("read source")
                    .lines()
                    .map(str::to_owned)
                    .collect(),
            })
            .collect()
    }

    fn allowed(lines: &[String], i: usize) -> bool {
        lines[i].contains(ALLOW) || (i > 0 && lines[i - 1].contains(ALLOW))
    }

    fn is_comment(line: &str) -> bool {
        line.trim_start().starts_with("//")
    }

    /// Runs `find` over every line that is not a comment or allowed; returns "file:line: text".
    fn hits(sources: &[Source], find: impl Fn(&[String], usize) -> bool) -> Vec<String> {
        let mut out = Vec::new();
        for source in sources {
            for i in 0..source.lines.len() {
                if is_comment(&source.lines[i]) || allowed(&source.lines, i) {
                    continue;
                }
                if find(&source.lines, i) {
                    out.push(format!(
                        "  {}:{}: {}",
                        source.file,
                        i + 1,
                        source.lines[i].trim()
                    ));
                }
            }
        }
        out
    }

    fn assert_none(rule: &str, found: Vec<String>) {
        assert!(found.is_empty(), "{rule}\n{}", found.join("\n"));
    }

    /// The lines of the call or closure that starts on line `i`, up to the first that closes it.
    fn block(lines: &[String], i: usize, most: usize) -> &[String] {
        let end = (i..lines.len().min(i + most))
            .find(|&j| j > i && lines[j].contains("})"))
            .map_or(lines.len().min(i + most), |j| j + 1);
        &lines[i..end]
    }

    /// Whether a condition only reads the theme (matte or glass): switching themes redraws the whole
    /// window, so a different weight or border there moves nothing while someone points or picks.
    fn theme_only(condition: &str) -> bool {
        let rest = condition
            .replace("crate::theme::matte_look()", "")
            .replace("matte_look()", "")
            .replace("matte", "")
            .replace(['!', '(', ')', '&', '|'], "");
        rest.trim().is_empty()
    }

    /// R1: a weight picked by a state, written straight on an element.
    fn weight_flip(lines: &[String], i: usize) -> bool {
        let line = &lines[i];
        line.match_indices("font_weight(if ").any(|(at, _)| {
            let condition = line[at + "font_weight(if ".len()..]
                .split(" {")
                .next()
                .unwrap_or_default();
            !theme_only(condition)
        })
    }

    /// R2: a border added or removed by a condition (`.when(..., |el| el.border_1())`).
    fn border_toggle(lines: &[String], i: usize) -> bool {
        let line = &lines[i];
        let Some(at) = line.find(".when(").or_else(|| line.find(".when_some(")) else {
            return false;
        };
        let condition = line[at..]
            .split_once('(')
            .map_or("", |(_, rest)| rest.split(", |").next().unwrap_or(rest));
        !theme_only(condition) && block(lines, i, 6).iter().any(|l| adds_border(l))
    }

    /// Whether `line` sets a border width (`border_1()`, `border_t_1()`, `border_0()`...).
    fn adds_border(line: &str) -> bool {
        line.match_indices(".border_").any(|(at, _)| {
            let rest = &line[at + ".border_".len()..];
            let Some(name) = rest.split('(').next() else {
                return false;
            };
            let width = name
                .strip_prefix(|c: char| "tblrxy".contains(c))
                .and_then(|n| n.strip_prefix('_'))
                .unwrap_or(name);
            !width.is_empty() && width.chars().all(|c| c.is_ascii_digit())
        })
    }

    /// R3: a width or height worked out from how many items there are.
    fn size_from_count(lines: &[String], i: usize) -> bool {
        let line = &lines[i];
        let sizes = [".w(", ".min_w(", ".max_w(", ".h(", ".min_h(", ".max_h("];
        sizes.iter().any(|s| line.contains(s))
            && [".len()", ".count()", "stops as f32"]
                .iter()
                .any(|n| line.contains(n))
    }

    /// R4: events a hover sends that are not on the steady list.
    fn unlisted_hover_events(lines: &[String], i: usize) -> Vec<String> {
        if !lines[i].contains(".on_hover(") {
            return Vec::new();
        }
        let mut events = Vec::new();
        for line in block(lines, i, 8) {
            for (at, _) in line.match_indices("Event::") {
                let name: String = line[at + "Event::".len()..]
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !STEADY_HOVER_EVENTS.iter().any(|(e, _)| *e == name) {
                    events.push(name);
                }
            }
        }
        events
    }

    /// R5: motion state kept under a list position, so it follows the slot instead of the item.
    fn id_by_position(lines: &[String], i: usize) -> bool {
        let line = &lines[i];
        STATEFUL_CALLS.iter().any(|call| {
            line.match_indices(call).any(|(at, _)| {
                let after = &line[at + call.len()..];
                let Some(tuple) = after.strip_prefix('(') else {
                    return false;
                };
                let Some(inside) = tuple.split(')').next() else {
                    return false;
                };
                inside
                    .rsplit(',')
                    .next()
                    .is_some_and(|last| POSITION_NAMES.contains(&last.trim()))
                    && inside.contains(',')
            })
        })
    }

    #[test]
    fn picked_words_keep_their_width() {
        assert_none(
            "R1: a weight that follows a state changes the words' width and shoves their \
         neighbors. Use components::steady_weight / steady_words with picked_weight.",
            hits(&sources(), weight_flip),
        );
    }

    #[test]
    fn borders_are_never_toggled_by_state() {
        assert_none(
            "R2: a border added by a condition moves the content by its width. Always draw it and \
         fade its color, or use components::steady_rim.",
            hits(&sources(), border_toggle),
        );
    }

    #[test]
    fn sizes_never_follow_item_counts() {
        assert_none(
            "R3: a box sized by how many items it holds grows and shrinks as they change. Give it \
         one size (let the items share it, or scroll).",
            hits(&sources(), size_from_count),
        );
    }

    #[test]
    fn every_hover_state_has_a_steady_check() {
        let mut found = Vec::new();
        for source in sources() {
            for i in 0..source.lines.len() {
                if allowed(&source.lines, i) {
                    continue;
                }
                for event in unlisted_hover_events(&source.lines, i) {
                    found.push(format!("  {}:{}: {event}", source.file, i + 1));
                }
            }
        }
        assert_none(
            "R4: a hover that changes state can move things. Prove it does not (a headless_render \
         steady check) and add it to ui_rules::STEADY_HOVER_EVENTS.",
            found,
        );
    }

    #[test]
    fn motion_state_follows_items_not_slots() {
        assert_none(
            "R5: motion state keyed by a list position jumps to another item when the list changes. \
         Key it by the item's id.",
            hits(&sources(), id_by_position),
        );
    }

    /// A box with the pointing hand that does not say to a screen reader what it is.
    fn silent_control(lines: &[String], i: usize) -> bool {
        let depth = |line: &str| line.len() - line.trim_start().len();
        let here = depth(&lines[i]);
        // The calls on the same box: what is deeper is inside one of them.
        let same = |line: &String| line.trim().is_empty() || depth(line) >= here;
        // The line the calls hang from counts too (`el.control(..)`).
        let from = (0..i).rev().find(|&j| !same(&lines[j])).unwrap_or(0);
        let below = lines[i..].iter().take_while(|line| same(line));
        lines[i].trim_start().starts_with(".cursor_pointer()")
            && !lines[i - 1].contains("reach: allow")
            && !lines[from..i].iter().chain(below).any(|line| {
                depth(line) <= here && (line.contains("role(") || line.contains(".control("))
            })
    }

    #[test]
    fn every_clickable_box_has_a_role() {
        assert_none(
            "clickable boxes a screen reader cannot find: add .control(role, name, theme) \
             (reach.rs), or .role() and .aria_label():",
            hits(&sources(), silent_control),
        );
    }

    #[test]
    fn each_rule_catches_its_pattern() {
        let lines = |s: &str| s.lines().map(str::to_owned).collect::<Vec<_>>();
        let bold =
            lines(".font_weight(if active { FontWeight::BOLD } else { FontWeight::MEDIUM })");
        assert!(weight_flip(&bold, 0));
        let rim = lines(".when(selected, |el| {\n    el.border_1().border_color(rim)\n})");
        assert!(border_toggle(&rim, 0));
        let tint = lines(".when(selected, |el| el.border_color(rim))");
        assert!(!border_toggle(&tint, 0));
        let theme = lines(".when(!crate::theme::matte_look(), |el| el.border_1())");
        assert!(!border_toggle(&theme, 0));
        let count = lines(".min_w(px(stops as f32 * 58.0))");
        assert!(size_from_count(&count, 0));
        let hover =
            lines(".on_hover(move |over, _, _| {\n    h(StageEvent::ShowPanel(*over));\n})");
        assert_eq!(unlisted_hover_events(&hover, 0), vec!["ShowPanel"]);
        let slot = lines("tween_on((\"chip-tone\", idx), active, move |t| {");
        assert!(id_by_position(&slot, 0));
        let item = lines("tween_on((\"chip-tone\", shot.id), active, move |t| {");
        assert!(!id_by_position(&item, 0));
        let silent = lines("div()\n    .id(1)\n    .cursor_pointer()\n    .on_click(go)");
        assert!(silent_control(&silent, 2));
        let named = lines("div()\n    .control(role, name, theme)\n    .cursor_pointer()");
        assert!(!silent_control(&named, 2));
        let mut allowed_line = bold.clone();
        allowed_line[0].push_str(" // steady-layout: allow fixed-width cell");
        assert!(allowed(&allowed_line, 0));
    }

    #[test]
    fn every_module_file_is_scanned() {
        let all = sources();
        for source in &all {
            for line in &source.lines {
                let Some(rest) = line.trim().strip_prefix("#[path = \"") else {
                    continue;
                };
                let file = rest.trim_end_matches("\"]");
                assert!(
                    all.iter().any(|s| s.file == file),
                    "{} loads {file}, which is not right in src/, so no rule here reads it",
                    source.file
                );
            }
        }
    }

    #[test]
    fn no_redundant_controls_rule() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let topbar = fs::read_to_string(dir.join("topbar.rs")).expect("read topbar.rs");
        assert!(
            !topbar.contains("\"topbar-theme\""),
            "R6: topbar.rs must not re-introduce 'topbar-theme' because Settings already owns the theme picker."
        );

        for file in [
            "topbar.rs",
            "new_video.rs",
            "projects.rs",
            "settings_tiles.rs",
            "drawer.rs",
            "stage.rs",
        ] {
            let text = fs::read_to_string(dir.join(file)).expect("read ui source");
            assert!(
                text.contains("claim_control("),
                "R6: {file} must register its visible controls with ui_rules::claim_control."
            );
        }

        // Only one animated status meter may live in the drawer (in the header).
        let drawer = fs::read_to_string(dir.join("drawer.rs")).expect("read drawer.rs");
        let drawer_meters = drawer
            .lines()
            .filter(|l| !is_comment(l) && l.contains("status_meter("))
            .count();
        assert!(
            drawer_meters <= 1,
            "R6: drawer.rs must call status_meter() at most once (found {drawer_meters})."
        );
        for file in ["drawer.rs", "stage.rs"] {
            let text = fs::read_to_string(dir.join(file)).expect("read ui source");
            assert!(
                text.contains("ControlRole::AgentActivityStatus"),
                "R6: {file} must claim ControlRole::AgentActivityStatus when showing a live agent status meter."
            );
        }

        // Verify the screen audit itself catches duplicate controls on the same screen.
        begin_screen_audit("TestHome");
        claim_control(ControlRole::ProjectPicker, "topbar-project-switcher");
        claim_control(ControlRole::ProjectPicker, "home-vault-pill");
        claim_control(ControlRole::ThemePicker, "topbar-theme");
        claim_control(ControlRole::ThemePicker, "theme-tile");
        let dups = finish_screen_audit();
        assert_eq!(dups.len(), 2);
        assert_eq!(dups[0].role, ControlRole::ProjectPicker);
        assert_eq!(dups[0].first_id, "topbar-project-switcher");
        assert_eq!(dups[0].second_id, "home-vault-pill");
        assert_eq!(dups[1].role, ControlRole::ThemePicker);

        // Clean screen reports zero duplicates.
        begin_screen_audit("TestClean");
        claim_control(ControlRole::ProjectPicker, "home-vault-pill");
        claim_control(ControlRole::SettingsAccess, "topbar-settings");
        assert!(finish_screen_audit().is_empty());
    }

    /// R7: detect cheap CSS-style repeating radar/shimmer slice sweeps inside a function.
    fn repeating_radar_sweep(lines: &[String], i: usize) -> bool {
        let line = &lines[i];
        let is_slice_loop = line.contains("while at < end") || line.contains("while x <");
        if !is_slice_loop {
            return false;
        }
        // Check the enclosing function up to 35 lines above the loop for repeating cycle timing.
        let mut start = i.saturating_sub(35);
        for j in (start..=i).rev() {
            let trimmed = lines[j].trim_start();
            if trimmed.starts_with("fn ") || trimmed.starts_with("pub fn ") {
                start = j;
                break;
            }
        }
        let body = &lines[start..=i];
        body.iter()
            .any(|l| !is_comment(l) && (l.contains("age % ") || l.contains(".fract()")))
    }

    /// R7: detect raw `linear_gradient(` painted directly inside a `loop_canvas(` callback
    /// outside `components.rs`.
    fn raw_looping_gradient(file: &str, lines: &[String], i: usize) -> bool {
        if file == "components.rs" || !lines[i].contains("loop_canvas(") {
            return false;
        }
        block(lines, i, 25)
            .iter()
            .any(|l| !is_comment(l) && l.contains("linear_gradient("))
    }

    /// R7: detect loud neon outer drop shadows (`opacity(0.4..0.9)`) inside a looping bezel.
    fn loud_bezel_halo(lines: &[String], i: usize) -> bool {
        if !lines[i].contains("fn paint_luminous_bezel_surface") {
            return false;
        }
        let end = lines.len().min(i + 80);
        let body = &lines[i..end];
        body.iter().any(|l| {
            !is_comment(l)
                && l.contains("outer_shadows")
                && [
                    ".opacity(0.4",
                    ".opacity(0.5",
                    ".opacity(0.6",
                    ".opacity(0.7",
                    ".opacity(0.8",
                    ".opacity(0.9",
                ]
                .iter()
                .any(|p| l.contains(p))
        })
    }

    /// R7: extract `const MAX_BEZEL_PERIOD_SECS: f32 = <num>;` and require >= 5.0 seconds.
    fn check_calm_bezel_period(src_text: &str) -> Result<(), String> {
        let marker = "MAX_BEZEL_PERIOD_SECS: f32 = ";
        let Some(at) = src_text.find(marker) else {
            return Err("missing MAX_BEZEL_PERIOD_SECS constant".to_string());
        };
        let rest = &src_text[at + marker.len()..];
        let num_str: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let secs: f32 = num_str
            .parse()
            .map_err(|_| format!("invalid MAX_BEZEL_PERIOD_SECS: {num_str}"))?;
        if secs < 5.0 {
            return Err(format!(
                "MAX_BEZEL_PERIOD_SECS={secs}s is too frantic (must be >= 5.0s)"
            ));
        }
        Ok(())
    }

    #[test]
    fn no_cheap_gradients_or_radar_sweeps() {
        let all = sources();
        let mut bad = Vec::new();
        for source in &all {
            let uses_loop_canvas = source.file != "motion.rs"
                && source
                    .lines
                    .iter()
                    .any(|l| !is_comment(l) && l.contains("loop_canvas("));
            for i in 0..source.lines.len() {
                if is_comment(&source.lines[i]) || allowed(&source.lines, i) {
                    continue;
                }
                if repeating_radar_sweep(&source.lines, i) {
                    bad.push(format!(
                        "  {}:{}: repeating radar/shimmer slice sweep",
                        source.file,
                        i + 1
                    ));
                }
                if uses_loop_canvas
                    && (source.lines[i].contains("while at < end")
                        || source.lines[i].contains("while x <"))
                {
                    bad.push(format!(
                        "  {}:{}: slice-sweep loop in a file using loop_canvas",
                        source.file,
                        i + 1
                    ));
                }
                if raw_looping_gradient(&source.file, &source.lines, i) {
                    bad.push(format!(
                        "  {}:{}: raw linear_gradient inside loop_canvas (use components::paint_luminous_bezel_surface)",
                        source.file,
                        i + 1
                    ));
                }
                if loud_bezel_halo(&source.lines, i) {
                    bad.push(format!(
                        "  {}:{}: loud outer halo opacity in paint_luminous_bezel_surface",
                        source.file,
                        i + 1
                    ));
                }
            }
        }
        assert_none(
            "R7: cheap CSS-style radar sweeps and raw unlayered animated gradients are banned. \
             Use recessed optical surfaces with thin illuminated bezels and GPU inset shadows \
             (components::paint_luminous_bezel_surface).",
            bad,
        );

        let components_src = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src")
                .join("components.rs"),
        )
        .expect("read components.rs");
        check_calm_bezel_period(&components_src).expect("calm bezel period");

        // Synthetic tests proving R7 catches bad patterns and passes good ones.
        let lines = |s: &str| s.lines().map(str::to_owned).collect::<Vec<_>>();
        let radar = lines(
            "fn bad_sweep(age: f32) {\n    let cycle = (age % 2.8) / 2.8;\n    while at < end {\n        at = next;\n    }\n}",
        );
        assert!(repeating_radar_sweep(&radar, 2));

        let one_shot = lines(
            "fn paint_start_band(age: f32) {\n    if age >= 1.3 { return; }\n    while at < end {\n        at = next;\n    }\n}",
        );
        assert!(!repeating_radar_sweep(&one_shot, 2));

        let raw_grad = lines(
            "card.child(loop_canvas(\"glow\", true, move |b, _, _, w| {\n    w.paint_quad(fill(b, linear_gradient(120.0, a, b)));\n}));",
        );
        assert!(raw_looping_gradient("settings_tiles.rs", &raw_grad, 0));
        assert!(!raw_looping_gradient("components.rs", &raw_grad, 0));

        assert!(check_calm_bezel_period("pub const MAX_BEZEL_PERIOD_SECS: f32 = 2.0;").is_err());
        assert!(check_calm_bezel_period("pub const MAX_BEZEL_PERIOD_SECS: f32 = 7.0;").is_ok());
    }

    /// R8: detect editable text field regressions (bypassing `input.rs`, missing `SelectAll`,
    /// whole-field cut/paste fallbacks, or missing pointer drag hooks).
    fn check_input_edit_surface(
        shell_src: &str,
        input_src: &str,
        app_main_src: &str,
    ) -> Vec<String> {
        let mut bad = Vec::new();
        for (needle, msg) in [
            (
                "KeyBinding::new(\"cmd-a\", SelectAll, None)",
                "shell.rs must bind cmd-a to SelectAll globally",
            ),
            (
                "KeyBinding::new(\"cmd-x\", CutText, None)",
                "shell.rs must bind cmd-x to CutText globally",
            ),
            (
                "KeyBinding::new(\"cmd-c\", CopyText, None)",
                "shell.rs must bind cmd-c to CopyText globally",
            ),
            (
                "KeyBinding::new(\"cmd-v\", PasteText, None)",
                "shell.rs must bind cmd-v to PasteText globally",
            ),
            (
                ".on_action(cx.listener(Self::on_select_all))",
                "shell.rs must handle SelectAll on the workspace root",
            ),
            (
                "crate::input::select_all(",
                "shell.rs on_select_all must delegate to input::select_all",
            ),
            (
                "crate::input::selected_text(",
                "shell.rs on_copy_text must delegate to input::selected_text",
            ),
            (
                "crate::input::cut_selected(",
                "shell.rs on_cut_text must delegate to input::cut_selected",
            ),
            (
                "crate::input::paste_into(",
                "shell.rs on_paste_text must delegate to input::paste_into",
            ),
            (
                "crate::input::drag_to(",
                "shell.rs must track pointer selection drags across the workspace root",
            ),
            (
                "crate::input::stop_drag()",
                "shell.rs must end pointer selection drags on mouse up",
            ),
        ] {
            if !shell_src.contains(needle) {
                bad.push(format!("  {msg} (missing `{needle}`)"));
            }
        }
        if shell_src.contains("self.active_text_mut().map(std::mem::take)") {
            bad.push("  shell.rs on_cut_text must cut only the active selection, not std::mem::take the whole field".to_string());
        }
        for (needle, msg) in [
            ("pub fn select_all(", "input.rs must expose select_all"),
            (
                "pub fn selected_text(",
                "input.rs must expose selected_text",
            ),
            ("pub fn cut_selected(", "input.rs must expose cut_selected"),
            ("pub fn paste_into(", "input.rs must expose paste_into"),
            (
                "with_highlights(",
                "input.rs must paint selection highlights via StyledText::with_highlights",
            ),
            (
                ".on_mouse_down(",
                "input.rs must handle pointer click/drag/double/triple-click selection",
            ),
        ] {
            if !input_src.contains(needle) {
                bad.push(format!("  {msg} (missing `{needle}`)"));
            }
        }
        if !app_main_src.contains("OsAction::SelectAll") {
            bad.push("  kino-app Edit menu must wire OsAction::SelectAll".to_string());
        }
        bad
    }

    #[test]
    fn every_text_field_uses_selectable_input() {
        let all = sources();
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let shell_src = fs::read_to_string(src_dir.join("shell.rs")).expect("read shell.rs");
        let input_src = fs::read_to_string(src_dir.join("input.rs")).expect("read input.rs");
        let app_main_src = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../kino-app/src/main.rs"),
        )
        .expect("read kino-app/src/main.rs");

        // No file outside input.rs may draw a hand-rolled text caret.
        let raw_carets = hits(
            &all.iter()
                .filter(|s| s.file != "input.rs")
                .map(|s| Source {
                    file: s.file.clone(),
                    lines: s.lines.clone(),
                })
                .collect::<Vec<_>>(),
            |lines, i| lines[i].contains("text_caret("),
        );
        assert_none(
            "R8: editable text fields must render through input::render_editable_line or \
             input::render_editable_multiline (never raw text_caret outside input.rs).",
            raw_carets,
        );

        // Every ActiveTextField variant must be wired in both active_text_mut and on_key_down.
        let mut missing_fields = Vec::new();
        let active_text_fn = shell_src
            .find("fn active_text_mut(")
            .map(|start| {
                let rest = &shell_src[start..];
                let end = rest.find("fn message_words(").unwrap_or(rest.len());
                &rest[..end]
            })
            .unwrap_or("");
        let on_key_fn = shell_src
            .find("fn on_key_down(")
            .map(|start| {
                let rest = &shell_src[start..];
                let end = rest.find("fn submit_active_field(").unwrap_or(rest.len());
                &rest[..end]
            })
            .unwrap_or("");
        for &field in crate::input::ActiveTextField::ALL {
            let pat = format!("ActiveTextField::{field:?}");
            if !active_text_fn.contains(&pat) {
                missing_fields.push(format!("  {pat} missing from shell.rs active_text_mut"));
            }
            if !on_key_fn.contains(&pat) {
                missing_fields.push(format!("  {pat} missing from shell.rs on_key_down"));
            }
        }
        assert_none(
            "R8: every ActiveTextField variant must be wired in shell.rs active_text_mut and on_key_down.",
            missing_fields,
        );

        // Verify the selection, clipboard, menu, and pointer drag surface stays intact.
        let surface_bad = check_input_edit_surface(&shell_src, &input_src, &app_main_src);
        assert_none(
            "R8: editable text inputs must support Cmd+A, selection highlighting, range cut/copy/paste, \
             and pointer drag selection everywhere in the app.",
            surface_bad,
        );

        // Synthetic checks proving R8 catches regressions.
        assert!(!check_input_edit_surface("", "", "").is_empty());
        assert!(
            check_input_edit_surface("self.active_text_mut().map(std::mem::take)", "", "")
                .iter()
                .any(|e| e.contains("std::mem::take"))
        );
    }

    /// R9: detect banned 4-corner frame brackets / registration ticks in stage wordmark SVGs or UI code.
    fn check_corner_frame_brackets_svg(name: &str, svg: &str) -> Vec<String> {
        let mut bad = Vec::new();
        if svg.contains("{TICK}") {
            bad.push(format!(
                "  {name}: contains banned `{{TICK}}` corner-tick placeholder"
            ));
        }
        for ch in ['\u{250c}', '\u{2510}', '\u{2514}', '\u{2518}'] {
            if svg.contains(ch) {
                bad.push(format!(
                    "  {name}: contains banned corner-bracket glyph `{ch}`"
                ));
            }
        }
        // Detect banned registration/corner-bracket IDs.
        let lower = svg.to_ascii_lowercase();
        for banned_id in [
            "id=\"corner",
            "id=\"bracket",
            "id=\"tick",
            "id=\"registration",
        ] {
            if lower.contains(banned_id) {
                bad.push(format!(
                    "  {name}: contains banned corner-bracket group/element `{banned_id}`"
                ));
            }
        }
        // Detect 4+ open L-shaped corner tick `<path d="M ... L ... L ..."/>` paths (no close/curves).
        // Legitimate 2D vector motif strokes (open curves/waves/slices inside `motif-paths`) are allowed.
        let mut open_l_paths = 0usize;
        for line in svg.lines() {
            let trimmed = line.trim();
            if let Some(start) = trimmed.find("d=\"") {
                let rest = &trimmed[start + 3..];
                if let Some(end) = rest.find('"') {
                    let d = &rest[..end];
                    let has_close = d.contains(['Z', 'z']);
                    let has_curve = d.contains(['C', 'c', 'Q', 'q', 'A', 'a']);
                    let l_count = d.matches('L').count() + d.matches('l').count();
                    if !has_close && !has_curve && d.starts_with('M') && l_count == 2 {
                        open_l_paths += 1;
                    }
                }
            }
        }
        if open_l_paths >= 4 {
            bad.push(format!(
                "  {name}: contains {open_l_paths} open L-corner bracket paths"
            ));
        }
        bad
    }

    /// R9: detect `{TICK}` or Unicode corner-bracket glyphs in Rust UI production code.
    fn check_corner_frame_brackets_rs(file: &str, text: &str) -> Vec<String> {
        let mut bad = Vec::new();
        for (idx, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("#[cfg(test)]") {
                break;
            }
            if is_comment(line) {
                continue;
            }
            if line.contains("{TICK}") {
                bad.push(format!(
                    "  {file}:{}: contains banned `{{TICK}}` corner-tick replacement",
                    idx + 1
                ));
            }
            for ch in ['\u{250c}', '\u{2510}', '\u{2514}', '\u{2518}'] {
                if line.contains(ch) {
                    bad.push(format!(
                        "  {file}:{}: contains banned corner-bracket glyph `{ch}`",
                        idx + 1
                    ));
                }
            }
        }
        bad
    }

    /// Letters drawn by hand look childish on a control: the lettering plays over the stage only.
    #[test]
    fn drawn_lettering_stays_off_buttons_and_panels() {
        let mut bad = Vec::new();
        for source in sources() {
            let on_stage = ["lettering.rs", "stage_word.rs", "stage_film.rs"]
                .iter()
                .any(|file| source.file.ends_with(file));
            for (ix, line) in source.lines.iter().enumerate() {
                if !on_stage && line.contains("render_word(") {
                    bad.push(format!("  {}:{}", source.file, ix + 1));
                }
            }
        }
        assert_none("R10: drawn lettering outside the stage.", bad);
    }

    #[test]
    fn no_corner_frame_brackets() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let svg_dir = manifest.join("assets").join("stage-wordmarks");
        let mut svgs: Vec<_> = fs::read_dir(&svg_dir)
            .expect("read assets/stage-wordmarks")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "svg"))
            .collect();
        svgs.sort();
        assert!(
            !svgs.is_empty(),
            "R9: expected stage-wordmark SVGs in {}",
            svg_dir.display()
        );

        let mut bad = Vec::new();
        for path in svgs {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let text = fs::read_to_string(&path).expect("read stage-wordmark svg");
            bad.extend(check_corner_frame_brackets_svg(&name, &text));
        }
        for source in sources() {
            let joined = source.lines.join("\n");
            bad.extend(check_corner_frame_brackets_rs(&source.file, &joined));
        }
        assert_none(
            "R9: four-corner frame brackets and registration ticks are permanently banned in kino UI \
             and stage-wordmark SVGs.",
            bad,
        );

        // Synthetic checks proving R9 catches banned patterns and passes clean filled glyph SVGs.
        let bad_tick_svg =
            "<svg><g fill=\"none\" stroke=\"{TICK}\"><path d=\"M 6 14 L 6 7 L 13 7\"/></g></svg>";
        assert!(!check_corner_frame_brackets_svg("bad.svg", bad_tick_svg).is_empty());
        let bad_four_l_svg = concat!(
            "<svg>\n",
            "  <path d=\"M 6 14 L 6 7 L 13 7\"/>\n",
            "  <path d=\"M 90 7 L 97 7 L 97 14\"/>\n",
            "  <path d=\"M 6 40 L 6 47 L 13 47\"/>\n",
            "  <path d=\"M 90 47 L 97 47 L 97 40\"/>\n",
            "</svg>"
        );
        assert!(!check_corner_frame_brackets_svg("corners.svg", bad_four_l_svg).is_empty());
        assert!(
            !check_corner_frame_brackets_rs("lettering.rs", "raw.replace(\"{TICK}\", \"#fff\")")
                .is_empty()
        );
        assert!(
            !check_corner_frame_brackets_rs("desk_view.rs", "let s = \"\u{250c} title \u{2518}\";")
                .is_empty()
        );
        let clean_svg = concat!(
            "<svg viewBox=\"0 0 520 210\">",
            "<g id=\"motif-paths\"><path id=\"m0\" d=\"M 20 100 C 120 40 240 160 460 95\" fill=\"none\" stroke=\"#ffffff\"/></g>",
            "<g id=\"hero-glyphs\"><path id=\"h0\" d=\"M10 10L90 10L90 90Z\" fill=\"#ffffff\"/></g>",
            "</svg>"
        );
        assert!(check_corner_frame_brackets_svg("clean.svg", clean_svg).is_empty());
    }

    /// R10: detect banned CSS-looking glowy radial-gradient orb backgrounds in stage/canvas views.
    fn check_glowy_orb_backgrounds(file: &str, text: &str) -> Vec<String> {
        let mut bad = Vec::new();
        for (idx, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("#[cfg(test)]") {
                break;
            }
            if is_comment(line) {
                continue;
            }
            if line.contains("RadialGradient") {
                bad.push(format!(
                    "  {file}:{}: banned RadialGradient orb shader in stage/canvas background",
                    idx + 1
                ));
            }
            if file == "desk_view.rs"
                && [
                    "studio_atmosphere_image",
                    "ATMOSPHERE_DARK",
                    "ATMOSPHERE_LIGHT",
                ]
                .iter()
                .any(|needle| line.contains(needle))
            {
                bad.push(format!(
                    "  {file}:{}: banned glowy atmosphere orb helper",
                    idx + 1
                ));
            }
        }
        bad
    }

    #[test]
    fn no_glowy_orb_backgrounds() {
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut bad = Vec::new();
        for file in ["desk_view.rs", "stage.rs", "new_video.rs", "projects.rs"] {
            let text = fs::read_to_string(src_dir.join(file)).expect("read ui source");
            bad.extend(check_glowy_orb_backgrounds(file, &text));
        }
        assert_none(
            "R10: CSS-looking glowy RadialGradient background orbs are permanently banned in kino UI. \
             Use clean matte cinema surfaces and real moving content instead.",
            bad,
        );

        // Synthetic checks proving R10 catches banned orb shaders and passes clean matte code.
        assert!(
            !check_glowy_orb_backgrounds("desk_view.rs", "let g = RadialGradient::new();")
                .is_empty()
        );
        assert!(
            !check_glowy_orb_backgrounds(
                "desk_view.rs",
                "let img = studio_atmosphere_image(true);"
            )
            .is_empty()
        );
        assert!(
            check_glowy_orb_backgrounds("desk_view.rs", "div().size_full().bg(pal.surface)")
                .is_empty()
        );
    }
}
