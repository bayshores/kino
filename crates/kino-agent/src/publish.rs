//! Third-party media credit classification and `.credits.json`/`.credits.txt` generation.
//! No network and no decoding. Every render of one picture or video file writes the sources it
//! plays to a `.credits.json` beside it; a final video also gets a `.credits.txt` to paste.

use std::collections::{BTreeSet, HashMap};

use kino_anim::{playback::media_playback_range, runs_on};
use kino_render_gpu::ffmpeg_pipe::RenderCredit;
use kino_schema::{Animation, Document, Layer, LayerType};
use kino_store::media::MediaRecord;
use serde_json::Value;

/// A found sound this short is an effect, not a song.
const SOUND_SECONDS: f64 = 10.0;
/// What a file the person or their agent made says for its license: it needs no credit.
pub(crate) const OWN_WORK: &str = "own work";
/// Fonts kino carries, all free for video (SIL OFL).
const OPEN_FONTS: [&str; 6] = [
    "Inter",
    "Montserrat",
    "Noto Serif",
    "JetBrains Mono",
    "DM Mono",
    "Plus Jakarta Sans",
];
const MAX_CREDITS: usize = 60;

/// The sources a render plays, each once, and the fonts its text uses.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Sources {
    pub sources: Vec<RenderCredit>,
    /// The open fonts: kino's own and the catalog's (SIL OFL).
    pub fonts: Vec<String>,
    /// Every other font with its license, "Roboto (Apache-2.0)" or "Brand Sans (license not known)".
    pub other_fonts: Vec<String>,
    /// The media src each source plays from, at the same index as `sources`.
    pub srcs: Vec<String>,
    /// Played files from outside with no recorded credit, as (id, name): whose they are and their
    /// license are not known.
    pub unknown: Vec<(String, String)>,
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

/// The library file a copy was made from.
pub(crate) fn source_file(item: &MediaRecord) -> Option<String> {
    let from = item.extra.get(crate::media_import::MADE_FROM)?;
    from.as_str().map(str::to_string)
}

/// The record that knows who made `item`: a copy kino made of another file (a cut-out, a steadied
/// clip, a voice out of its sound) is that file's.
fn credited_record<'a>(item: &'a MediaRecord, media: &'a [MediaRecord]) -> &'a MediaRecord {
    let mut at = item;
    // A cut-out of a steadied clip is two steps. The limit only guards against a loop.
    for _ in 0..8 {
        if at.extra.contains_key("credit") {
            break;
        }
        let Some(from) = source_file(at) else { break };
        let Some(source) = media.iter().find(|other| other.id == from) else {
            break;
        };
        at = source;
    }
    at
}

/// True for the person's own recording: kino's screen recorder made it, or the file names the
/// camera or phone it was filmed with.
fn is_recording(item: &MediaRecord) -> bool {
    ["recording", "camera"]
        .iter()
        .any(|key| item.extra.get(*key).is_some_and(|value| !value.is_null()))
}

/// "No credit: ...": what a final render's answer says about the files in it that came from
/// outside and name no maker. Files kino made, own work and own recordings are not listed.
pub(crate) fn no_credit_line(files: &[(String, String)]) -> Option<String> {
    files.first()?;
    let shown: Vec<String> = (files.iter().take(8))
        .map(|(_, name)| format!("\"{name}\""))
        .collect();
    let more = match files.len() - shown.len() {
        0 => String::new(),
        n => format!(" (+{n} more)"),
    };
    let op = serde_json::json!({ "op": "credit", "media": files[0].0,
        "credit": { "title": "...", "maker": "...", "license": "...", "link": "..." } });
    Some(format!(
        "No credit: {}{more} came from outside and the credits file cannot say who made {}. Add it, then render again: {} (media takes a list when several share one maker; credit:\"own\" for the person's or your own work).",
        shown.join(", "),
        if files.len() == 1 { "it" } else { "them" },
        crate::footage_finder::call_text("edit", &[("ops", serde_json::json!([op]))]),
    ))
}

/// One media record's kind and detail, from its stored credit. No credit: the person's own file.
pub fn classify(item: &MediaRecord) -> (&'static str, Option<&'static str>) {
    let Some(credit) = item.extra.get("credit").filter(|c| c.is_object()) else {
        return ("own", None);
    };
    let license = text(credit.get("license"));
    let lower = license.to_ascii_lowercase();
    let source = text(credit.get("source"));
    // make_sound's own sounds say they were made here.
    if lower == OWN_WORK
        || lower.contains("made by kino")
        || (source == "kino" && lower == "made in this project")
    {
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
        return (
            "ccby",
            nc.then_some("non-commercial")
                .or_else(|| music_detail(credit)),
        );
    }
    if source == "kino library" {
        let sfx = text(credit.get("id")).starts_with("sfx:");
        return (if sfx { "cc0" } else { "other" }, None);
    }
    ("other", music_detail(credit))
}

/// "music" for a credit from a music library: only that is credited as "Music:".
fn music_detail(credit: &Value) -> Option<&'static str> {
    let id = text(credit.get("id"));
    let from = format!(
        "{} {}",
        text(credit.get("source")),
        text(credit.get("page"))
    );
    let known = id.starts_with("music:")
        || id.starts_with("archive:")
        || from.contains("jamendo")
        || from.contains("ccmixter");
    known.then_some("music")
}

/// The call that records a credit for files by id: one id, or a list of them.
fn record_credit_call(id: Value, credit: Value) -> String {
    crate::footage_finder::call_text(
        "project",
        &[
            ("action", serde_json::json!("manage")),
            (
                "options",
                serde_json::json!({ "resource": "media", "action": "credit", "id": id, "credit": credit }),
            ),
        ],
    )
}

/// "License unknown ...": the files with no recorded credit, the call that marks them all as own
/// work, and the one that names somebody else's.
pub(crate) fn unknown_words(files: &[(String, String)]) -> Option<String> {
    let (first, _) = files.first()?;
    let shown: Vec<String> = files
        .iter()
        .take(8)
        .map(|(_, name)| format!("\"{name}\""))
        .collect();
    let ids: Vec<&str> = files.iter().take(8).map(|(id, _)| id.as_str()).collect();
    let more = match files.len() - shown.len() {
        0 => String::new(),
        n => format!(" (+{n} more)"),
    };
    Some(format!(
        "License unknown (none recorded): {}{more}. Made by you or the person: {}. Somebody else's: {}",
        shown.join(", "),
        record_credit_call(serde_json::json!(ids), serde_json::json!("own")),
        record_credit_call(
            serde_json::json!(first),
            serde_json::json!({ "title": "...", "creator": "...", "license": "..." })
        )
    ))
}

