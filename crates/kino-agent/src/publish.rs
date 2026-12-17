//! What in a video is someone else's, read from the credit each imported file keeps: a port of
//! `classify`, `sourcesOf`, `renderCreditsFile` and `creditsText` in backend/publish.mjs.
//! No network and no decoding. Every render of one picture or video file writes the sources it
//! plays to a `.credits.json` beside it; a final video also gets a `.credits.txt` to paste.

use std::collections::{BTreeSet, HashMap};

use kino_anim::playback::media_playback_range;
use kino_render_gpu::ffmpeg_pipe::RenderCredit;
use kino_schema::{Document, LayerType};
use kino_store::media::MediaRecord;
use serde_json::Value;

/// A found sound this short is an effect, not a song.
const SOUND_SECONDS: f64 = 10.0;
/// Fonts kino carries, all free for video (SIL OFL).
const OPEN_FONTS: [&str; 6] = [
    "Inter",
    "Montserrat",
    "Noto Serif",
    "JetBrains Mono",
    "DM Mono",
    "Bricolage Grotesque",
];
const MAX_CREDITS: usize = 60;

/// The sources a render plays, each once, and the open fonts its text uses.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Sources {
    pub sources: Vec<RenderCredit>,
    pub fonts: Vec<String>,
}

fn text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn is_audio(item: &MediaRecord) -> bool {
    item.mime
        .as_deref()
        .is_some_and(|m| m.starts_with("audio/"))
}

fn duration_of(item: &MediaRecord) -> f64 {
    item.extra
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|d| d.is_finite())
        .unwrap_or(0.0)
}

fn src_of(item: &MediaRecord) -> String {
    item.src
        .clone()
        .unwrap_or_else(|| format!("/api/media/{}", item.id))
}

fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case(word))
}

/// One media record's kind and detail, from its stored credit. No credit: the person's own file.
pub fn classify(item: &MediaRecord) -> (&'static str, Option<&'static str>) {
    let Some(credit) = item.extra.get("credit").filter(|c| c.is_object()) else {
        return ("own", None);
    };
    let license = text(credit.get("license"));
    let lower = license.to_ascii_lowercase();
    let source = text(credit.get("source"));
    if lower.contains("made by kino") {
        return ("made", None);
    }
    if source == "kino edit kit" {
        return ("sfx", Some("edit kit"));
    }
    if source == "youtube" {
        let truthy = |key: &str| match credit.get(key) {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(Value::String(s)) => !s.is_empty(),
            Some(Value::Number(n)) => n.as_f64() != Some(0.0),
            Some(_) => true,
        };
        if is_audio(item) {
            let seconds = duration_of(item);
            if seconds > 0.0 && seconds <= SOUND_SECONDS {
                return ("sfx", Some("YouTube"));
            }
            let detail = if truthy("topic") {
                "label's Topic channel"
            } else if truthy("verified") {
                "verified channel"
            } else {
                "YouTube upload"
            };
            return ("song", Some(detail));
        }
        return if truthy("verified") {
            ("studio", Some("verified channel"))
        } else {
            ("fan", Some("YouTube upload"))
        };
    }
    if has_word(&lower, "cc0")
        || has_word(&lower, "pdm")
        || lower.contains("public domain")
        || lower.contains("zero")
    {
        return ("cc0", None);
    }
    if has_word(&lower, "by") || lower.contains("attribution") {
        let nc = has_word(&lower, "nc")
            || lower.contains("noncommercial")
            || lower.contains("non-commercial");
        return ("ccby", nc.then_some("non-commercial"));
    }
    if source == "kino library" {
        let sfx = text(credit.get("id")).starts_with("sfx:");
        return (if sfx { "cc0" } else { "other" }, None);
    }
    ("other", None)
}

fn tenths(seconds: f64) -> f64 {
    (seconds * 10.0).round() / 10.0
}

