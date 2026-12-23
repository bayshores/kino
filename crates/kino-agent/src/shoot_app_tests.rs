use std::time::Duration;

use kino_schema::{ApprovalMode, ApprovalPolicy};
use serde_json::Value;

use super::*;
use crate::shoot::tests::Set;
use crate::shoot_screen::{ShootButton, ShootNow};
use crate::tests::{gray_clip, stand_in_recorder};

/// The app the stand-in kino-apps finds from now on.
fn finds(set: &Set, more: Value) {
    let mut app = json!({ "name": "Harbor", "id": "test.harbor", "version": "2.3",
        "modified": "2026-12-20T10:11:12+01:00", "path": "/Applications/Harbor.app",
        "running": false, "others": [], "trusted": true });
    app.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    std::fs::write(set.ws.dir.join("app.json"), app.to_string()).unwrap();
}

fn shoot() -> Value {
    json!({ "step": "shoot", "app": "Harbor", "clips": ["Export it"] })
}

async fn open_app(set: &Set) -> ToolResponse {
    finds(set, json!({}));
    set.allow(&set.send(shoot()).await).await;
    let open = set.send(shoot()).await;
    assert!(open.text.contains("Harbor is open"), "{}", open.text);
    open
}

/// The question comes before the app opens, names the copy, and no rule or mode answers it.
#[tokio::test]
async fn an_app_opens_only_after_a_yes_to_that_app() {
    let set = Set::new("shoot-app-ask").await;
    let mut both = shoot();
    both["url"] = json!("localhost:3000");
    assert!(set.refused(both).await.contains("not both"));
    let dashboard = set.svc.dashboard_state();
    let mut settings = dashboard.settings();
    settings.approval_mode = ApprovalMode::Auto;
    (settings.approvals).insert(FILM_APP.into(), ApprovalPolicy::Allow);
    dashboard.replace_settings(settings).await.unwrap();

    let others = json!([{ "path": "/Old/Harbor.app", "version": "2.2" }]);
    finds(&set, json!({ "others": others }));
    let asked = set.send(shoot()).await;
    assert_eq!(asked.data["summary"], "filming Harbor");
    let saved = dashboard.get_approval(asked.data["id"].as_str().unwrap());
    let facts = saved.expect("the question").spec.expect("facts");
    assert_eq!(
        (&facts["drive"], &facts["version"]),
        (&json!(true), &json!("2.3"))
    );
    assert_eq!(facts["others"], others);
    assert_eq!((set.asked("inspect"), set.asked("open")), (1, 0));
    set.allow(&asked).await;
    let open = set.send(shoot()).await;
    assert_eq!(set.asked("open"), 1, "{}", open.text);

    // The app runs by now only because kino opened it: no new question, and not the person's own.
    finds(&set, json!({ "running": true, "others": others }));
    let again = set.send(shoot()).await;
    assert!(again.text.contains("Harbor is open"), "{}", again.text);
    set.send(json!({ "step": "wrap" })).await;

    // The yes was to open that copy. Their own open app, another copy and another app are asked.
    for (more, facts) in [
        (
            json!({ "path": "/Old/Harbor.app" }),
            json!({ "commands": false }),
        ),
        (
            json!({ "id": "com.apple.dt.Xcode" }),
            json!({ "commands": true }),
        ),
        (
            json!({ "id": "test.pier", "label": "Pier" }),
            json!({ "ownName": "Pier" }),
        ),
        (json!({ "running": true }), json!({ "running": true })),
    ] {
        finds(&set, more.clone());
        let other = set.send(shoot()).await;
        assert_eq!(other.data["status"], "awaiting_approval", "{more}");
        let saved = dashboard.get_approval(other.data["id"].as_str().unwrap());
        let asked = saved.expect("the question").spec.expect("facts");
        for (key, value) in facts.as_object().unwrap() {
            assert_eq!(&asked[key], value, "{more}");
        }
        assert_eq!(set.asked("open"), 2);
        if more["running"] == true {
            set.allow(&other).await;
        }
    }
    let own = set.send(shoot()).await;
    assert!(own.text.contains("person's own window"), "{}", own.text);
}

/// A yes to record its window lets nobody click in the app.
#[tokio::test]
async fn a_yes_to_record_an_app_is_no_yes_to_click_in_it() {
    let set = Set::new("shoot-app-record").await;
    (set.svc.recorder()).use_helper(stand_in_recorder(&set.ws.dir, ":"));
    let record = json!({ "step": "start", "target": { "app": "Notes" } });
    set.allow(&set.send(record).await).await;
    finds(&set, json!({ "name": "Notes", "id": "com.apple.Notes" }));
    let asked = set.send(shoot()).await;
    assert_eq!(asked.data["status"], "awaiting_approval", "{}", asked.text);
    assert_eq!(set.asked("open"), 0);
}

