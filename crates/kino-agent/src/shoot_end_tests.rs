use std::time::{Duration, Instant};

use serde_json::Value;

use super::*;
use crate::shoot::tests::Set;
use crate::shoot_screen::ShootButton;

fn shoot(url: &str) -> Value {
    json!({ "step": "shoot", "url": url, "clips": ["Export it"] })
}

/// A shoot with one filmed clip. `None` without ffmpeg.
async fn filmed(tag: &str) -> Option<Set> {
    let set = Set::new(tag).await;
    if !set.can_film() {
        return None;
    }
    set.open().await;
    let take = json!({ "step": "take", "clip": "Export it", "actions": [{ "click": "Export" }] });
    let film = set.send(take).await;
    assert_eq!(film.data["complete"], true, "{}", film.text);
    Some(set)
}

/// A site that sends the page to an address nobody allowed did not open. The clips of the site
/// before stay filmed, Film the rest tries the new one again, and going back goes on with them.
#[tokio::test]
async fn a_site_that_leads_elsewhere_takes_no_clips_away() {
    let Some(set) = filmed("shoot-leads").await else {
        return;
    };
    let (svc, project) = (&set.svc, set.project.as_str());
    svc.film_other_site(project, "localhost:3001")
        .await
        .unwrap();
    std::fs::write(set.ws.dir.join("leaves"), "").unwrap();
    let why = set.refused(shoot("localhost:3001")).await;
    assert!(why.contains("localhost:3001 did not open"), "{why}");
    assert!(why.contains("start again with step shoot"), "{why}");
    assert!(svc.shoot_screen().is_none());
    let end = svc.shoot_end().expect("the clips stay");
    assert!(end.clips[0].filmed.is_some());
    assert_eq!(end.place, "localhost:3000");
    assert_eq!(end.missed.as_deref(), Some("localhost:3001"));
    svc.dashboard_state().stop_filming(project).await.unwrap();
    assert_eq!(svc.film_the_rest(project).await.unwrap(), ["Export it"]);
    let site = ["site:http://localhost:3001".to_string()];
    let known = svc.dashboard_state();
    assert!(known.person_allowed(project, kino_store::FILM_SITE, &site));

    set.allow(&set.send(shoot("localhost:3000")).await).await;
    let back = set.send(shoot("localhost:3000")).await;
    assert!(back.text.contains("kept: Export it"), "{}", back.text);
}

/// Wrap tells once that a clip is wanted again, also when the page was opened again since.
#[tokio::test]
async fn a_clip_wanted_again_holds_up_one_wrap_only() {
    let Some(set) = filmed("shoot-told").await else {
        return;
    };
    let wrap = || json!({ "step": "wrap" });
    let project = set.project.as_str();
    set.svc.film_clip_again(project, "Export it").await.unwrap();
    assert!(set.refused(wrap()).await.contains("filmed again"));
    set.send(shoot("localhost:3000/b")).await;
    set.send(wrap()).await;
    assert!(set.svc.shoot_screen().is_none());
}

/// When kino cannot write down which cookies to delete later, the page before stays open.
#[tokio::test]
async fn a_shoot_that_cannot_start_leaves_the_one_before_open() {
    let set = Set::new("shoot-no-list").await;
    set.open().await;
    let list = set.svc.config().data_dir.join("film-stores.json");
    std::fs::remove_file(&list).unwrap();
    std::fs::create_dir_all(list.join("x")).unwrap();
    set.refused(shoot("localhost:3000/b")).await;
    assert!(set.svc.shoot_screen().is_some());
    set.send(json!({ "step": "look" })).await;
    assert!(!set.is_silent_for(Duration::from_secs(60)).await);
}

/// Words can reach the agent late. They end the pause they were written in, never a later one or
/// the one of another video.
#[tokio::test]
async fn late_words_end_their_own_pause_only() {
    let set = Set::new("shoot-late-words").await;
    set.open().await;
    let (svc, project) = (&set.svc, set.project.as_str());
    let pause = || svc.steer_shoot(project, ShootButton::Pause);
    let paused = || svc.shoot_wish() == Some(ShootWish::Pause);
    let before = Instant::now();
    pause().await.unwrap();
    svc.go_on_after(project, before).await.unwrap();
    svc.go_on_after("other", Instant::now()).await.unwrap();
    assert!(svc.steer_shoot("other", ShootButton::GoOn).await.is_err());
    assert!(paused());
    svc.go_on_after(project, Instant::now()).await.unwrap();
    assert!(!paused());
}

/// Another page of the site keeps the clips, and another port or scheme is another site.
#[tokio::test]
async fn a_typed_address_is_the_same_site_or_another() {
    let set = Set::new("shoot-same-site").await;
    set.open().await;
    let screen = set.svc.shoot_screen().unwrap();
    for (typed, same) in [
        ("localhost:3000/prices", true),
        ("HTTP://LOCALHOST:3000", true),
        ("localhost:3001", false),
        ("https://localhost:3000", false),
        ("two words", false),
    ] {
        assert_eq!(screen.films_at(typed), same, "{typed}");
    }
}