fn tenths(seconds: f64) -> f64 {
    (seconds * 10.0).round() / 10.0
}

/// Whether the layer itself plays or shows a file.
pub(crate) fn plays_file(layer: &Layer) -> bool {
    let kinds = [LayerType::Audio, LayerType::Video, LayerType::Image];
    kinds.contains(&layer.layer_type) && !layer.src.is_empty()
}

/// The 3D model files the layer's programs read, each with the seconds from and to which its
/// program draws.
pub(crate) fn models_of(layer: &Layer) -> impl Iterator<Item = (&str, f64, f64)> {
    let programs = layer.animations.iter().filter_map(|animation| {
        let Animation::Effect(program) = animation else {
            return None;
        };
        animation.is_enabled().then_some(program)
    });
    programs.flat_map(|program| {
        let (from, to) = (program.start, program.start + program.duration);
        let to = if runs_on(program) { f64::MAX } else { to };
        (program.models.values()).map(move |src| (src.as_str(), from, to))
    })
}

/// The sources the given scenes play (only inside `range`, from and to in seconds, for media
/// that runs in time), each once, plus the fonts their text uses. `catalog_fonts` holds the catalog
/// families kept on this computer, each with its license.
pub fn sources_of(
    doc: &Document,
    media: &[MediaRecord],
    catalog_fonts: &[(String, String)],
    scene_ids: &[&str],
    range: Option<(f64, f64)>,
) -> Sources {
    let mut uses: HashMap<String, f64> = HashMap::new();
    let (mut fonts, mut other_fonts) = (BTreeSet::new(), BTreeSet::new());
    let license_of = |family: &str| {
        if OPEN_FONTS
            .iter()
            .any(|name| name.eq_ignore_ascii_case(family))
        {
            return "OFL-1.1";
        }
        let kept = catalog_fonts.iter();
        kept.filter(|(name, license)| name.eq_ignore_ascii_case(family) && !license.is_empty())
            .map(|(_, license)| license.as_str())
            .next()
            .unwrap_or("license not known")
    };
    for scene in doc
        .scenes
        .iter()
        .filter(|s| scene_ids.contains(&s.id.as_str()))
    {
        for layer in &scene.layers {
            if layer.layer_type == LayerType::Text {
                let ranges = layer.text_style_ranges.iter().flatten();
                let ranged = ranges.filter_map(|r| r.style.font_family.as_deref());
                for family in std::iter::once(layer.font_family.as_str()).chain(ranged) {
                    // "Name, sans-serif": the first family is the one drawn.
                    let family = family.split(',').next().unwrap_or_default();
                    let family = family.trim().trim_matches(['"', '\'']);
                    if family.is_empty() {
                        continue;
                    }
                    match license_of(family) {
                        "OFL-1.1" => fonts.insert(family.to_string()),
                        license => other_fonts.insert(format!("{family} ({license})")),
                    };
                }
            }
            for (src, from, to) in models_of(layer) {
                if range.is_none_or(|(first, last)| to > first && from < last) {
                    *uses.entry(src.to_string()).or_default() += to - from;
                }
            }
            if !plays_file(layer) {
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
    let mut unknown = Vec::new();
    for item in media {
        let src = src_of(item);
        let Some(&used) = uses.get(&src) else {
            continue;
        };
        let item = credited_record(item, media);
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
                    sources.push((credit, src.clone()));
                }
            }
        }
        let (kind, detail) = classify(item);
        if kind == "own" && !item.extra.contains_key("renderCredits") && !is_recording(item) {
            let name = item.name.clone().unwrap_or_else(|| item.id.clone());
            let file = (item.id.clone(), name);
            if !unknown.contains(&file) {
                unknown.push(file);
            }
        }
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
        let entry = RenderCredit {
            kind: kind.to_string(),
            detail: detail.map(str::to_string),
            title,
            creator,
            license: text(credit.get("license")),
            license_url: text(credit.get("licenseUrl")),
            page,
            seconds: tenths(used.min(if own > 0.0 { own } else { used })),
            audio: is_audio(item),
        };
        sources.push((entry, src));
    }
    let (sources, srcs) = same_source_once(sources).into_iter().unzip();
    Sources {
        sources,
        fonts: fonts.into_iter().collect(),
        other_fonts: other_fonts.into_iter().collect(),
        srcs,
        unknown,
    }
}

/// One credit per title, creator, license and link: a clip used twice is listed once, its
/// seconds added up. Each keeps the src it was first found playing from.
fn same_source_once(sources: Vec<(RenderCredit, String)>) -> Vec<(RenderCredit, String)> {
    let mut once: Vec<(RenderCredit, String)> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for (entry, src) in sources {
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
            once[at].0.seconds = tenths(once[at].0.seconds + entry.seconds);
            continue;
        }
        if let Some(key) = key {
            by_key.insert(key, once.len());
        }
        once.push((entry, src));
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
    let label = |e: &RenderCredit| {
        if !e.audio {
            "Clip"
        } else if e.detail.as_deref() == Some("music") {
            "Music"
        } else if e.seconds > SOUND_SECONDS {
            "Audio"
        } else {
            "Sound"
        }
    };
    lines.extend(of(facts, &["ccby", "other"]).map(|e| line(label(e), e)));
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
    if !facts.other_fonts.is_empty() {
        lines.push(format!("Other fonts: {}", facts.other_fonts.join(", ")));
    }
    lines.extend(unknown_words(&facts.unknown));
    // CC0 needs no credit: listed all the same, after the ones that do.
    lines.extend(of(facts, &["cc0"]).map(|e| {
        let creator = if e.creator.is_empty() {
            String::new()
        } else {
            format!(" by {}", e.creator)
        };
        let license = if e.license.is_empty() {
            "CC0"
        } else {
            &e.license
        };
        let link = link(e);
        format!("{}: \"{}\"{creator}, {license} {link}", label(e), e.title)
            .trim_end()
            .to_string()
    }));
    if lines.is_empty() {
        return "No third-party sources.\n".to_string();
    }
    lines.truncate(MAX_CREDITS);
    format!("{}\n", lines.join("\n"))
}

// ---- notes {action:"publish"}: platform policies and swap options ----

/// Seconds of official footage that count as a long stretch.
const LONG_STRETCH: f64 = 20.0;

/// Platform copyright and content policy notes (checked 2026-11-22).
/// `confirmed` and `reported` are `(field, url)` pairs in table order.
pub(crate) struct Platform {
    pub id: &'static str,
    pub name: &'static str,
    pattern: &'static str,
    shape: &'static str,
    song: &'static str,
    footage: &'static str,
    library: &'static str,
    limits: &'static str,
    credit: &'static str,
    confirmed: &'static [(&'static str, &'static str)],
    reported: &'static [(&'static str, &'static str)],
}