#[tokio::test]
async fn some_apps_are_refused_with_no_question() {
    let set = Set::new("shoot-app-never").await;
    for id in [
        APP_BUNDLE_ID,
        "com.apple.systempreferences",
        "com.apple.passwords",
        "com.apple.Terminal",
        "com.apple.ScriptEditor2",
        "com.apple.shortcuts",
        "dev.warp.Warp-Preview",
        "com.1password.1password",
        "com.bitwarden.desktop",
        "com.authy.authy-mac",
    ] {
        finds(&set, json!({ "id": id }));
        let why = set.refused(shoot()).await;
        assert!(why.contains("kino never films Harbor"), "{id}: {why}");
    }
    for browser in [
        json!({ "id": "com.apple.Safari" }),
        json!({ "id": "test.surf", "browser": true }),
    ] {
        finds(&set, browser);
        let why = set.refused(shoot()).await;
        assert!(why.contains("with url instead"), "{why}");
    }
    finds(&set, json!({ "trusted": false }));
    let why = set.refused(shoot()).await;
    assert!(why.contains("Accessibility"), "{why}");
    assert_eq!(set.svc.dashboard_state().approvals(None).len(), 0);
    assert_eq!(set.asked("open"), 0);
}

/// The film leaves out the title bar, what only pages have says what to do instead, and risky
/// presses ask with the app's name.
#[tokio::test]
async fn an_app_is_filmed_like_a_page() {
    let set = Set::new("shoot-app-take").await;
    let Some(clip) = gray_clip(&set.ws.dir) else {
        return;
    };
    let meta = json!({ "state": "stopped", "stopped": "agent", "duration": 2.0,
        "frame": { "width": 1000, "height": 700 } });
    let folder = format!(
        r#"mkdir -p "$folder"; cp '{}' "$folder/screen.mp4"; echo '{meta}' > "$folder/recording.json""#,
        clip.display()
    );
    (set.svc.recorder()).use_helper(stand_in_recorder(&set.ws.dir, &folder));
    let open = open_app(&set).await;
    assert!(!open.text.contains("app:test.harbor"), "{}", open.text);
    let shown = set.svc.shoot_screen().expect("a shoot");
    assert_eq!(shown.app.as_deref(), Some("Harbor"));
    assert_eq!((shown.size, shown.top), ((1000.0, 732.0), 32.0));

    let act = |step: &str, actions: Value| json!({ "step": step, "clip": "Export it", "actions": actions });
    let filmed = set.send(act("take", json!([{ "click": "Export" }]))).await;
    assert_eq!(filmed.data["complete"], true, "{}", filmed.text);
    let starts = std::fs::read_to_string(set.ws.dir.join("starts.log")).unwrap();
    assert!(
        starts.contains(r#""window":41"#) && starts.contains(r#""top":32"#),
        "{starts}"
    );
    let shown = set.svc.shoot_screen().expect("a shoot");
    assert_eq!(shown.size, (900.0, 632.0), "the click made it smaller");

    // An app has no address to begin again from, so the agent brings it back first.
    let take = act("take", json!([{ "wait": "slow" }, { "click": "Export" }]));
    let (again, ()) = tokio::join!(set.send(take), async {
        while set.svc.shoot_screen().expect("a shoot").now != ShootNow::Filming {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        set.svc
            .steer_shoot(&set.project, ShootButton::Again)
            .await
            .unwrap();
    });
    assert_eq!(again.data["filmed"], false, "{}", again.text);
    assert!(again.text.contains("bring the app back"), "{}", again.text);
    assert_eq!(set.asked("click"), 1, "nothing was played again");

    let goto = set.refused(act("do", json!([{ "goto": "/a" }]))).await;
    assert!(goto.contains("Click what leads there"), "{goto}");
    let sign_in = set.refused(json!({ "step": "sign_in" })).await;
    assert!(
        sign_in.contains("sign in to the app themselves"),
        "{sign_in}"
    );

    let risky = set.send(act("do", json!([{ "click": "Send" }]))).await;
    assert_eq!(
        risky.data["summary"],
        "pressing Send on Harbor, in its window \"A\""
    );
    let presses = r#"{"name":"Move to Trash","near":false}"#;
    std::fs::write(set.ws.dir.join("presses.json"), presses).unwrap();
    let shortcut = set
        .send(act("do", json!([{ "key": "cmd+backspace" }])))
        .await;
    let summary = shortcut.data["summary"].as_str().unwrap();
    assert!(summary.starts_with("pressing Move to Trash on Harbor"));
    let presses = r#"{"name":"enter in Message","asks":true}"#;
    std::fs::write(set.ws.dir.join("presses.json"), presses).unwrap();
    let enter = set.send(act("do", json!([{ "key": "enter" }]))).await;
    let summary = enter.data["summary"].as_str().unwrap();
    assert!(summary.starts_with("pressing enter in Message on Harbor"));
    assert_eq!((set.asked("click"), set.asked("key")), (1, 0));
    let choose = |value: &str| {
        let choice = json!({ "name": "Actions menu", "value": value });
        act("do", json!([{ "select": choice }]))
    };
    let trash = set.send(choose("Move to Trash")).await;
    let summary = trash.data["summary"].as_str().unwrap();
    assert!(summary.starts_with("pressing Move to Trash in Actions menu on Harbor"));
    assert_eq!(set.asked("select"), 0);
    set.allow(&trash).await;
    set.send(choose("Move to Trash")).await;
    set.send(choose("Duplicate")).await;
    assert_eq!(set.asked("select"), 2);

    let closed = set.asked("close");
    let wrap = set.send(json!({ "step": "wrap" })).await;
    assert!(wrap.text.contains("unsaved work"), "{}", wrap.text);
    assert_eq!(set.asked("close"), closed + 1);
    assert!(set.svc.shoot_screen().is_none());

    // Another app that does not open takes nothing away from the clips of this one.
    set.send(shoot()).await;
    finds(&set, json!({ "name": "Pier", "id": "test.pier" }));
    let pier = set.send(shoot()).await;
    assert_eq!(set.facts(&pier)["instead"], "Harbor");
    set.allow(&pier).await;
    std::fs::write(set.ws.dir.join("no-open"), "").unwrap();
    set.refused(shoot()).await;
    let end = set.svc.shoot_end().expect("the clips stay");
    assert_eq!(end.place, "Harbor");
    assert_eq!(end.missed.as_deref(), Some("Pier"));
    assert!(end.clips[0].filmed.is_some());
}

/// The person saw the app as it was when kino asked. After another click the same button can be
/// about something else, so their yes no longer counts, given or not given yet.
#[tokio::test]
async fn a_yes_ends_when_another_press_comes_first() {
    let set = Set::new("shoot-app-yes").await;
    open_app(&set).await;
    let act = |actions: Value| json!({ "step": "do", "actions": actions });
    let send = act(json!([{ "click": "Send" }]));
    set.allow(&set.send(send.clone()).await).await;
    set.send(act(json!([{ "click": "Next project" }]))).await;
    let asked = set.send(send.clone()).await;
    assert_eq!(asked.data["status"], "awaiting_approval", "{}", asked.text);
    set.send(act(json!([{ "click": "Next project" }]))).await;
    let id = asked.data["id"].as_str().unwrap();
    let open = set.svc.dashboard_state().get_approval(id).unwrap();
    assert_eq!(open.status, "canceled");

    // In one list with the press it was asked for, the way there is part of what they allowed.
    let both = act(json!([{ "click": "Next project" }, { "click": "Send" }]));
    set.allow(&set.send(both.clone()).await).await;
    let done = set.send(both).await;
    assert!(done.text.contains("All 2 actions"), "{}", done.text);
}

/// A helper that quit in the middle leaves the app's window past the corner of the screen.
#[tokio::test]
async fn an_app_comes_back_after_its_helper_quit() {
    let set = Set::new("shoot-app-back").await;
    open_app(&set).await;
    let moved = set.svc.config().data_dir.join("film-app.json");
    std::fs::write(&moved, r#"{"name":"Harbor"}"#).unwrap();
    let quit = json!({ "step": "do", "actions": [{ "wait": "quit" }] });
    let why = set.refused(quit).await;
    assert!(why.contains("back on the screen"), "{why}");
    assert!(!moved.exists());

    // The same when kino itself quit then: the next start brings it back.
    std::fs::write(&moved, r#"{"name":"Harbor"}"#).unwrap();
    set.svc.forget_filmed_pages().await;
    assert_eq!(set.asked("restore"), 2);
}

/// With no step to answer, the agent's inbox says that the app stays open.
#[tokio::test]
async fn an_app_that_stays_open_is_told_when_the_shoot_ends_by_itself() {
    let set = Set::new("shoot-app-stays").await;
    open_app(&set).await;
    assert!(set.is_silent_for(Duration::ZERO).await);
    let next = set.send(json!({ "step": "status" })).await;
    assert!(next.text.contains("unsaved work"), "{}", next.text);

    // Another app that does not open ends the shoot, and the answer still tells of the first one.
    set.send(shoot()).await;
    std::fs::write(set.ws.dir.join("no-open"), "").unwrap();
    let why = set.refused(shoot()).await;
    assert_eq!(why.matches("unsaved work").count(), 2, "{why}");

    set.send(shoot()).await;
    let dashboard = set.svc.dashboard_state();
    let mut never = dashboard.settings();
    (never.approvals).insert(FILM_APP.into(), ApprovalPolicy::Deny);
    dashboard.replace_settings(never).await.unwrap();
    let no = set.send(json!({ "step": "look" })).await;
    assert_eq!(no.error_code.as_deref(), Some("denied"), "{}", no.text);
    assert!(no.text.contains("unsaved work"), "{}", no.text);
}