/// The sources the given scenes play (only inside `range`, from and to in seconds, for media
/// that runs in time), each once, plus the open fonts their text uses.
pub fn sources_of(
    doc: &Document,
    media: &[MediaRecord],
    scene_ids: &[&str],
    range: Option<(f64, f64)>,
) -> Sources {
    let mut uses: HashMap<String, f64> = HashMap::new();
    let mut fonts = BTreeSet::new();
    for scene in doc
        .scenes
        .iter()
        .filter(|s| scene_ids.contains(&s.id.as_str()))
    {
        for layer in &scene.layers {
            if layer.layer_type == LayerType::Text
                && OPEN_FONTS.contains(&layer.font_family.as_str())
            {
                fonts.insert(layer.font_family.clone());
            }
            let plays = matches!(
                layer.layer_type,
                LayerType::Audio | LayerType::Video | LayerType::Image
            );
            if !plays || layer.src.is_empty() {
                continue;
            }
            if let Some((from, to)) = range
                && layer.layer_type != LayerType::Image
            {
                match media_playback_range(layer, scene.duration) {
                    Some(p) if p.end > from && p.start < to => {}
                    _ => continue,
                }
            }
            let length = if layer.media_duration > 0.0 {
                layer.media_duration
            } else {
                scene.duration
            };
            *uses.entry(layer.src.clone()).or_default() += length;
        }
    }

    let mut sources = Vec::new();
    for item in media {
        let src = src_of(item);
        let Some(&used) = uses.get(&src) else {
            continue;
        };
        // A kino render imported here: the credits it carried.
        if let Some(list) = item
            .extra
            .get("renderCredits")
            .and_then(|r| r.get("sources"))
            .and_then(Value::as_array)
        {
            for entry in list {
                if let Ok(mut credit) = serde_json::from_value::<RenderCredit>(entry.clone()) {
                    let own = if credit.seconds > 0.0 {
                        credit.seconds
                    } else {
                        used
                    };
                    credit.seconds = tenths(used.min(own));
                    sources.push(credit);
                }
            }
        }
        let (kind, detail) = classify(item);
        if kind == "own" || kind == "made" {
            continue;
        }
        let credit = &item.extra["credit"];
        let title = Some(text(credit.get("title")))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| item.name.clone().unwrap_or_default().trim().to_string());
        let creator = Some(text(credit.get("creator")))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| text(credit.get("channel")));
        let page = Some(text(credit.get("page")))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| text(credit.get("url")));
        let own = duration_of(item);
        sources.push(RenderCredit {
            kind: kind.to_string(),
            detail: detail.map(str::to_string),
            title,
            creator,
            license: text(credit.get("license")),
            license_url: text(credit.get("licenseUrl")),
            page,
            seconds: tenths(used.min(if own > 0.0 { own } else { used })),
            audio: is_audio(item),
        });
    }
    Sources {
        sources: same_source_once(sources),
        fonts: fonts.into_iter().collect(),
    }
}

/// One credit per title, creator, license and link: a clip used twice is listed once, its
/// seconds added up.
fn same_source_once(sources: Vec<RenderCredit>) -> Vec<RenderCredit> {
    let mut once: Vec<RenderCredit> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for entry in sources {
        let key = (!entry.title.is_empty()).then(|| {
            let link = if entry.page.is_empty() {
                &entry.license_url
            } else {
                &entry.page
            };
            [&entry.title, &entry.creator, &entry.license, link]
                .map(|part| part.trim().to_lowercase())
                .join("|")
        });
        if let Some(&at) = key.as_ref().and_then(|k| by_key.get(k)) {
            once[at].seconds = tenths(once[at].seconds + entry.seconds);
            continue;
        }
        if let Some(key) = key {
            by_key.insert(key, once.len());
        }
        once.push(entry);
    }
    once
}

