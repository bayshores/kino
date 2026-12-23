//! The step that films the person's app: their message is about an app or a site, and the video
//! has no footage of it. kino opens the page or the Mac app and films it (shoot.rs), so an agent
//! never has to draw a pretend screen or know beforehand that kino can film.

use std::sync::LazyLock;

use kino_store::{AgentState, FILM_APP, FILM_SITE, MediaRecord};
use regex_lite::Regex;
use serde_json::{Value, json};

/// An address on this Mac: nothing but the person's own page is there.
static LOCAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:https?://)?\b(?:localhost|127\.0\.0\.1)(?::\d+)?(?:/[^\s,;)>\x22']*)?")
        .unwrap()
});
static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:https?://(?:[a-z0-9-]+\.)+[a-z]{2,}|\b(?:[a-z0-9-]+\.)+(?:com|app|io|dev|ai|co|net|org|so|sh|me|edu)\b)(?::\d+)?(?:/[^\s,;)>\x22']*)?").unwrap()
});
/// Places that hold videos, songs and code. A link there is a reference or a file, not the app.
static ELSEWHERE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:youtube|youtu|vimeo|tiktok|instagram|twitter|x|reddit|spotify|soundcloud|pinterest|behance|dribbble|github|gitlab|drive\.google|dropbox)\.").unwrap()
});
/// The words before a link that only shows the style they want.
static STYLE_OF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:like|as on|style of|inspired by|similar to|reference:?)\s+(?:the\s+)?$")
        .unwrap()
});
static APP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(?:my|our|this|the)\s+(?:[\w-]+\s+){0,2}(?:apps?|web\s?sites?|sites?|saas|dashboard|landing page)\b",
        r"|\b(?:demo|walkthrough)\s+(?:video\s+)?(?:of|for)\b",
    ))
    .unwrap()
});
/// They bring footage, or want none.
static NOT_FILMED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(?:no|without|avoid|don['\u{2019}]?t|do not|never)\s+(?:[\w-]+\s+){0,2}(?:footage|record\w*|film\w*|screens?|screencasts?)\b",
        r"|\b(?:my|our|these|this|the|attached)\s+(?:[\w-]+\s+){0,2}(?:clips?|footage|recordings?|screencasts?)\b",
        r"|\bI(?:['\u{2019}]ve| have)?\s+(?:already\s+)?(?:filmed|recorded)\b",
    ))
    .unwrap()
});

/// What the message asks to show, when that is an app nobody filmed.
#[derive(Debug, PartialEq)]
enum Shown {
    At(String),
    /// An app with no address given.
    App,
}

fn shown(words: &str) -> Option<Shown> {
    if NOT_FILMED.is_match(words) {
        return None;
    }
    let trimmed = |text: &str| Shown::At(text.trim_end_matches(['.', '!', '?', ':']).to_string());
    if let Some(found) = LOCAL.find(words) {
        return Some(trimmed(found.as_str()));
    }
    if !APP.is_match(words) {
        return None;
    }
    let own = LINK.find_iter(words).find(|link| {
        let before = &words[..link.start()];
        // The end of a mail address is no site.
        !before.ends_with('@') && !ELSEWHERE.is_match(link.as_str()) && !STYLE_OF.is_match(before)
    });
    Some(own.map_or(Shown::App, |link| trimmed(link.as_str())))
}

/// The step and its call, or None when the message shows no app or the project cannot or need not
/// film one.
pub(crate) fn film_step(
    state: &AgentState,
    files: crate::order::Picture,
) -> Option<(String, Value)> {
    let asks = crate::brief::load_brief(state).asks;
    let words: Vec<&str> = asks.iter().map(|ask| ask.text.as_str()).collect();
    let app = shown(&words.join("\n"))?;
    // Screenshots can carry a video about "our app". They cannot carry one about an address.
    let stills_do = app == Shown::App;
    if !files.can_film(stills_do) {
        return None;
    }
    let (step, url) = match app {
        Shown::At(url) => (
            "there is no footage of the app yet: film it, kino opens the page itself",
            url,
        ),
        Shown::App => (
            "there is no footage of the app yet: film it, kino opens it itself (url for one that runs in a browser, app for a Mac app; ask the person when you cannot tell)",
            "<its address, such as http://localhost:3000. For a Mac app send app with its name, and no url>".to_string(),
        ),
    };
    let clips = json!(["<what the first clip shows>", "<the next>"]);
    let options = json!({ "step": "shoot", "url": url, "clips": clips });
    let input = json!({ "action": "record", "options": options });
    Some((step.into(), json!({ "tool": "project", "input": input })))
}

/// Whether filming can help this project now: no clip in it (with `stills_do`, which also means
/// that the app can be a Mac app, no picture either), and the person neither said no nor still has the question.
pub(crate) fn can_film(svc: &crate::AgentService, project_id: &str, stills_do: bool) -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    let dashboard = svc.dashboard_state();
    let settings = dashboard.settings();
    let never = |kind| settings.policy_for(kind) == kino_schema::ApprovalPolicy::Deny;
    if never(FILM_SITE) && (!stills_do || never(FILM_APP)) {
        return false;
    }
    if dashboard.filming_stopped(project_id) {
        return false;
    }
    let questions = dashboard.approvals(Some(project_id));
    let last = questions
        .iter()
        .filter(|asked| asked.films_by_itself())
        .max_by(|a, b| a.created_at.cmp(&b.created_at));
    if last.is_some_and(|asked| asked.status != "allowed") {
        return false;
    }
    if stills_do {
        return crate::order::product_picture(svc, project_id).is_none();
    }
    let video = |record: &MediaRecord| {
        (record.mime.as_deref()).is_some_and(|mime| mime.starts_with("video/"))
            && kino_store::media_allowed_in(record, project_id)
    };
    (svc.media().read_all_records()).is_ok_and(|media| !media.iter().any(video))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_nobody_filmed_is_filmed_and_other_videos_are_not() {
        let at = |url: &str| Some(Shown::At(url.to_string()));
        for (words, found) in [
            ("make a demo of localhost:3000", at("localhost:3000")),
            (
                "Trailer for http://localhost:5173/app. 20 s",
                at("http://localhost:5173/app"),
            ),
            ("an ad for my app, tidelist.app!", at("tidelist.app")),
            (
                "ad for our site https://tide.example.com/new, like https://youtu.be/abc",
                at("https://tide.example.com/new"),
            ),
            ("an ad for my app like example.com", Some(Shown::App)),
            ("a launch video for my new app", Some(Shown::App)),
            ("promo for our app, mail me@tide.com", Some(Shown::App)),
            ("a demo of my app from my screen recordings", None),
            ("an ad for my app, no footage, only type", None),
            ("demo of localhost:3000, I recorded it already", None),
            ("a skate edit like https://youtube.com/watch?v=1", None),
            ("explain how tides work", None),
        ] {
            assert_eq!(shown(words), found, "{words}");
        }
    }
}
