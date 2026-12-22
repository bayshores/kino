//! `library {topic:"sounds"}` and `library {topic:"music"}`: the built-in effects and tracks, one
//! short line each with the id `project import` and `place_sounds` take.

use kino_ml::catalogs::{MusicTrackEntry, SoundEffectEntry};
use serde_json::{Value, json};

use crate::AgentService;
use crate::types::{AgentError, CallerContext, ToolResponse};

const MUSIC_PER_PAGE: usize = 12;
const SOUNDS_PER_PAGE: usize = 40;

/// Words people use for a mood or an energy, and the catalog's own word for it.
const SAME_MOOD: [(&str, &str); 12] = [
    ("energetic", "high"),
    ("intense", "high"),
    ("fast", "high"),
    ("upbeat", "uplifting"),
    ("happy", "uplifting"),
    ("chill", "calm"),
    ("relaxed", "calm"),
    ("slow", "low"),
    ("fun", "playful"),
    ("funky", "groovy"),
    ("cinematic", "epic"),
    ("suspense", "tense"),
];

fn page_of(input: &Value) -> usize {
    input
        .get("page")
        .and_then(Value::as_u64)
        .map_or(1, |p| p.max(1) as usize)
}

/// The rows of one page, and the call for the next one.
fn paged<T: Clone>(
    rows: &[T],
    page: usize,
    size: usize,
    topic: &str,
    search: &str,
) -> (Vec<T>, String) {
    let shown: Vec<T> = rows
        .iter()
        .skip((page - 1).saturating_mul(size))
        .take(size)
        .cloned()
        .collect();
    let more = if page.saturating_mul(size) < rows.len() {
        let words = if search.is_empty() {
            String::new()
        } else {
            format!(", search:{}", json!(search))
        };
        format!(
            "\nMore: library {{topic:\"{topic}\"{words}, page:{}}}",
            page + 1
        )
    } else {
        String::new()
    };
    (shown, more)
}

/// `110-130`, `128` or `128bpm` as a BPM range (a single number is 6 BPM wide on each side).
fn bpm_range(word: &str) -> Option<(f64, f64)> {
    let word = word.trim_end_matches("bpm");
    if let Some((low, high)) = word.split_once('-') {
        return Some((
            low.parse().ok()?,
            high.trim_end_matches("bpm").parse().ok()?,
        ));
    }
    let bpm: f64 = word.parse().ok()?;
    Some((bpm - 6.0, bpm + 6.0))
}

/// The tracks for some search words, those matching the most words first, and whether they match
/// every word.
pub(crate) fn find_music<'a>(
    music: &'a [MusicTrackEntry],
    search: &str,
) -> (Vec<&'a MusicTrackEntry>, bool) {
    let mut range = None;
    let mut asked: Vec<String> = Vec::new();
    for word in search
        .to_lowercase()
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty() && !["bpm", "energy", "mood", "music", "song"].contains(w))
    {
        match bpm_range(word) {
            Some(found) => range = Some(found),
            None => asked.push(word.to_string()),
        }
    }
    let score = |track: &MusicTrackEntry| {
        let own = format!(
            "{} {} {} {} {}",
            track.title,
            track.moods.join(" "),
            track.energy,
            track.genre,
            track.instruments.as_deref().unwrap_or_default()
        )
        .to_lowercase();
        asked
            .iter()
            .filter(|word| {
                own.contains(word.as_str())
                    || SAME_MOOD
                        .iter()
                        .any(|(said, kept)| said == word && own.contains(kept))
            })
            .count()
    };
    let mut found: Vec<(&MusicTrackEntry, usize)> = music
        .iter()
        .filter(|t| range.is_none_or(|(low, high)| t.bpm >= low && t.bpm <= high))
        .map(|t| (t, score(t)))
        .filter(|(_, hits)| asked.is_empty() || *hits > 0)
        .collect();
    found.sort_by_key(|(_, hits)| std::cmp::Reverse(*hits));
    let whole = found.first().is_none_or(|(_, hits)| *hits == asked.len());
    if whole {
        found.retain(|(_, hits)| *hits == asked.len());
    }
    (found.into_iter().map(|(t, _)| t).collect(), whole)
}

fn clock(seconds: f64) -> String {
    let whole = seconds.round().max(0.0) as u64;
    format!("{}:{:02}", whole / 60, whole % 60)
}

pub(crate) fn track_line(track: &MusicTrackEntry) -> String {
    let drop = track
        .drop
        .map_or("no drop".to_string(), |at| format!("drop at {at:.1}s"));
    format!(
        "music:{} '{}' {} · {} · {:.0} BPM · {} · {} · {drop}",
        track.id,
        track.title,
        track.moods.join(", "),
        track.energy,
        track.bpm,
        clock(track.seconds),
        track.genre,
    )
}