const YOUTUBE_CLAIMS: &str = "https://support.google.com/youtube/answer/6013276";
const META_MATCHING: &str = "https://transparency.meta.com/data/intellectual-property/protecting-intellectual-property-rights/";
const INSTAGRAM_MUSIC: &str = "https://help.instagram.com/iphone-app/329208821595430";
const INSTAGRAM_REELS: &str = "https://help.instagram.com/1038071743007909";
const SNAP_MUSIC: &str = "https://www.snap.com/music-guidelines";
const SNAP_SPOTLIGHT: &str =
    "https://creators.snapchat.com/learn-shine-in-the-spotlight-how-to-submit-to-spotlight";
const SNAP_TERMS: &str = "https://www.snap.com/terms/spotlight-terms";
const X_COPYRIGHT: &str = "https://help.x.com/en/rules-and-policies/copyright-policy";
const X_VIDEOS: &str = "https://help.x.com/en/using-x/premium-longer-videos";
const VIMEO_PRIVATE: &str =
    "https://help.vimeo.com/hc/en-us/articles/14798997442961-Why-was-my-video-set-to-private";
const TWITCH_CLIPS: &str = "https://dev.twitch.tv/docs/api/clips/";
const TWITCH_COPYRIGHT: &str =
    "https://twitch.tv/creatorcamp/paths/getting-started-on-twitch/copyrights-and-your-channel";
const META_SONG: &str = "Meta usually matches the video to what owners uploaded; the owner then usually picks one: block it (only you can see it), claim its ad earnings, or just watch it";
const META_FOOTAGE: &str = "the same match covers footage: the owner usually picks to block it, claim its ad earnings, or watch it";

pub(crate) const PLATFORMS: [Platform; 9] = [
    Platform {
        id: "youtube",
        name: "YouTube",
        pattern: r"(?i)\byoutube\b|\byt\b|\blong[- ]?form\b",
        shape: "landscape",
        song: "a commercial song usually gets a Content ID claim: the video usually stays up with ads (the owner may share the money), or is blocked, sometimes only in some countries",
        footage: "official studio or network footage usually gets a Content ID claim too; a long stretch of it is the most likely to be blocked",
        library: "the YouTube Audio Library is free to use; some tracks need a credit line",
        limits: "long video: any length, 16:9 best",
        credit: "the description",
        confirmed: &[("song", YOUTUBE_CLAIMS), ("footage", YOUTUBE_CLAIMS)],
        reported: &[],
    },
    Platform {
        id: "shorts",
        name: "YouTube Shorts",
        pattern: r"(?i)\bshorts?\b",
        shape: "portrait",
        song: "a commercial song usually gets a Content ID claim, and a claimed Short of 1 to 3 minutes is blocked while the claim is active",
        footage: "official footage usually gets a Content ID claim; on a Short that usually means it is blocked",
        library: "Shorts can use the YouTube Audio Library and the songs in the Shorts sound picker (post with the picker's song instead of your own copy)",
        limits: "up to 3 minutes, square or vertical (9:16); wider is treated as a long video",
        credit: "the description",
        confirmed: &[
            ("song", YOUTUBE_CLAIMS),
            (
                "limits",
                "https://support.google.com/youtube/answer/15424877",
            ),
        ],
        reported: &[],
    },
    Platform {
        id: "tiktok",
        name: "TikTok",
        pattern: r"(?i)\btik[- ]?tok\b",
        shape: "portrait",
        song: "a commercial song in the file is usually muted or the video removed; post with a song from TikTok's own sound library instead",
        footage: "others' footage is usually left up unless the owner reports it; a report usually takes it down",
        library: "TikTok's general music library is usually for personal accounts only; a business account usually gets the Commercial Music Library (tracks cleared for brands)",
        limits: "vertical 9:16 is the shape it is made for; the length limit depends on the account and changes, so check the uploader (guides say 10 minutes is common)",
        credit: "the caption",
        confirmed: &[(
            "library",
            "https://ads.tiktok.com/business/en-US/blog/audio-library-royalty-free-music",
        )],
        reported: &[
            (
                "song",
                "https://www.socialmediatoday.com/news/tiktok-changes-rules-on-music-usage-by-businesses/577734/",
            ),
            ("limits", "https://metricool.com/tiktok-video-length/"),
        ],
    },
    Platform {
        id: "instagram",
        name: "Instagram",
        pattern: r"(?i)\binsta(?:gram)?\b|\breels?\b|\big\b",
        shape: "portrait",
        song: META_SONG,
        footage: META_FOOTAGE,
        library: "Instagram's own music library is usually not open to business accounts or to every kind of post; business accounts usually use Meta's Sound Collection",
        limits: "Reels take any shape from 1.91:1 to 9:16 (vertical 9:16 fills the screen), at least 720 px wide; the length limit changes, so check the app",
        credit: "the caption",
        confirmed: &[
            ("song", META_MATCHING),
            ("footage", META_MATCHING),
            ("library", INSTAGRAM_MUSIC),
            ("limits", INSTAGRAM_REELS),
        ],
        reported: &[],
    },
    Platform {
        id: "facebook",
        name: "Facebook",
        pattern: r"(?i)\bfacebook\b|\bfb\b",
        shape: "any",
        song: META_SONG,
        footage: META_FOOTAGE,
        library: "Meta's Sound Collection; the music in Facebook's own picker is usually limited on business pages",
        limits: "Reels vertical 9:16; feed video any shape; the Reels length limit has changed (older guides say 90 seconds), so check the app",
        credit: "the post text",
        confirmed: &[("song", META_MATCHING), ("footage", META_MATCHING)],
        reported: &[(
            "limits",
            "https://socialbee.com/blog/how-long-can-a-facebook-reel-be/",
        )],
    },
    Platform {
        id: "x",
        name: "X",
        pattern: r"(?i)\btwitter\b|\bx\.com\b|\b(?:on|to|for) x\b|^\s*x\s*$",
        shape: "any",
        song: "X usually acts on a copyright complaint from the owner: it may remove the post or restrict access to the media, and you can send a counter-notice to ask for it back",
        footage: "the same: X usually acts on a complaint from the owner, by removing the post or restricting the media",
        library: "no music library of its own",
        limits: "a free account's video is up to 140 seconds (2 min 20 s); a Premium account's is much longer (up to 4 hours on the web and iOS)",
        credit: "the post text",
        confirmed: &[
            ("song", X_COPYRIGHT),
            ("footage", X_COPYRIGHT),
            ("limits", X_VIDEOS),
        ],
        reported: &[],
    },
    Platform {
        id: "snapchat",
        name: "Snapchat Spotlight",
        pattern: r"(?i)\bsnap(?:chat)?\b|\bspotlight\b",
        shape: "portrait",
        song: "a commercial song that did not come from Snapchat's own Sounds may be muted, removed or deleted; repeat cases may lose the account",
        footage: "the Spotlight terms leave it to you to have what you need for others' footage; Snap may stop showing a Snap in Spotlight",
        library: "Snapchat's own Sounds: song clips you add in the Snapchat camera",
        limits: "vertical video with sound; Snapchat's page names no length (older reports say 60 seconds, so stay under that)",
        credit: "the description",
        confirmed: &[
            ("song", SNAP_MUSIC),
            ("footage", SNAP_TERMS),
            ("library", SNAP_SPOTLIGHT),
            ("limits", SNAP_SPOTLIGHT),
        ],
        reported: &[(
            "limits",
            "https://techcrunch.com/2020/11/23/snapchat-launches-a-tiktok-like-feed-called-spotlight-kick-started-by-paying-creators",
        )],
    },
    Platform {
        id: "twitch",
        name: "Twitch clips",
        pattern: r"(?i)\btwitch\b",
        shape: "landscape",
        song: "a clip with a commercial song is usually deleted automatically; a stream recording (VOD) is usually muted for that part, which is not a strike, but the owner can still file a takedown that can lead to one",
        footage: "others' footage usually stays up until the owner reports it",
        library: "Soundtrack by Twitch (music that is safe on a stream, not for uploads elsewhere)",
        limits: "clips are 5 to 60 seconds long; the clip editor can make a vertical copy for TikTok or Shorts (news reports)",
        credit: "the clip title",
        confirmed: &[("limits", TWITCH_CLIPS)],
        reported: &[
            ("song", TWITCH_COPYRIGHT),
            ("library", TWITCH_COPYRIGHT),
            (
                "limits",
                "https://techcrunch.com/2023/05/11/twitch-clip-editor-edit-vertical-video-tiktok-reels",
            ),
        ],
    },
    Platform {
        id: "vimeo",
        name: "Vimeo",
        pattern: r"(?i)\bvimeo\b",
        shape: "landscape",
        song: "Vimeo's automatic check usually sets a matched video to private (only you can see it) until you replace the video, swap the matched part, delete its audio, delete it, or appeal",
        footage: "the same automatic check covers footage; the owner can also send a takedown notice",
        library: "Vimeo's editing tools offer royalty-free music to swap in for a matched song",
        limits: "length and shape depend on your plan; check Vimeo",
        credit: "the description",
        confirmed: &[
            ("song", VIMEO_PRIVATE),
            ("footage", VIMEO_PRIVATE),
            ("library", VIMEO_PRIVATE),
        ],
        reported: &[],
    },
];

