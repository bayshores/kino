//! The one question a person reads when an agent needs their permission: "Export the final video?
//! It is 26 seconds long." The panel, the stage and the Mac notification all show this text.
//!
//! The words come from the facts the engine saved with the question (`ApprovalRecord::spec`). A
//! question saved without them shows its summary, so nothing here is ever guessed.

use kino_schema::ALWAYS_ASK_KINDS;
use kino_store::ApprovalRecord;
use serde_json::Value;

use crate::state::FilmAsk;
use crate::whats_new::day_label;

/// Longest name of a file, scene, video or folder inside a question.
const NAME_LIMIT: usize = 40;
/// How many names a question lists before it counts the rest.
const NAMES_SHOWN: usize = 3;

/// What the approval asks, in words for a person who knows nothing about revisions or frames.
pub(crate) fn approval_question(approval: &ApprovalRecord) -> String {
    let facts = approval.spec.as_ref().unwrap_or(&Value::Null);
    let kinds = approval.all_kinds();
    let kinds: Vec<&str> = kinds.iter().map(String::as_str).collect();
    plain_question(&kinds, facts).unwrap_or_else(|| {
        // Saved by an older kino, or a kind this app does not know.
        match approval.summary.trim() {
            "" => format!("Approve {}?", approval.verb),
            // The engine already asked it as a question ("Export "Reel" anyway? ...").
            question if question.contains('?') => question.to_string(),
            summary => format!("Allow {summary}?"),
        }
    })
}

/// Whether the question offers "Always allow": not when kino always asks about one of its kinds, or
/// wants to click in one of the person's apps.
pub(crate) fn may_always_allow(approval: &ApprovalRecord) -> bool {
    let kinds = approval.all_kinds();
    let drives = (approval.spec.as_ref()).is_some_and(|facts| facts["drive"] == true);
    !drives && !(kinds.iter()).any(|kind| ALWAYS_ASK_KINDS.contains(&kind.as_str()))
}

/// What the filming screen shows beside a question to film a page or an app. `None` for another
/// question, or when it was saved without the clips.
pub(crate) fn film_ask(approval: &ApprovalRecord) -> Option<FilmAsk> {
    let facts = approval.spec.as_ref()?;
    let text = |key: &str| Some(facts[key].as_str()?.trim().to_string());
    let clips = facts["clips"].as_array()?;
    Some(FilmAsk {
        place: text("site").or_else(|| text("app"))?,
        instead: text("instead"),
        clips: (clips.iter())
            .filter_map(|name| Some(name.as_str()?.to_string()))
            .collect(),
    })
}

/// `None` when a fact the question names is missing.
fn plain_question(kinds: &[&str], facts: &Value) -> Option<String> {
    let text = |key: &str| facts[key].as_str().filter(|text| !text.trim().is_empty());
    let yes = |key: &str| facts[key].as_bool().unwrap_or(false);
    match kinds {
        ["final-render"] => Some(format!(
            "Export {}? It is {} long.",
            what_is_exported(yes("part")),
            duration_words(facts["seconds"].as_f64()?)
        )),
        ["final-render", "overwrite-export"] | ["overwrite-export", "final-render"] => {
            Some(format!(
                "Export {} and replace {}? It is {} long.",
                what_is_exported(yes("part")),
                short(text("replacedFile")?),
                duration_words(facts["seconds"].as_f64()?)
            ))
        }
        ["overwrite-export"] => Some(format!(
            "Replace {} with the new export?",
            short(text("replacedFile")?)
        )),
        ["delete-scene"] => {
            let names = name_list(&facts["sceneNames"])?;
            Some(match names.as_slice() {
                [one] => format!("Delete the scene {one}?"),
                many => format!("Delete {}?", counted("scenes", many)),
            })
        }
        ["delete-project"] => delete_project_question(facts),
        ["share-link"] => {
            let may = match text("role")? {
                "view" => "watch",
                "comment" => "comment on",
                _ => return None,
            };
            Some(format!("Make a link anyone can use to {may} this video?"))
        }
        ["large-import"] => {
            // A web address or a path: its last part is the file.
            let file = text("importedFile")?.trim_end_matches('/');
            let file = file.rsplit('/').next().unwrap_or(file);
            Some(format!(
                "Import {}? It is {}.",
                short(file),
                size_words(facts["megabytes"].as_f64()?)
            ))
        }
        ["crew-budget"] => Some("Let your agent bring in extra agents?".to_string()),
        ["film-app"] if yes("drive") => drive_question(facts),
        ["film-app"] => film_app_question(facts),
        ["film-site"] => Some(format!("Film {} for this video?", short(text("site")?))),
        ["film-risky"] => {
            let press = format!(
                "Press {} on {}?",
                short(text("pressing")?),
                short(text("site")?)
            );
            Some(match text("window") {
                Some(title) => format!("{press} It is in the window “{}”.", short(title)),
                None => press,
            })
        }
        _ => None,
    }
}