pub(crate) fn sound_line(sound: &SoundEffectEntry) -> String {
    format!("sfx:{} {:.1}s", sound.id, sound.seconds)
}

/// The takes of one sound (`swish-1`, `swish-2`, ...) as one line: their ids, lengths and words.
fn sound_lines(sounds: &[SoundEffectEntry]) -> Vec<String> {
    struct Takes<'a> {
        name: &'a str,
        words: &'a str,
        numbers: Vec<u32>,
        shortest: f64,
        longest: f64,
    }
    let mut groups: Vec<Takes<'_>> = Vec::new();
    for sound in sounds {
        let (name, number) = match sound.id.rsplit_once('-') {
            Some((name, number)) if number.parse::<u32>().is_ok() => (name, number.parse().ok()),
            _ => (sound.id.as_str(), None),
        };
        let same = groups.iter_mut().find(|g| {
            g.name == name && g.words == sound.words && number.is_some() && !g.numbers.is_empty()
        });
        if let Some(group) = same {
            group.numbers.extend(number);
            group.shortest = group.shortest.min(sound.seconds);
            group.longest = group.longest.max(sound.seconds);
        } else {
            groups.push(Takes {
                name,
                words: &sound.words,
                numbers: number.into_iter().collect(),
                shortest: sound.seconds,
                longest: sound.seconds,
            });
        }
    }
    groups
        .into_iter()
        .map(|mut group| {
            group.numbers.sort_unstable();
            let ids = match group.numbers.as_slice() {
                [] => group.name.to_string(),
                [one] => format!("{}-{one}", group.name),
                [first, .., last] if (last - first) as usize + 1 == group.numbers.len() => {
                    format!("{0}-{first} to {0}-{last}", group.name)
                }
                many => {
                    let list: Vec<String> = many.iter().map(u32::to_string).collect();
                    format!("{}-{}", group.name, list.join("/"))
                }
            };
            let (short, long) = (
                format!("{:.1}", group.shortest),
                format!("{:.1}", group.longest),
            );
            let length = if short == long {
                format!("{short}s")
            } else {
                format!("{short}-{long}s")
            };
            format!("sfx:{ids} {length}: {}", group.words)
        })
        .collect()
}

pub(crate) fn topic_music(
    svc: &AgentService,
    input: &Value,
    search: &str,
    lanes: &[(&str, &str)],
) -> Result<ToolResponse, AgentError> {
    let catalog = crate::sound_library::load_catalog(svc)
        .ok_or_else(|| AgentError::Internal(crate::sound_library::NO_LIBRARY.to_string()))?;
    let (found, whole) = find_music(&catalog.music, search);
    let (shown, more) = paged(&found, page_of(input), MUSIC_PER_PAGE, "music", search);
    let tracks: Vec<Value> = shown
        .iter()
        .map(|m| {
            json!({ "id": m.id, "title": m.title, "genre": m.genre, "bpm": m.bpm,
                "energy": m.energy, "seconds": m.seconds, "moods": m.moods, "drop": m.drop,
                "license": m.license })
        })
        .collect();
    let head = if found.is_empty() {
        format!(
            "No built-in track for {}. Moods: uplifting, bright, playful, calm, warm, groovy, driving, tense, dark, mysterious, epic, sad, ambient; energy: low, medium, high; or a bpm (110-130). All of them: library {{topic:\"music\"}}.",
            json!(search)
        )
    } else {
        format!(
            "{} music track(s){}. Import one: project {{action:\"import\", file:\"music:<id>\"}}",
            found.len(),
            if whole {
                ""
            } else {
                ", none with every word, best match first"
            }
        )
    };
    let lines: Vec<String> = std::iter::once(head)
        .chain(shown.iter().map(|t| track_line(t)))
        .collect();
    let lanes: Vec<Value> = lanes
        .iter()
        .map(|(id, text)| json!({ "id": id, "description": text }))
        .collect();
    Ok(ToolResponse::ok(
        json!({ "topic": "music", "tracks": tracks, "total": found.len(), "lanes": lanes }),
        format!("{}{more}", lines.join("\n")),
    ))
}

pub(crate) fn topic_sounds(
    svc: &AgentService,
    input: &Value,
    search: &str,
) -> Result<ToolResponse, AgentError> {
    let catalog = crate::sound_library::load_catalog(svc)
        .ok_or_else(|| AgentError::Internal(crate::sound_library::NO_LIBRARY.to_string()))?;
    let (found, exact) = crate::place_sounds::library_sounds(catalog, search);
    let (shown, more) = paged(
        &sound_lines(&found),
        page_of(input),
        SOUNDS_PER_PAGE,
        "sounds",
        search,
    );
    let items: Vec<Value> = found
        .iter()
        .map(|s| json!({ "id": s.id, "words": s.words, "seconds": s.seconds, "lufs": s.lufs }))
        .collect();
    let mut lines = vec![if exact {
        format!(
            "{} sound effect(s). Place one: edit {{ops:[{{op:\"place_sounds\", at:[{{at:<seconds>, sound:\"sfx:<id>\"}}]}}]}}",
            found.len()
        )
    } else {
        format!(
            "No built-in sound for {}; the nearest kinds are below. A real recording: library {{topic:\"inspire\", search:{}, kind:\"sounds\"}}",
            json!(search),
            json!(search)
        )
    }];
    lines.extend(shown);
    Ok(ToolResponse::ok(
        json!({ "topic": "sfx", "sounds": items, "total": found.len() }),
        format!("{}{more}", lines.join("\n")),
    ))
}