const FACT_FIELDS: [&str; 4] = ["song", "footage", "library", "limits"];
// The three most common, said in one line each when the person has not named a place.
const COMMON_PLATFORMS: [&str; 3] = ["youtube", "tiktok", "instagram"];

static PLATFORM_PATTERNS: std::sync::LazyLock<Vec<regex_lite::Regex>> =
    std::sync::LazyLock::new(|| {
        PLATFORMS
            .iter()
            .map(|p| regex_lite::Regex::new(p.pattern).expect("a fixed pattern"))
            .collect()
    });

/// The platforms a person's words name ("youtube", "a tiktok and reels"), in the table's order.
pub(crate) fn platforms_named(words: &str) -> Vec<&'static Platform> {
    if words.trim().is_empty() {
        return Vec::new();
    }
    let found: Vec<&Platform> = PLATFORMS
        .iter()
        .zip(PLATFORM_PATTERNS.iter())
        .filter(|(_, pattern)| pattern.is_match(words))
        .map(|(platform, _)| platform)
        .collect();
    // "youtube shorts" names Shorts, not long video as well.
    let lower = words.to_lowercase();
    if found.iter().any(|p| p.id == "shorts") && lower.contains("shorts") {
        static YOUTUBE_SHORTS: std::sync::LazyLock<regex_lite::Regex> =
            std::sync::LazyLock::new(|| {
                regex_lite::Regex::new(r"(?i)youtube\s+shorts?").expect("a fixed pattern")
            });
        let both = YOUTUBE_SHORTS.is_match(words);
        return found
            .into_iter()
            .filter(|p| p.id != "youtube" || !both)
            .collect();
    }
    found
}

/// The platforms to speak about: the ones the words name, else the 3 most common.
pub(crate) fn platforms_for(words: &str) -> (bool, Vec<&'static Platform>) {
    let named = platforms_named(words);
    if named.is_empty() {
        let common = COMMON_PLATFORMS
            .iter()
            .filter_map(|id| PLATFORMS.iter().find(|p| p.id == *id))
            .collect();
        return (false, common);
    }
    (true, named)
}