/// Whether this is a folder where people look for their apps.
fn folder_for_apps(folder: &str) -> bool {
    let home = (folder.strip_prefix("/Users/")).and_then(|rest| rest.split_once('/'));
    let inside = |usual: &str| {
        (folder.strip_prefix(usual)).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    inside("/Applications")
        || inside("/System/Applications")
        || home.is_some_and(|(_, rest)| rest == "Applications")
}

/// "Open Harbor 2.3 and film it for this video?" It says which copy that is when this Mac has more
/// of them, or when it is not where apps usually are.
fn drive_question(facts: &Value) -> Option<String> {
    let text = |key: &str| facts[key].as_str().filter(|text| !text.trim().is_empty());
    let app = short(text("app")?);
    let mut question = if facts["running"].as_bool()? {
        format!("Click and type in your open {app} and film it?")
    } else {
        let version = text("version").map(|version| format!(" {}", short(version)));
        format!(
            "Open {app}{} and film it for this video?",
            version.unwrap_or_default()
        )
    };
    if let Some(own) = text("ownName") {
        question.push_str(&format!(" It calls itself {}.", short(own)));
    }
    let folder = text("path")?.rsplit_once('/')?.0;
    if !facts["others"].as_array()?.is_empty() || !folder_for_apps(folder) {
        question.push_str(&format!(" It is the copy in {}", short(folder)));
        if let Some((year, _)) = text("modified").and_then(|day| day.split_once('-')) {
            let day = facts["modified"].as_str()?.get(..10)?;
            question.push_str(&format!(" from {}, {year}", day_label(day)));
        }
        question.push('.');
    }
    if facts["commands"] == true {
        question.push_str(" What is typed there can run commands on this Mac.");
    }
    Some(question)
}

/// "Record the Notes window and your microphone for this video?"
fn film_app_question(facts: &Value) -> Option<String> {
    // With several screens the question says which one.
    let screen = match facts["screen"].as_str() {
        Some("main") => "main screen",
        Some("other") => "other screen",
        _ => "screen",
    };
    let picture = match facts["filmed"].as_str()? {
        "window" => {
            let app = facts["appName"].as_str().filter(|a| !a.trim().is_empty())?;
            format!("the {} window", short(app))
        }
        "display" => format!("your whole {screen}"),
        "area" => format!("part of your {screen}"),
        _ => return None,
    };
    let mut parts = vec![picture];
    for (key, words) in [
        ("mic", "your microphone"),
        ("sound", "the computer's sound"),
    ] {
        if facts[key].as_bool()? {
            parts.push(words.to_string());
        }
    }
    let last = parts.pop()?;
    let what = if parts.is_empty() {
        last
    } else {
        format!("{} and {last}", parts.join(", "))
    };
    Some(format!("Record {what} for this video?"))
}

fn delete_project_question(facts: &Value) -> Option<String> {
    let forever = facts["forever"].as_bool()?;
    if let Some(folder) = facts["folder"].as_str() {
        let count = facts["videoNames"].as_array()?.len();
        let videos = match count {
            0 => return Some(format!("Delete the folder {}?", short(folder))),
            1 => "its 1 video".to_string(),
            _ => format!("its {count} videos"),
        };
        return Some(format!(
            "Delete the folder {} and move {videos} to Trash?",
            short(folder)
        ));
    }
    let names = name_list(&facts["videoNames"])?;
    let what = match names.as_slice() {
        [one] => format!("the video {one}"),
        many => counted("videos", many),
    };
    Some(if forever {
        format!("Delete {what} forever? This cannot be undone.")
    } else {
        format!("Move {what} to Trash?")
    })
}

fn what_is_exported(part: bool) -> &'static str {
    if part {
        "part of the video"
    } else {
        "the final video"
    }
}

/// The names in a list of texts; `None` when it is missing or empty.
fn name_list(value: &Value) -> Option<Vec<String>> {
    let names: Vec<String> = (value.as_array()?.iter())
        .map(|name| name.as_str().map(short))
        .collect::<Option<_>>()?;
    (!names.is_empty()).then_some(names)
}

/// "the scenes A, B and C", or "5 scenes: A, B, C and 2 more".
fn counted(things: &str, names: &[String]) -> String {
    if names.len() > NAMES_SHOWN {
        let (shown, rest) = names.split_at(NAMES_SHOWN);
        return format!(
            "{} {things}: {} and {} more",
            names.len(),
            shown.join(", "),
            rest.len()
        );
    }
    match names.split_last() {
        Some((last, [])) => format!("the {things} {last}"),
        Some((last, first)) => format!("the {things} {} and {last}", first.join(", ")),
        None => things.to_string(),
    }
}