/// The ready-to-paste description block: every source with the attribution it needs.
pub fn credits_text(facts: &Sources) -> String {
    let link = |e: &RenderCredit| {
        if e.page.is_empty() {
            e.license_url.clone()
        } else {
            e.page.clone()
        }
    };
    let line = |label: &str, e: &RenderCredit| {
        if e.kind == "ccby" || e.kind == "other" {
            let creator = if e.creator.is_empty() {
                "unknown"
            } else {
                &e.creator
            };
            let license = if e.license.is_empty() {
                "license unknown"
            } else {
                &e.license
            };
            let url = if e.license_url.is_empty() {
                String::new()
            } else {
                format!(" ({})", e.license_url)
            };
            let page = if e.page.is_empty() {
                String::new()
            } else {
                format!(" {}", e.page)
            };
            return format!(
                "{label}: \"{}\" by {creator}, {license}{url}{page}",
                e.title
            );
        }
        let creator = if e.creator.is_empty() {
            "unknown channel"
        } else {
            &e.creator
        };
        let link = link(e);
        let link = if link.is_empty() {
            String::new()
        } else {
            format!(" {link}")
        };
        format!("{label}: \"{}\" ({creator}){link}", e.title)
    };
    fn of<'a>(
        facts: &'a Sources,
        kinds: &'static [&'static str],
    ) -> impl Iterator<Item = &'a RenderCredit> {
        facts
            .sources
            .iter()
            .filter(move |e| kinds.contains(&e.kind.as_str()))
    }
    let mut lines = Vec::new();
    lines.extend(of(facts, &["song"]).map(|e| line("Song", e)));
    lines.extend(of(facts, &["ccby", "other"]).map(|e| {
        let label = if !e.audio {
            "Clip"
        } else if e.seconds > SOUND_SECONDS {
            "Music"
        } else {
            "Sound"
        };
        line(label, e)
    }));
    lines.extend(of(facts, &["studio", "fan"]).map(|e| line("Clip", e)));
    let mut effects: Vec<&str> = Vec::new();
    for e in of(facts, &["sfx"]) {
        if !e.creator.is_empty() && !effects.contains(&e.creator.as_str()) {
            effects.push(&e.creator);
        }
    }
    if !effects.is_empty() {
        let more = if effects.len() > 8 {
            format!(" (+{} more)", effects.len() - 8)
        } else {
            String::new()
        };
        let shown = effects
            .iter()
            .take(8)
            .copied()
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("Sound effects: {shown}{more} (YouTube)"));
    }
    if !facts.fonts.is_empty() {
        lines.push(format!("Fonts: {} (SIL OFL)", facts.fonts.join(", ")));
    }
    if lines.is_empty() {
        return "No third-party sources.\n".to_string();
    }
    lines.truncate(MAX_CREDITS);
    format!("{}\n", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::{create_document, create_layer};
    use serde_json::json;

    fn record(id: &str, mime: &str, extra: Value) -> MediaRecord {
        serde_json::from_value(json!({ "id": id, "mime": mime, "name": format!("{id}.file") }))
            .map(|mut r: MediaRecord| {
                r.extra = serde_json::from_value(extra).unwrap();
                r
            })
            .unwrap()
    }

    #[test]
    fn found_files_are_credited_once_and_own_files_are_not() {
        let mut doc = create_document();
        let scene = &mut doc.scenes[0];
        scene.duration = 30.0;
        for (kind, src, seconds) in [
            (LayerType::Audio, "/api/media/song", 30.0),
            (LayerType::Image, "/api/media/photo", 4.0),
            (LayerType::Image, "/api/media/photo", 3.0),
            (LayerType::Video, "/api/media/mine", 5.0),
        ] {
            let mut layer = create_layer(kind);
            layer.src = src.to_string();
            layer.media_duration = seconds;
            scene.layers.push(layer);
        }
        let media = [
            record(
                "song",
                "audio/mpeg",
                json!({ "duration": 200.0, "credit": {
                "source": "youtube", "title": "Night Drive", "channel": "Some Band - Topic", "topic": true,
                "page": "https://example.com/v" } }),
            ),
            record(
                "photo",
                "image/jpeg",
                json!({ "credit": {
                "title": "Pier", "creator": "A. Person", "license": "CC BY 4.0",
                "licenseUrl": "https://creativecommons.org/licenses/by/4.0/" } }),
            ),
            record("mine", "video/mp4", json!({})),
        ];
        let facts = sources_of(&doc, &media, &[doc.scenes[0].id.as_str()], None);
        let kinds: Vec<_> = facts
            .sources
            .iter()
            .map(|s| (s.kind.as_str(), s.seconds))
            .collect();
        assert_eq!(kinds, [("song", 30.0), ("ccby", 7.0)]);
        assert_eq!(
            credits_text(&facts),
            "Song: \"Night Drive\" (Some Band - Topic) https://example.com/v\n\
             Clip: \"Pier\" by A. Person, CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/)\n"
        );
        // A stretch with no sound in it credits only the pictures.
        let mut quiet = doc.clone();
        quiet.scenes[0].layers[0].media_start = 20.0;
        let stretch = sources_of(
            &quiet,
            &media,
            &[quiet.scenes[0].id.as_str()],
            Some((0.0, 5.0)),
        );
        assert_eq!(stretch.sources.len(), 1);
    }
}