fn unique(urls: impl Iterator<Item = &'static str>) -> Vec<&'static str> {
    let mut out: Vec<&str> = Vec::new();
    for url in urls {
        if !out.contains(&url) {
            out.push(url);
        }
    }
    out
}

/// What notes publish says for one named platform: its facts and where they come from.
pub(crate) fn platform_facts(platform: &Platform) -> String {
    let unverified: Vec<&str> = FACT_FIELDS
        .into_iter()
        .filter(|field| !platform.confirmed.iter().any(|(key, _)| key == field))
        .collect();
    let own = unique(platform.confirmed.iter().map(|(_, url)| *url));
    let second_hand: Vec<&str> = unique(platform.reported.iter().map(|(_, url)| *url))
        .into_iter()
        .filter(|url| !own.contains(url))
        .collect();
    let shape = match platform.shape {
        "any" => "any shape",
        "portrait" => "vertical 9:16",
        _ => "16:9",
    };
    let own = if own.is_empty() {
        "none read".to_string()
    } else {
        own.join(" ")
    };
    let missing = if unverified.is_empty() {
        String::new()
    } else {
        format!(" (not confirmed there: {})", unverified.join(", "))
    };
    let mut lines = vec![
        format!("{} ({shape}):", platform.name),
        format!("  music: {}", platform.song),
        format!("  footage: {}", platform.footage),
        format!("  its own music: {}", platform.library),
        format!("  limits: {}", platform.limits),
        format!("  credits go in: {}", platform.credit),
        format!("  from the platform's pages: {own}{missing}"),
    ];
    if !second_hand.is_empty() {
        lines.push(format!("  second-hand only: {}", second_hand.join(" ")));
    }
    lines.join("\n")
}

fn has_kind(facts: &Sources, kinds: &[&str]) -> bool {
    facts
        .sources
        .iter()
        .any(|e| kinds.contains(&e.kind.as_str()))
}

/// One platform's sentence for these sources: its song text, its footage text, joined.
fn platform_words(platform: &Platform, facts: &Sources) -> String {
    let parts: Vec<&str> = [
        has_kind(facts, &["song"]).then_some(platform.song),
        has_kind(facts, &["studio", "fan"]).then_some(platform.footage),
    ]
    .into_iter()
    .flatten()
    .collect();
    if parts.is_empty() {
        return String::new();
    }
    format!("{}: {}.", platform.name, parts.join("; "))
}

/// The sources by kind, in words: "1 song (label's Topic channel), 2 clips from verified channels (41 s)".
pub(crate) fn source_words(facts: &Sources) -> String {
    let of = |kind: &str| -> Vec<&RenderCredit> {
        facts.sources.iter().filter(|e| e.kind == kind).collect()
    };
    let count = |n: usize, one: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {one}s")
        }
    };
    let total = |list: &[&RenderCredit]| list.iter().map(|e| e.seconds).sum::<f64>().round();
    let mut parts = Vec::new();
    let songs = of("song");
    if !songs.is_empty() {
        let mut details: Vec<String> = Vec::new();
        for song in &songs {
            let detail = song.detail.clone().unwrap_or_default();
            if !details.contains(&detail) {
                details.push(detail);
            }
        }
        parts.push(format!(
            "{} ({})",
            count(songs.len(), "song"),
            details.join(", ")
        ));
    }
    let studio = of("studio");
    if !studio.is_empty() {
        let seconds = total(&studio);
        let long = if seconds >= LONG_STRETCH {
            ", a long stretch"
        } else {
            ""
        };
        parts.push(format!(
            "{} from verified channels ({seconds} s{long})",
            count(studio.len(), "clip")
        ));
    }
    let fan = of("fan");
    if !fan.is_empty() {
        parts.push(format!(
            "{} from YouTube uploads ({} s)",
            count(fan.len(), "clip"),
            total(&fan)
        ));
    }
    let ccby = of("ccby");
    if !ccby.is_empty() {
        parts.push(format!(
            "{} (credit needed)",
            count(ccby.len(), "CC BY item")
        ));
    }
    let sfx = of("sfx");
    if !sfx.is_empty() {
        parts.push(format!(
            "{} cut from YouTube",
            count(sfx.len(), "sound effect")
        ));
    }
    let other = of("other");
    if !other.is_empty() {
        parts.push(format!(
            "{} under another license (kept in the credits)",
            count(other.len(), "item")
        ));
    }
    parts.join(", ")
}

/// The brief's plays_on line in words (its quote, then its text), "" without one.
pub(crate) fn plays_on_words(state: &kino_store::AgentState) -> String {
    crate::brief::load_brief(state)
        .fields
        .get("plays_on")
        .map(|line| {
            [line.quote.as_deref().unwrap_or(""), line.text.as_str()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

/// The one line on a final render's answer (publishLine): "publish: <sources>. <platform>: <what
/// usually happens>." Empty when the video plays nothing found. Never an error, warning or gate.
pub(crate) fn publish_line(facts: &Sources, plays_on: &str, credits_name: &str) -> String {
    let words = source_words(facts);
    if words.is_empty() {
        return String::new();
    }
    let (_, list) = platforms_for(plays_on);
    let platforms: Vec<String> = if has_kind(facts, &["song", "studio", "fan"]) {
        list.iter()
            .map(|platform| platform_words(platform, facts))
            .filter(|line| !line.is_empty())
            .collect()
    } else {
        Vec::new()
    };
    let credited = has_kind(facts, &["ccby", "sfx", "other", "song", "studio", "fan"]);
    let credit = if credited && !credits_name.is_empty() {
        format!(" Credits to paste: {credits_name}.")
    } else {
        String::new()
    };
    let platforms = if platforms.is_empty() {
        String::new()
    } else {
        format!(" {}", platforms.join(" "))
    };
    format!(
        "publish: {words}.{credit}{platforms} Options for a platform: notes {{action:\"publish\", where:\"<platform>\"}}."
    )
}

/// A swap kino can make: what it does, its ready calls ("tool {json}") and other fits.
pub(crate) struct Swap {
    pub label: String,
    pub calls: Vec<String>,
    pub more: Vec<String>,
}

/// Builds swap calls for third-party music and footage used by the video. `layer_of` names the
/// first layer playing a source; `music` is the library's nearest tracks by `tempo`. A song is
/// swapped for the nearest track (imported by its id, then set as the layer's src), and a long
/// official clip is trimmed or replaced by a shot of another scanned video.
pub(crate) fn swap_calls(
    facts: &Sources,
    layer_of: impl Fn(&str) -> Option<String>,
    music: &[&kino_ml::catalogs::MusicTrackEntry],
    tempo: Option<i64>,
) -> Vec<Swap> {
    let mut swaps = Vec::new();
    for (song, src) in facts
        .sources
        .iter()
        .zip(&facts.srcs)
        .filter(|(e, _)| e.kind == "song")
    {
        let (Some(layer), Some(track)) = (layer_of(src), music.first()) else {
            continue;
        };
        let about = tempo
            .map(|tempo| format!(" (the song is about {tempo} bpm)"))
            .unwrap_or_default();
        let layer = serde_json::to_string(&layer).unwrap_or_default();
        let file = serde_json::to_string(&format!("music:{}", track.id)).unwrap_or_default();
        swaps.push(Swap {
            label: format!(
                "song \"{}\" -> {}, {} bpm {}{about}, CC BY (its credit goes in the credits file)",
                song.title,
                track.title,
                track_bpm(track),
                track.energy
            ),
            calls: vec![
                format!("project {{\"action\":\"import\",\"file\":{file}}}"),
                format!(
                    "edit {{\"ops\":[{{\"op\":\"update_layer\",\"layer\":{layer},\"properties\":{{\"src\":\"<src of the imported track>\"}}}}]}}"
                ),
            ],
            more: music
                .iter()
                .skip(1)
                .take(2)
                .map(|entry| {
                    format!(
                        "music:{} \"{}\" {} bpm {}",
                        entry.id,
                        entry.title,
                        track_bpm(entry),
                        entry.energy
                    )
                })
                .collect(),
        });
    }
    for (clip, src) in
        facts.sources.iter().zip(&facts.srcs).filter(|(e, _)| {
            matches!(e.kind.as_str(), "studio" | "fan") && e.seconds >= LONG_STRETCH
        })
    {
        let Some(layer) = layer_of(src) else {
            continue;
        };
        let shorter = 6f64.max((clip.seconds * 0.4).round());
        let layer = serde_json::to_string(&layer).unwrap_or_default();
        swaps.push(Swap {
            label: format!(
                "clip \"{}\" plays {} s: trim it to {shorter} s, or replace it with a shot of another scanned video",
                clip.title, clip.seconds
            ),
            // The replacement: the found shots of every scanned video (footage_shots scan_all).
            calls: vec![
                format!(
                    "edit {{\"ops\":[{{\"op\":\"update_layer\",\"layer\":{layer},\"properties\":{{\"mediaDuration\":{shorter}}}}}]}}"
                ),
                "library {\"topic\":\"footage\",\"scan\":\"all\"}".to_string(),
            ],
            more: Vec::new(),
        });
    }
    swaps
}

/// A track's tempo as the original prints it (`bpm ?? "?"`): a catalog track without one says "?".
fn track_bpm(track: &kino_ml::catalogs::MusicTrackEntry) -> String {
    if track.bpm > 0.0 {
        track.bpm.to_string()
    } else {
        "?".to_string()
    }
}

/// Finds built-in library tracks nearest a song's tempo (within +/-12 BPM, seeded by project
/// and sorted by tempo distance): those
/// within the range, nearest first, ties in the project's own order.
pub(crate) fn nearest_music<'a>(
    music: &'a [kino_ml::catalogs::MusicTrackEntry],
    tempo: i64,
    seed: &str,
) -> Vec<&'a kino_ml::catalogs::MusicTrackEntry> {
    use sha2::Digest;
    static NUMBERS: std::sync::LazyLock<regex_lite::Regex> =
        std::sync::LazyLock::new(|| regex_lite::Regex::new(r"\d{2,3}").expect("a fixed pattern"));
    // musicQuery's range from the bpm words "<low> <high>".
    let words = format!("{} {}", tempo - 12, tempo + 12);
    let numbers: Vec<f64> = NUMBERS
        .find_iter(&words)
        .filter_map(|m| m.as_str().parse().ok())
        .collect();
    let range = match numbers.as_slice() {
        [a, b, ..] => Some((a.min(*b), a.max(*b))),
        [a] => Some((a - 10.0, a + 10.0)),
        [] => None,
    };
    let hash = |id: &str| -> u32 {
        let digest = sha2::Sha256::digest(format!("{seed}:{id}").as_bytes());
        u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]])
    };
    let mut fits: Vec<(&kino_ml::catalogs::MusicTrackEntry, u32)> = music
        .iter()
        .filter(|track| {
            range.is_none_or(|(low, high)| track.bpm > 0.0 && track.bpm >= low && track.bpm <= high)
        })
        .map(|track| (track, hash(&track.id)))
        .collect();
    let tempo = tempo as f64;
    fits.sort_by(|(a, ha), (b, hb)| {
        (a.bpm - tempo)
            .abs()
            .total_cmp(&(b.bpm - tempo).abs())
            .then(ha.cmp(hb))
    });
    fits.into_iter().map(|(track, _)| track).collect()
}

