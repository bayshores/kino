//! What an agent asks the person before it does it: the kinds, their rules, and what Auto mode lets
//! go on by itself. The saved rules themselves are part of [`crate::DashboardSettings`].

use serde::{Deserialize, Serialize};

pub const APPROVAL_KINDS: [&str; 10] = [
    "final-render",
    "delete-scene",
    "delete-project",
    "overwrite-export",
    "large-import",
    "share-link",
    "crew-budget",
    // Filming: a web page kino opens itself, something on this Mac's screen, and a button that
    // sends, deletes, pays, publishes or invites while filming.
    "film-site",
    "film-app",
    "film-risky",
];

/// The kind of a final that goes out with known problems, by the person's click.
pub const EXPORT_ANYWAY: &str = "export-anyway";

/// Kinds the person answers every single time. Ask and Never are the only rules for them: a saved
/// Allow is dropped when the settings are read, and counts as Ask until then.
/// "Export anyway" lets one film out as it is now, so its yes is never a rule either.
pub const ALWAYS_ASK_KINDS: [&str; 2] = ["film-risky", EXPORT_ANYWAY];

pub const STOP_KINDS: [&str; 4] = ["board", "rough", "color", "sound"];
pub const STOP_APPROVAL_KINDS: [&str; 4] = [
    "checkpoint-board",
    "checkpoint-rough",
    "checkpoint-color",
    "checkpoint-sound",
];

/// What Auto mode allows without asking: work inside the project that can be undone or made again.
/// Never a share link, deleting a project, writing over an export or filming this Mac's screen.
pub const AUTO_KINDS: [&str; 9] = [
    "final-render",
    "large-import",
    "delete-scene",
    "crew-budget",
    "film-site",
    "checkpoint-board",
    "checkpoint-rough",
    "checkpoint-color",
    "checkpoint-sound",
];

/// Approval policy for guarded actions and checkpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalPolicy {
    #[default]
    Ask,
    Allow,
    Deny,
}

/// Whether kino asks the person at each stop (Ask), or lets the kinds in [`AUTO_KINDS`] go on by
/// themselves (Auto). A rule the person saved for one kind always wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalMode {
    #[default]
    Ask,
    Auto,
}