/// `library {topic:"sounds", actions:true}`: the scene's visible actions, by the ids place_sounds
/// takes.
pub(crate) async fn topic_actions(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let id = crate::service::resolve_call_project(svc, input, caller).ok_or_else(|| {
        AgentError::InvalidInput("Open a project first: status lists them.".into())
    })?;
    let entry = svc
        .store()
        .get_project_readonly(&id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{id}\" not found.")))?;
    let wanted = input.get("scene").and_then(Value::as_str);
    let scene = entry
        .document
        .scenes
        .iter()
        .filter(|s| !s.is_component)
        .find(|s| wanted.is_none_or(|w| s.id == w || s.name == w))
        .ok_or_else(|| AgentError::NotFound("That scene was not found.".into()))?;
    let actions = crate::place_sounds::scene_sound_actions(svc, &entry.document, scene);
    let items: Vec<Value> = actions
        .iter()
        .map(|a| json!({ "id": a.id, "at": a.at, "kind": a.kind }))
        .collect();
    let text = if actions.is_empty() {
        "No visible action found here. Give a time: edit {ops:[{op:\"place_sounds\", at:[{at:<seconds>, what:\"<the sound>\"}]}]}".to_string()
    } else {
        let list: Vec<String> = actions
            .iter()
            .map(|a| format!("{} {}s {}", a.id, a.at, a.kind))
            .collect();
        format!(
            "{} visible action(s): {}. Sound them: edit {{ops:[{{op:\"place_sounds\", at:[\"{}\"]}}]}}",
            actions.len(),
            list.join(", "),
            actions[0].id
        )
    };
    Ok(ToolResponse::ok(
        json!({ "topic": "sfx", "actions": items }),
        text,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, moods: &[&str], energy: &str, bpm: f64) -> MusicTrackEntry {
        serde_json::from_value(
            json!({ "id": id, "title": id, "moods": moods, "energy": energy,
            "bpm": bpm, "genre": "electronic", "seconds": 151.0, "lufs": -14.0, "peak": -1.0,
            "url": "", "sha256": "", "bytes": 1, "page": "", "license": "CC BY", "credit": "" }),
        )
        .expect("track")
    }

    #[test]
    fn the_takes_of_one_sound_share_a_line() {
        let sound = |id: &str, seconds: f64| -> SoundEffectEntry {
            serde_json::from_value(json!({ "id": id, "words": "swish fast", "seconds": seconds,
                "lufs": -70.0, "peak": -3.0, "source": "x" }))
            .expect("sound")
        };
        let list = [
            sound("swish-2", 0.1),
            sound("swish-1", 0.24),
            sound("door-slam", 1.0),
            sound("tap-1", 0.1),
            sound("tap-4", 0.1),
        ];
        assert_eq!(
            sound_lines(&list),
            [
                "sfx:swish-1 to swish-2 0.1-0.2s: swish fast",
                "sfx:door-slam 1.0s: swish fast",
                "sfx:tap-1/4 0.1s: swish fast"
            ]
        );
    }

    #[test]
    fn music_search_words_match_mood_energy_and_bpm() {
        let music = [
            track("a", &["calm"], "low", 80.0),
            track("b", &["driving", "dark"], "high", 128.0),
            track("c", &["driving"], "medium", 100.0),
        ];
        let ids = |search: &str| {
            let (found, whole) = find_music(&music, search);
            (
                found.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
                whole,
            )
        };
        assert_eq!(ids(""), (vec!["a", "b", "c"], true));
        assert_eq!(ids("driving high"), (vec!["b"], true));
        assert_eq!(ids("driving 90-110 bpm"), (vec!["c"], true));
        assert_eq!(ids("energetic"), (vec!["b"], true));
        assert_eq!(ids("driving sitar"), (vec!["b", "c"], false));
        assert_eq!(
            track_line(&music[1]),
            "music:b 'b' driving, dark · high · 128 BPM · 2:31 · electronic · no drop"
        );
        let (page, more) = paged(&[1, 2, 3], 1, 2, "music", "dark");
        assert_eq!(page, [1, 2]);
        assert_eq!(
            more,
            "\nMore: library {topic:\"music\", search:\"dark\", page:2}"
        );
    }
}