/// Reads a song layer's rounded tempo from its saved `.beats` sidecar without decoding.
fn saved_tempo(file: &std::path::Path) -> Option<i64> {
    let kept: Value =
        serde_json::from_slice(&std::fs::read(crate::audio_measure::sidecar(file, ".beats")).ok()?)
            .ok()?;
    let current = kept["version"].as_u64()
        == Some(u64::from(kino_audio_plan::beats::BEAT_ANALYSIS_VERSION))
        && kept["beats"].is_array();
    let bpm = kept["bpm"].as_f64().filter(|_| current)?;
    let tempo = (bpm + 0.5).floor() as i64;
    (tempo != 0).then_some(tempo)
}

/// The answer of notes publish: sources, each platform's facts, the swaps as ready calls.
pub(crate) fn publish_text(
    facts: &Sources,
    named: bool,
    platforms: &[&Platform],
    swaps: &[Swap],
) -> String {
    let mut lines = vec![if facts.sources.is_empty() {
        "Nothing in this video is found media: no claim is likely, no credit is needed.".to_string()
    } else {
        format!("Third-party in this video: {}.", source_words(facts))
    }];
    if !facts.fonts.is_empty() {
        lines.push(format!(
            "Fonts: {} (SIL OFL, free for video).",
            facts.fonts.join(", ")
        ));
    }
    if !facts.other_fonts.is_empty() {
        lines.push(format!("Other fonts: {}.", facts.other_fonts.join(", ")));
    }
    let full = named && platforms.len() == 1;
    for platform in platforms {
        lines.push(if full {
            platform_facts(platform)
        } else {
            Some(platform_words(platform, facts))
                .filter(|words| !words.is_empty())
                .unwrap_or_else(|| {
                    format!("{}: nothing here that it usually claims.", platform.name)
                })
        });
    }
    if !named {
        lines.push("Another place: notes {action:\"publish\", where:\"<youtube|shorts|tiktok|instagram|facebook|x|snapchat|twitch|vimeo>\"}.".to_string());
    }
    lines.push(
        "The credits file beside each final video is ready to paste into the description."
            .to_string(),
    );
    if !swaps.is_empty() {
        lines.push(
            "Swaps kino can make (none is applied until you send it; say so to the person first):"
                .to_string(),
        );
        for swap in swaps {
            lines.push(format!("- {}", swap.label));
            lines.extend(swap.calls.iter().map(|call| format!("  {call}")));
            if !swap.more.is_empty() {
                lines.push(format!("  other fits: {}", swap.more.join("; ")));
            }
        }
    }
    lines.join("\n")
}

