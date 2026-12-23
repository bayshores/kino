//! Filming a Mac app (`step:"shoot", app:"Harbor"`): which app that is, the apps kino never films,
//! and the person's yes to open it and to click and type in it. From there on it is the same shoot
//! as of a web page (shoot.rs): `kino-apps` answers like `kino-browser`.

use kino_platform::HelperKind;
use kino_platform::browser::{AppFound, BrowserHelper, WindowShape};
use kino_platform::update_package::APP_BUNDLE_ID;
use kino_store::{FILM_APP, FILM_RISKY};
use serde_json::json;

use crate::AgentService;
use crate::approvals::ask;
use crate::record_ask::person_says;
use crate::shoot::{Shoot, helper_binary, waits, wrong};
use crate::shoot_actions::{Action, Call, Page, page_words, refusal};
use crate::shoot_place::{Films, Place, Subject};
use crate::types::{AgentError, ToolResponse};

/// Bundle ids in small letters. One that ends in a full stop is a family of apps.
const SETTINGS_AND_PASSWORDS: [&str; 17] = [
    "com.apple.systempreferences",
    "com.apple.passwords",
    "com.apple.keychainaccess",
    "com.1password.",
    "com.agilebits.",
    "com.bitwarden.",
    "org.keepassxc.",
    "com.dashlane.",
    "com.lastpass.",
    "me.proton.pass.",
    "in.sinew.",
    "com.nordpass.",
    "com.markmcguill.strongbox.",
    "com.hicknhacksoftware.macpass",
    "com.authy.",
    "com.2fas.",
    "com.yubico.",
];
/// What is typed in these runs as a command, outside all of kino's own rules.
const RUN_COMMANDS: [&str; 16] = [
    "com.apple.terminal",
    "com.apple.scripteditor2",
    "com.apple.automator",
    "com.apple.shortcuts",
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "com.github.wez.wezterm",
    "com.superlogical.rex",
    "co.zeit.hyper",
    "dev.herdr.app",
    "dev.warp.",
    "dev.commandline.waveterm",
    "com.raphaelamorim.rio",
    "net.kovidgoyal.kitty",
    "org.alacritty",
    "org.tabby",
];
/// Their windows are web pages, so a click there skips the question about each address.
const BROWSERS: [&str; 6] = [
    "com.apple.safari",
    "com.google.chrome",
    "org.mozilla.",
    "com.microsoft.edgemac",
    "com.brave.",
    "company.thebrowser.",
];
/// Editors with a terminal inside, and coding agents. kino types in no terminal (`kino-apps`
/// refuses), but a build, a task or a message there runs commands too, so the question says it.
const CAN_RUN_COMMANDS: [&str; 11] = [
    "com.openai.codex",
    "com.anthropic.claudefordesktop",
    "com.microsoft.vscode",
    "com.vscodium",
    "com.todesktop.230313mzl4w4u92",
    "com.exafunction.windsurf",
    "dev.zed.",
    "com.sublimetext.",
    "com.apple.dt.xcode",
    "com.jetbrains.",
    "com.google.android.studio",
];

fn among(id: &str, known: &[&str]) -> bool {
    let id = id.to_ascii_lowercase();
    known.iter().any(|known| match known.ends_with('.') {
        true => id.starts_with(known),
        false => id == *known,
    })
}

/// Why kino opens this app for no agent, whatever the person allowed.
fn never_filmed(app: &AppFound) -> Option<&'static str> {
    if app.id.eq_ignore_ascii_case(APP_BUNDLE_ID) {
        Some("it is kino itself, and a click there could press Allow")
    } else if among(&app.id, &SETTINGS_AND_PASSWORDS) {
        Some("it holds the person's settings or passwords")
    } else if among(&app.id, &RUN_COMMANDS) {
        Some("what is typed there runs as a command on this Mac")
    } else if app.browser || among(&app.id, &BROWSERS) {
        Some("it is a web browser. Film the page itself with url instead")
    } else {
        None
    }
}

/// The app the agent named, once the person allowed it. `Err` holds the answer to give instead.
/// `open` is the shoot it is asked in.
pub(crate) async fn app_to_film(
    call: &Call,
    app: &str,
    clips: &[String],
    open: Option<&Shoot>,
) -> Result<Result<Subject, ToolResponse>, AgentError> {
    if let Some(no) = call.refused(true).await? {
        return Ok(Err(no));
    }
    let apps = BrowserHelper::for_apps(helper_binary(&call.svc, HelperKind::Apps)?);
    let allowed = allowed(call, &apps, app, clips, open).await;
    if !matches!(allowed, Ok(Ok(_))) {
        apps.close().await;
    }
    Ok(allowed?.map(|(found, place)| Subject {
        browser: apps,
        place,
        url: address(&found),
        films: Films::App(found),
    }))
}

fn address(app: &AppFound) -> String {
    format!("app:{}", app.id)
}