/// "26 seconds", "1 minute", "1 minute 30 seconds", "1 hour 5 minutes".
fn duration_words(seconds: f64) -> String {
    let count = |n: u64, one: &str| {
        let s = if n == 1 { "" } else { "s" };
        format!("{n} {one}{s}")
    };
    if seconds < 1.0 {
        return "less than a second".to_string();
    }
    let all = seconds.round() as u64;
    let (hours, minutes, secs) = (all / 3600, all / 60 % 60, all % 60);
    let (big, small) = if hours > 0 {
        (count(hours, "hour"), (minutes, "minute"))
    } else if minutes > 0 {
        (count(minutes, "minute"), (secs, "second"))
    } else {
        return count(secs, "second");
    };
    match small {
        (0, _) => big,
        (n, unit) => format!("{big} {}", count(n, unit)),
    }
}

/// "812 MB" or "1.5 GB".
fn size_words(megabytes: f64) -> String {
    if megabytes < 1024.0 {
        return format!("{megabytes:.0} MB");
    }
    let gigabytes = format!("{:.1}", megabytes / 1024.0);
    format!("{} GB", gigabytes.trim_end_matches(".0"))
}

/// A name on one line, cut in the middle when it is long: the end of a file name says its type.
fn short(name: &str) -> String {
    let name: Vec<char> = name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    if name.len() <= NAME_LIMIT {
        return name.into_iter().collect();
    }
    let (start, end) = (NAME_LIMIT - 13, name.len() - 12);
    let (start, end): (String, String) =
        (name[..start].iter().collect(), name[end..].iter().collect());
    format!("{}\u{2026}{}", start.trim_end(), end.trim_start())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn asked(kinds: &[&str], spec: Value) -> String {
        approval_question(&saved(kinds, spec))
    }

    fn saved(kinds: &[&str], spec: Value) -> ApprovalRecord {
        serde_json::from_value(json!({
            "id": "Q1", "kind": kinds[0], "kinds": kinds, "projectId": "p1", "verb": "render",
            "match": "", "client": null, "agent": null,
            "summary": "overwriting /out/reel.mp4 with rev 3", "status": "pending",
            "spec": spec, "createdAt": "", "answeredAt": null, "result": null,
        }))
        .expect("a saved approval")
    }

    #[test]
    fn each_permission_is_one_plain_question() {
        let render = json!({ "seconds": 26.2, "frames": 786, "fps": 30, "part": false });
        let final_render = |spec| asked(&["final-render"], spec);
        assert_eq!(
            final_render(render.clone()),
            "Export the final video? It is 26 seconds long."
        );
        assert_eq!(
            final_render(json!({ "seconds": 90.0, "part": true })),
            "Export part of the video? It is 1 minute 30 seconds long."
        );
        let mut both = render;
        both["replacedFile"] = json!("reel.mp4");
        assert_eq!(
            asked(&["final-render", "overwrite-export"], both.clone()),
            "Export the final video and replace reel.mp4? It is 26 seconds long."
        );
        assert_eq!(
            asked(&["overwrite-export"], both),
            "Replace reel.mp4 with the new export?"
        );

        let scenes = |names: &[&str]| asked(&["delete-scene"], json!({ "sceneNames": names }));
        assert_eq!(scenes(&["Intro"]), "Delete the scene Intro?");
        assert_eq!(scenes(&["A", "B", "C"]), "Delete the scenes A, B and C?");
        assert_eq!(
            scenes(&["A", "B", "C", "D", "E"]),
            "Delete 5 scenes: A, B, C and 2 more?"
        );

        let videos = |spec| asked(&["delete-project"], spec);
        assert_eq!(
            videos(json!({ "videoNames": ["Reel"], "forever": false })),
            "Move the video Reel to Trash?"
        );
        assert_eq!(
            videos(json!({ "videoNames": ["Reel"], "forever": true })),
            "Delete the video Reel forever? This cannot be undone."
        );
        let folder = json!({ "videoNames": ["A", "B"], "forever": false, "folder": "Ads" });
        assert_eq!(
            videos(folder),
            "Delete the folder Ads and move its 2 videos to Trash?"
        );

        for (role, may) in [("view", "watch"), ("comment", "comment on")] {
            assert_eq!(
                asked(&["share-link"], json!({ "role": role })),
                format!("Make a link anyone can use to {may} this video?")
            );
        }
        let clip = |mb: f64| json!({ "importedFile": "/Movies/clip.mov", "megabytes": mb });
        assert_eq!(
            asked(&["large-import"], clip(812.0)),
            "Import clip.mov? It is 812 MB."
        );
        assert_eq!(
            asked(&["large-import"], clip(1536.0)),
            "Import clip.mov? It is 1.5 GB."
        );
        assert_eq!(
            asked(&["crew-budget"], Value::Null),
            "Let your agent bring in extra agents?"
        );

        for (filmed, mic, sound, what) in [
            ("window", false, false, "the Notes window"),
            (
                "window",
                true,
                false,
                "the Notes window and your microphone",
            ),
            ("display", false, false, "your whole main screen"),
            (
                "area",
                true,
                true,
                "part of your main screen, your microphone and the computer's sound",
            ),
        ] {
            let facts = json!({ "filmed": filmed, "appName": "Notes", "screen": "main",
                "mic": mic, "sound": sound });
            assert_eq!(
                asked(&["film-app"], facts),
                format!("Record {what} for this video?")
            );
        }
        assert_eq!(
            asked(&["film-site"], json!({ "site": "localhost:3000" })),
            "Film localhost:3000 for this video?"
        );
        // The stage shows the same facts, when the question is to film clips.
        let site = json!({ "site": "a.dev", "clips": ["Home", "Prices"], "instead": "b.dev" });
        let ask = film_ask(&saved(&["film-site"], site)).expect("a question to film clips");
        assert_eq!(
            (ask.place.as_str(), ask.instead.as_deref()),
            ("a.dev", Some("b.dev"))
        );
        assert_eq!(ask.clips, ["Home", "Prices"]);
        let records = json!({ "filmed": "window", "app": "Notes" });
        assert_eq!(film_ask(&saved(&["film-app"], records)), None);
        let drive = |more: Value| {
            let mut facts = json!({ "drive": true, "app": "Harbor", "version": "2.3",
                "modified": "2026-12-20T10:11:12+01:00", "path": "/Applications/Harbor.app",
                "others": [], "running": false });
            facts
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            asked(&["film-app"], facts)
        };
        assert_eq!(
            drive(json!({})),
            "Open Harbor 2.3 and film it for this video?"
        );
        assert_eq!(
            drive(json!({ "running": true })),
            "Click and type in your open Harbor and film it?"
        );
        let others = json!([{ "path": "/Old/Harbor.app", "version": "2.2" }]);
        assert_eq!(
            drive(json!({ "version": "", "others": others })),
            "Open Harbor and film it for this video? It is the copy in /Applications from December 20, 2026."
        );
        // Alone on this Mac, a copy outside the folders for apps still says where it is.
        assert_eq!(
            drive(json!({ "path": "/Volumes/Harbor/Harbor.app", "ownName": "Pier" })),
            "Open Harbor 2.3 and film it for this video? It calls itself Pier. It is the copy in /Volumes/Harbor from December 20, 2026."
        );
        assert_eq!(
            drive(json!({ "running": true, "commands": true })),
            "Click and type in your open Harbor and film it? What is typed there can run commands on this Mac."
        );
        assert!(!may_always_allow(&saved(
            &["film-app"],
            json!({ "drive": true })
        )));
        assert!(may_always_allow(&saved(&["film-app"], json!({}))));
        assert_eq!(
            asked(
                &["film-risky"],
                json!({ "pressing": "Delete account", "site": "localhost:3000" })
            ),
            "Press Delete account on localhost:3000?"
        );
        assert_eq!(
            asked(
                &["film-risky"],
                json!({ "pressing": "Send", "site": "Mail", "window": "To Sam" })
            ),
            "Press Send on Mail? It is in the window \u{201c}To Sam\u{201d}."
        );
    }

    #[test]
    fn a_question_without_its_facts_shows_its_summary() {
        let old = "Allow overwriting /out/reel.mp4 with rev 3?";
        for kind in [
            "final-render",
            "overwrite-export",
            "delete-scene",
            "delete-project",
            "share-link",
            "large-import",
            "film-site",
            "film-app",
            "film-risky",
            "a-new-kind",
        ] {
            assert_eq!(asked(&[kind], Value::Null), old, "{kind}");
        }
        assert_eq!(asked(&["share-link"], json!({ "role": "owner" })), old);
        // A long name keeps the end that says what file it is.
        let long = format!("{}.mp4", "x".repeat(90));
        let cut = asked(&["overwrite-export"], json!({ "replacedFile": long }));
        assert!(
            cut.contains("\u{2026}") && cut.contains("xx.mp4 with"),
            "{cut}"
        );
        assert!(cut.chars().count() < 80, "{cut}");
    }
}