/// notes {action:"publish", where}: asked for when the person says they will upload. The facts
/// for the platform (the brief's plays_on when `where` is not given), then swaps as ready calls;
/// a swap is never applied here. Read-only: nothing is written.
pub(crate) async fn notes_publish(
    svc: &crate::AgentService,
    project_id: &str,
    input: &Value,
) -> Result<crate::types::ToolResponse, crate::types::AgentError> {
    use crate::types::{AgentError, ToolResponse};
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let doc = &entry.document;
    let state = svc.agent_state().read(project_id).await?;
    // An empty, false or zero where is not given: the brief's plays_on speaks.
    let place = match input.get("where") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => None,
        Some(Value::String(words)) if words.is_empty() => None,
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => None,
        Some(Value::String(words)) => Some(words.clone()),
        Some(other) => Some(other.to_string()),
    };
    if place
        .as_deref()
        .is_some_and(|w| platforms_named(w).is_empty())
    {
        return Err(AgentError::InvalidInput(
            "where is one of youtube, shorts, tiktok, instagram, facebook, x, snapchat, twitch, vimeo."
                .to_string(),
        ));
    }
    let words = place.unwrap_or_else(|| plays_on_words(&state));
    let (named, platforms) = platforms_for(&words);
    // The media list is read only when a layer plays a file.
    let plays = doc.scenes.iter().flat_map(|s| &s.layers).any(|layer| {
        !layer.src.is_empty()
            && matches!(
                layer.layer_type,
                LayerType::Audio | LayerType::Video | LayerType::Image
            )
    });
    let media = if plays {
        svc.media().read_all_records().unwrap_or_default()
    } else {
        Vec::new()
    };
    let scene_ids: Vec<&str> = doc.scenes.iter().map(|s| s.id.as_str()).collect();
    let catalog = crate::font_catalog::kept_licenses(&svc.config().data_dir);
    let facts = sources_of(doc, &media, &catalog, &scene_ids, None);
    let codes = crate::refs::assign_codes(&state.codes, doc, &Default::default());
    let layer_of = |src: &str| {
        doc.scenes
            .iter()
            .flat_map(|s| &s.layers)
            .find(|layer| layer.src == src)
            .map(|layer| crate::refs::ref_name(&layer.id, &codes))
    };
    // A song's tempo from its saved beats (never a decode here); the library's nearest tracks by
    // tempo, read only then.
    let song_layer = facts
        .sources
        .iter()
        .zip(&facts.srcs)
        .find(|(e, _)| e.kind == "song")
        .and_then(|(_, src)| {
            doc.scenes
                .iter()
                .flat_map(|s| &s.layers)
                .find(|layer| &layer.src == src)
        });
    let tempo = song_layer
        .and_then(|layer| crate::audio_measure::library_file(svc, layer))
        .and_then(|file| saved_tempo(&file));
    let catalog = tempo.and_then(|_| crate::sound_library::load_catalog(svc));
    let music = match (&catalog, tempo) {
        (Some(catalog), Some(tempo)) => nearest_music(&catalog.music, tempo, project_id),
        _ => Vec::new(),
    };
    let swaps = swap_calls(&facts, layer_of, &music, tempo);
    let text = publish_text(&facts, named, &platforms, &swaps);
    let sources: Vec<Value> = facts
        .sources
        .iter()
        .map(|e| serde_json::json!({ "kind": e.kind, "title": e.title, "creator": e.creator, "seconds": e.seconds }))
        .collect();
    let ids: Vec<&str> = platforms.iter().map(|p| p.id).collect();
    Ok(ToolResponse::ok(
        serde_json::json!({ "sources": sources, "platforms": ids, "swaps": swaps.len() }),
        text,
    ))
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
        // A make_sound sound is made here; a CC0 recording is listed and is not "Music:".
        for (credit, kind) in [
            (
                json!({ "source": "kino", "license": "made in this project" }),
                "made",
            ),
            (json!({ "license": "own work" }), "made"),
            (
                json!({ "source": "commons", "license": "CC0", "id": "commons:9" }),
                "cc0",
            ),
        ] {
            let item = record("s", "audio/wav", json!({ "credit": credit }));
            assert_eq!(classify(&item).0, kind);
        }
        // Every font is named: kino's own, the catalog's and a range's; the rest say so.
        for family in ["Inter", "Anton"] {
            let mut line = create_layer(LayerType::Text);
            line.font_family = family.into();
            line.text = "Words".into();
            doc.scenes[0].layers.push(line);
        }
        let catalog = [("Anton".to_string(), "OFL-1.1".to_string())];
        let facts = sources_of(&doc, &media, &catalog, &[doc.scenes[0].id.as_str()], None);
        assert_eq!(facts.fonts, ["Anton", "Inter"]);
        let facts = sources_of(&doc, &media, &[], &[doc.scenes[0].id.as_str()], None);
        assert_eq!(facts.other_fonts, ["Anton (license not known)"]);
        let kinds: Vec<_> = facts
            .sources
            .iter()
            .map(|s| (s.kind.as_str(), s.seconds))
            .collect();
        assert_eq!(kinds, [("song", 30.0), ("ccby", 7.0)]);
        // Only a file from outside is named: not a camera's or the screen recorder's own file. A
        // copy kino made of a file (a cut-out) goes by that file.
        let mine = |extra: Value| {
            let mut media = media.to_vec();
            media[2] = record("mine", "video/mp4", extra);
            let facts = sources_of(&doc, &media, &catalog, &[doc.scenes[0].id.as_str()], None);
            (facts.unknown.len(), facts.sources.len())
        };
        assert_eq!(mine(json!({})), (1, 2));
        assert_eq!(mine(json!({ "camera": "Apple iPhone 15" })), (0, 2));
        assert_eq!(mine(json!({ "recording": { "fps": 60 } })), (0, 2));
        assert_eq!(mine(json!({ "madeFrom": "photo" })), (0, 2));
        assert_eq!(mine(json!({ "madeFrom": "gone" })), (1, 2));
        assert_eq!(
            credits_text(&facts),
            "Song: \"Night Drive\" (Some Band - Topic) https://example.com/v\n\
             Clip: \"Pier\" by A. Person, CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/)\n\
             Fonts: Inter (SIL OFL)\n\
             Other fonts: Anton (license not known)\n\
             License unknown (none recorded): \"mine.file\". Made by you or the person: project \
             {\"action\":\"manage\",\"options\":{\"resource\":\"media\",\"action\":\"credit\",\
             \"id\":[\"mine\"],\"credit\":\"own\"}}. Somebody else's: project \
             {\"action\":\"manage\",\"options\":{\"resource\":\"media\",\"action\":\"credit\",\
             \"id\":\"mine\",\"credit\":{\"title\":\"...\",\"creator\":\"...\",\"license\":\"...\"}}}\n"
        );
        // A stretch with no sound in it credits only the pictures.
        let mut quiet = doc.clone();
        quiet.scenes[0].layers[0].media_start = 20.0;
        let stretch = sources_of(
            &quiet,
            &media,
            &[],
            &[quiet.scenes[0].id.as_str()],
            Some((0.0, 5.0)),
        );
        assert_eq!(stretch.sources.len(), 1);
        // A 3D model that a program reads is a source too, while that program draws.
        let program = json!({ "kind": "effect", "id": "p", "name": "bust", "effect": "program",
            "start": 6, "duration": 4, "easing": "linear", "code": "x",
            "models": { "bust": "/api/media/photo" } });
        let mut shelf = create_layer(LayerType::Rectangle);
        shelf.animations = vec![serde_json::from_value(program).expect("a program")];
        quiet.scenes[0].layers = vec![shelf];
        let scene = [quiet.scenes[0].id.as_str()];
        let credited = |range| {
            let facts = sources_of(&quiet, &media, &[], &scene, range);
            facts
                .sources
                .iter()
                .map(|s| (s.title.clone(), s.seconds))
                .collect::<Vec<_>>()
        };
        assert_eq!(credited(None), [("Pier".to_string(), 4.0)]);
        assert!(credited(Some((0.0, 5.0))).is_empty());
    }

    #[test]
    fn publish_answers_the_platform_facts_and_swaps_as_the_original() {
        let names =
            |words: &str| -> Vec<&str> { platforms_named(words).iter().map(|p| p.id).collect() };
        assert_eq!(names("youtube shorts"), ["shorts"]);
        assert_eq!(names("a tiktok and reels"), ["tiktok", "instagram"]);
        assert_eq!(names("on x"), ["x"]);
        assert_eq!(names("x"), ["x"]);
        assert_eq!(names("twitter"), ["x"]);
        assert!(names("a xylophone").is_empty());
        let credit = |kind: &str, detail: &str, title: &str, seconds: f64| RenderCredit {
            kind: kind.into(),
            detail: Some(detail.into()),
            title: title.into(),
            creator: String::new(),
            license: String::new(),
            license_url: String::new(),
            page: String::new(),
            seconds,
            audio: kind == "song",
        };
        let facts = Sources {
            sources: vec![
                credit("song", "label's Topic channel", "Night Drive", 30.0),
                credit("studio", "verified channel", "Trailer", 25.0),
            ],
            fonts: vec!["Inter".into()],
            other_fonts: Vec::new(),
            srcs: vec!["/api/media/song".into(), "/api/media/trailer".into()],
            unknown: Vec::new(),
        };
        let layer_of = |src: &str| match src {
            "/api/media/trailer" => Some("Trailer clip".to_string()),
            "/api/media/song" => Some("Song".to_string()),
            _ => None,
        };
        // The library's tracks within 12 bpm of the song's 120, nearest first (listMusic).
        let track = |id: &str,
                     title: &str,
                     bpm: f64,
                     energy: &str|
         -> kino_ml::catalogs::MusicTrackEntry {
            serde_json::from_value(json!({ "id": id, "title": title, "bpm": bpm, "energy": energy,
                "genre": "pop", "seconds": 90.0, "lufs": -14.0, "peak": -1.0, "url": "u", "sha256": "s",
                "bytes": 1, "page": "p", "license": "CC BY 4.0", "credit": "c" }))
            .unwrap()
        };
        let catalog = [
            track("far-off", "Far Off", 140.0, "high"),
            track("upbeat", "Upbeat", 130.0, "medium"),
            track("newer-wave", "Newer Wave", 118.0, "high"),
            track("slow", "Slow", 100.0, "low"),
        ];
        let music = nearest_music(&catalog, 120, "p1");
        let ids: Vec<&str> = music.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["newer-wave", "upbeat"]);
        let swaps = swap_calls(&facts, layer_of, &music, Some(120));
        let (named, platforms) = platforms_for("youtube");
        // Canonical publish-note text formatting assertions.
        assert_eq!(
            publish_text(&facts, named, &platforms, &swaps),
            "Third-party in this video: 1 song (label's Topic channel), 1 clip from verified channels (25 s, a long stretch).
Fonts: Inter (SIL OFL, free for video).
YouTube (16:9):
  music: a commercial song usually gets a Content ID claim: the video usually stays up with ads (the owner may share the money), or is blocked, sometimes only in some countries
  footage: official studio or network footage usually gets a Content ID claim too; a long stretch of it is the most likely to be blocked
  its own music: the YouTube Audio Library is free to use; some tracks need a credit line
  limits: long video: any length, 16:9 best
  credits go in: the description
  from the platform's pages: https://support.google.com/youtube/answer/6013276 (not confirmed there: library, limits)
The credits file beside each final video is ready to paste into the description.
Swaps kino can make (none is applied until you send it; say so to the person first):
- song \"Night Drive\" -> Newer Wave, 118 bpm high (the song is about 120 bpm), CC BY (its credit goes in the credits file)
  project {\"action\":\"import\",\"file\":\"music:newer-wave\"}
  edit {\"ops\":[{\"op\":\"update_layer\",\"layer\":\"Song\",\"properties\":{\"src\":\"<src of the imported track>\"}}]}
  other fits: music:upbeat \"Upbeat\" 130 bpm medium
- clip \"Trailer\" plays 25 s: trim it to 10 s, or replace it with a shot of another scanned video
  edit {\"ops\":[{\"op\":\"update_layer\",\"layer\":\"Trailer clip\",\"properties\":{\"mediaDuration\":10}}]}
  library {\"topic\":\"footage\",\"scan\":\"all\"}"
        );
        // Final render publish line: uses the brief's platform only, else the
        // three most common; nothing found, nothing said.
        let line = publish_line(&facts, "for youtube a YouTube video", "x.credits.txt");
        assert!(
            line.starts_with("publish: 1 song (label's Topic channel), 1 clip from verified channels (25 s, a long stretch). Credits to paste: x.credits.txt. YouTube: a commercial song usually gets a Content ID claim"),
            "{line}"
        );
        assert!(
            line.contains("a long stretch of it is the most likely to be blocked.")
                && !line.contains("TikTok")
                && line.ends_with(
                    " Options for a platform: notes {action:\"publish\", where:\"<platform>\"}."
                ),
            "{line}"
        );
        let unnamed = publish_line(&facts, "", "");
        assert!(
            unnamed.contains(". YouTube: ")
                && unnamed.contains(". TikTok: ")
                && unnamed.contains(". Instagram: ")
                && !unnamed.contains("Credits to paste"),
            "{unnamed}"
        );
        assert_eq!(publish_line(&Sources::default(), "youtube", "x"), "");
        let (named, platforms) = platforms_for("");
        assert_eq!(
            publish_text(&Sources::default(), named, &platforms, &[]),
            "Nothing in this video is found media: no claim is likely, no credit is needed.
YouTube: nothing here that it usually claims.
TikTok: nothing here that it usually claims.
Instagram: nothing here that it usually claims.
Another place: notes {action:\"publish\", where:\"<youtube|shorts|tiktok|instagram|facebook|x|snapchat|twitch|vimeo>\"}.
The credits file beside each final video is ready to paste into the description."
        );
    }
}