/// Looks the app up, which opens nothing, and asks the person about exactly that copy.
async fn allowed(
    call: &Call,
    apps: &BrowserHelper,
    app: &str,
    clips: &[String],
    open: Option<&Shoot>,
) -> Result<Result<(AppFound, Place), ToolResponse>, AgentError> {
    let found = apps.inspect(app).await;
    let mut found = found.map_err(|error| wrong(format!("{}.", refusal(&error))))?;
    let name = page_words(&found.name, 60);
    if let Some(why) = never_filmed(&found) {
        return Err(wrong(format!("kino never films {name}: {why}.")));
    }
    if !found.trusted {
        return Err(wrong(format!(
            "kino may not click in other apps yet, so it cannot film {name}. Ask the person to turn on kino in System Settings, Privacy & Security, Accessibility. Then send this shoot again."
        )));
    }
    // It runs only because kino opened it for this shoot, and kino closes it before it opens again.
    if open.is_some_and(|shoot| shoot.page.ours && shoot.page.url == address(&found)) {
        found.running = false;
    }
    // A yes to open an app is none to their own open one, or to another copy with the same id.
    let how = if found.running { "running" } else { "open" };
    let target = format!("drive:{how}:{}:{}", found.id, found.path);
    let question = ask(FILM_APP, format!("filming {name}"), Some(vec![target])).with_facts(json!({
        "drive": true,
        "app": name,
        "ownName": page_words(&found.label, 60),
        "version": found.version,
        "modified": found.modified,
        "path": found.path,
        "others": found.others,
        "running": found.running,
        "commands": among(&found.id, &CAN_RUN_COMMANDS),
    }));
    let place = Place {
        key: format!("{}:{}", address(&found), found.path),
        name,
        question,
    };
    let question = place.asks(&call.svc, &call.project, clips, open);
    let after =
        "The app is not opened or filmed yet, also when they allow it: then send this shoot again.";
    let project = Some(call.project.as_str());
    let answer = person_says(
        &call.svc,
        &call.caller,
        question,
        project,
        &call.input,
        after,
    )
    .await?;
    Ok(answer.map_or(Ok((found, place)), Err))
}

impl Page {
    /// Where its things are, for a sentence.
    pub(crate) fn inside(&self) -> String {
        match &self.app {
            Some(name) => format!("in {name}"),
            None => "on the page".into(),
        }
    }

    /// How the next take gets a clean start.
    pub(crate) fn afresh(&self) -> &'static str {
        match self.app {
            Some(_) => "First bring the app back to where this clip begins, with step do.",
            None => "Begin it with goto, so that it starts on a fresh page.",
        }
    }

    /// An app has no addresses, so none of the actions can be a goto.
    pub(crate) fn can(&self, actions: &[Action]) -> Result<(), AgentError> {
        match &self.app {
            Some(name) if actions.iter().any(|one| matches!(one, Action::Goto { .. })) => {
                Err(wrong(format!(
                    "goto is for web pages, and {name} is a Mac app. Click what leads there in it, or press its shortcut with key."
                )))
            }
            _ => Ok(()),
        }
    }

    /// Keeps the app's window as it is now: its title, and its size when that is known.
    pub(crate) fn takes(&mut self, title: &str, shape: WindowShape) {
        if self.app.is_some() {
            self.title = page_words(title, 80);
            if shape.width > 0.0 && shape.height > 0.0 {
                (self.size, self.top) = ((shape.width, shape.height), shape.top);
            }
        }
    }

    pub(crate) fn show(&self, svc: &AgentService) {
        svc.show_shoot(|screen| (screen.size, screen.top) = (self.size, self.top));
    }

    /// Remembers which actions a question of `do` was about.
    pub(crate) fn asks(&mut self, answer: &ToolResponse, actions: &[Action]) {
        if self.app.is_some() && waits(answer) {
            let id = answer.data["id"].as_str().unwrap_or_default();
            self.asked = Some((id.to_string(), actions.to_vec()));
        }
    }

    /// The person answered about the app as it was. When other presses come first, the same button
    /// can be about another mail or project by then, so that yes is over.
    pub(crate) async fn forget_yes(
        &mut self,
        call: &Call,
        actions: &[Action],
    ) -> Result<(), AgentError> {
        let presses = actions.iter().any(|one| one.pressing(true).is_some());
        let others = |asked: &mut (String, Vec<Action>)| presses && !asked.1.ends_with(actions);
        let Some((id, _)) = self.asked.take_if(others) else {
            return Ok(());
        };
        let known = call.svc.dashboard_state();
        if known.cancel_approval(&id).await?.is_none()
            && let Some(yes) = known.get_approval(&id)
        {
            for target in yes.targets.iter().flatten().flat_map(|(_, all)| all) {
                known.spend_yes(&call.project, FILM_RISKY, target).await?;
            }
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
#[path = "shoot_app_tests.rs"]
mod tests;
