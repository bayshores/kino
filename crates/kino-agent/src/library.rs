//! `library` verb handler covering all 20 catalog topics:
//! `summary`, `looks`, `moves`, `recipes`, `transitions`, `effects`, `presets`, `fonts`,
//! `media`, `pieces`, `templates`, `formats`, `stage_themes`, `music`, `sfx`, `stickers`,
//! `luts`, `techniques`, `rules`, and `inspire` (plus `footage` search delegation).

use std::collections::BTreeMap;
use std::sync::OnceLock;

use kino_anim::{
    EASINGS, EFFECT_GROUPS, EffectParamSchema, PRESETS, PROGRAM_EFFECT, effect_presets, effects,
    preset_definitions,
};
use kino_blocks::scene::recipes::{RECIPES, describe, recipe_names, recipe_of};
use kino_blocks::scene::transitions::{TRANSITIONS, transition_names};
use kino_blocks::scene::video_formats::{VIDEO_FORMATS, video_formats_text};
use kino_blocks::{
    DOODLE_KINDS, FORMATS, LOOK_NAMES, NAMED_SLOTS, TECHNIQUES as DECK_TECHNIQUES, VIDEO_ASPECTS,
    VIDEO_RESOLUTIONS, look_of,
};
use kino_ml::{AssetCatalogs, MUSIC_LANES};
use kino_quality::{RULES, TECHNIQUES};
use kino_schema::{DOCK_LAYOUTS, EASING_FORMS, EasingSpec, builtin_stage_themes};
use serde_json::{Value, json};

use crate::AgentService;
use crate::inspire::handle_inspire;
use crate::op_list::{Runner, all_known_ops, known_op, runner};
use crate::refs::closest;
use crate::scene_ops::{moves_library_text, scene_op_help};
use crate::types::{AgentError, CallerContext, ToolResponse};
use kino_blocks::scene::moves::fields::SHEETS;
use kino_blocks::scene::moves::sheet_named;

/// The exact `library` topics accepted by the MCP catalog (`crates/kino-mcp/src/tools.rs`).
pub const MCP_LIBRARY_TOPICS: [&str; 20] = [
    "topics",
    "op",
    "rules",
    "search",
    "easings",
    "presets",
    "fonts",
    "media",
    "sounds",
    "music",
    "effects",
    "text-effects",
    "blocks",
    "moves",
    "guide",
    "inspire",
    "soundtrack",
    "footage",
    "techniques",
    "formats",
];

/// Compile-time embedded op field sheet (`skills/kino/references/fields.md`).
const OP_FIELDS_MD: &str = include_str!("../../../skills/kino/references/fields.md");

/// Compile-time embedded reference guides.
const GUIDE_DIRECTION_MD: &str = include_str!("../../../skills/kino/references/direction.md");
const GUIDE_FRAMING_MD: &str = include_str!("../../../skills/kino/references/framing.md");
const GUIDE_RECORDING_MD: &str = include_str!("../../../skills/kino/references/recording.md");
const GUIDE_LIP_SYNC_MD: &str = include_str!("../../../skills/kino/references/lip-sync.md");

/// How to write a GPU program (`library {topic:"effects", name:"program"}`).
const PROGRAMS_MD: &str = include_str!("../../../skills/kino/references/programs.md");
const PROGRAMS_MORE_MD: &str = include_str!("../../../skills/kino/references/programs-more.md");
const PROGRAMS_3D_MD: &str = include_str!("../../../skills/kino/references/programs-3d.md");
const PROGRAMS_EXAMPLES_MD: &str =
    include_str!("../../../skills/kino/references/programs-examples.md");
const DATA_LISTS_MD: &str = include_str!("../../../skills/kino/references/data-lists.md");
const PLACES_MD: &str = include_str!("../../../skills/kino/references/places.md");
const BENT_TIME_MD: &str = include_str!("../../../skills/kino/references/bent-time.md");
const DRAWN_PLACES_MD: &str = include_str!("../../../skills/kino/references/drawn-places.md");
const MODELS_MD: &str = include_str!("../../../skills/kino/references/models.md");
const POSE_MD: &str = include_str!("../../../skills/kino/references/pose.md");
const INSIDE_A_SHOT_MD: &str = include_str!("../../../skills/kino/references/inside-a-shot.md");
const SOUND_CODE_MD: &str = include_str!("../../../skills/kino/references/sound-code.md");

const GUIDE_MAX_CHARS: usize = 6_000;

const OTHER_REFERENCE_GUIDES: &[&str] = &[
    "behaviors",
    "blur",
    "building-blocks",
    "captions-beats-sequences",
    "check-and-look",
    "clips",
    "color",
    "critique",
    "cutout",
    "drawing",
    "edits",
    "footage",
    "ideas",
    "inspire",
    "lettering",
    "light",
    "lines",
    "media",
    "motion",
    "moves",
    "needs",
    "particles",
    "render",
    "sound",
    "soundtrack",
    "spine",
    "stops",
    "storyboard",
    "taste",
    "techniques",
    "viewer",
];

/// All canonical `library` topics accepted internally/CLI (MCP advertises only `MCP_LIBRARY_TOPICS`).
pub const LIBRARY_TOPICS: [&str; 28] = [
    "summary",
    "guide",
    "search",
    "op",
    "blocks",
    "easings",
    "text_effects",
    "footage",
    "looks",
    "moves",
    "recipes",
    "transitions",
    "effects",
    "presets",
    "fonts",
    "media",
    "pieces",
    "templates",
    "formats",
    "stage_themes",
    "music",
    "soundtrack",
    "sfx",
    "stickers",
    "luts",
    "techniques",
    "rules",
    "inspire",
];

const BUILTIN_LUTS: [(&str, &str); 10] = [
    (
        "apple-log-to-rec709",
        "Apple Log to Rec.709 / sRGB display conversion",
    ),
    ("identity", "Neutral 1:1 identity 3D LUT"),
    ("matte", "Lifted blacks and gentle matte film rolloff"),
    ("ember", "Warm amber highlights and rich shadow contrast"),
    ("frost", "Cool crisp highlights with clean neutral shadows"),
    ("ink", "High-contrast deep ink shadows and punchy midtones"),
    ("dusk", "Soft golden-violet twilight grade"),
    ("meadow", "Fresh natural greens with balanced skin tones"),
    ("harbor", "Coastal teal-slate shadows and crisp whites"),
    ("punch", "Vibrant commercial contrast and clean saturation"),
];

const FALLBACK_FONTS: [(&str, &str); 8] = [
    ("Inter", "sans-serif"),
    ("Space Grotesk", "sans-serif"),
    ("Plus Jakarta Sans", "sans-serif"),
    ("DM Sans", "sans-serif"),
    ("Newsreader", "serif"),
    ("Instrument Serif", "serif"),
    ("JetBrains Mono", "monospace"),
    ("IBM Plex Mono", "monospace"),
];

/// Describe a media file extension without third-party trademarks.
pub fn describe_media_kind(name_or_mime: &str) -> &'static str {
    let lower = name_or_mime.to_ascii_lowercase();
    if lower.ends_with(".riv") || lower.contains("x-riv") {
        "Animated vector (.riv)"
    } else if lower.starts_with("model/")
        || [".glb", ".stl", ".obj"].iter().any(|e| lower.ends_with(e))
    {
        "3D model"
    } else if lower.contains("video")
        || lower.ends_with(".mp4")
        || lower.ends_with(".mov")
        || lower.ends_with(".webm")
    {
        "Video"
    } else if lower.contains("audio")
        || lower.ends_with(".mp3")
        || lower.ends_with(".wav")
        || lower.ends_with(".m4a")
        || lower.ends_with(".flac")
        || lower.ends_with(".ogg")
    {
        "Audio"
    } else if lower.ends_with(".svg") || lower.contains("svg") {
        "Vector graphic"
    } else if lower.contains("image")
        || lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
    {
        "Image"
    } else {
        "Asset"
    }
}

/// kino's six bundled catalogs: the checkout's `assets/` (and `backend/`) when kino runs from one,
/// else the folder `kino_platform::discover_asset` finds them in (the app bundle's `Resources/`,
/// where scripts/package-macos-app.sh copies every one).
fn load_catalogs(svc: &AgentService) -> Option<AssetCatalogs> {
    let root = svc.config().repo_root.as_deref();
    if let Some(root) = root
        && let Ok(cat) = AssetCatalogs::load_from_repo_root(root)
    {
        return Some(cat);
    }
    let folder = kino_platform::discover_asset("sound-library.json", root)?
        .parent()?
        .to_path_buf();
    AssetCatalogs::load_from_dirs(&folder, None).ok()
}

fn normalize_topic(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase().replace('-', "_");
    match lower.as_str() {
        "" | "topics" | "index" => "summary".to_string(),
        "look" => "looks".to_string(),
        "move" => "moves".to_string(),
        "recipe" => "recipes".to_string(),
        "transition" => "transitions".to_string(),
        "effect" => "effects".to_string(),
        "preset" => "presets".to_string(),
        "font" => "fonts".to_string(),
        "piece" => "pieces".to_string(),
        "template" => "templates".to_string(),
        "format" => "formats".to_string(),
        "stage_theme" | "stages" | "themes" => "stage_themes".to_string(),
        "sound" | "sounds" | "sound_effects" => "sfx".to_string(),
        "soundtrack" | "soundtracks" => "soundtrack".to_string(),
        "sticker" | "doodles" => "stickers".to_string(),
        "lut" => "luts".to_string(),
        "technique" | "deck" => "techniques".to_string(),
        "rule" | "quality" => "rules".to_string(),
        "ops" | "operation" | "operations" => "op".to_string(),
        "easing" => "easings".to_string(),
        "block" => "blocks".to_string(),
        "text_effect" | "text_effects" => "text_effects".to_string(),
        "guides" | "help" => "guide".to_string(),
        other => other.to_string(),
    }
}

fn closest_topic(raw: &str) -> Option<&'static str> {
    let mut best: Option<(&'static str, usize)> = None;
    for topic in LIBRARY_TOPICS {
        let d = strsim::levenshtein(raw, topic);
        if d <= 3 && best.is_none_or(|(_, bd)| d < bd) {
            best = Some((topic, d));
        }
    }
    best.map(|(t, _)| t)
}

/// Dispatch all 20 `library` topics (plus `footage`) over the engine and store catalogs.
pub async fn handle_library(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let raw_topic = input
        .get("topic")
        .and_then(Value::as_str)
        .unwrap_or("summary");
    let topic = normalize_topic(raw_topic);
    let search = input
        .get("search")
        .or_else(|| input.get("query"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let name = input
        .get("name")
        .and_then(|v| match v {
            Value::String(s) => Some(s.trim()),
            Value::Array(arr) => arr.first().and_then(Value::as_str).map(str::trim),
            _ => None,
        })
        .filter(|s| !s.is_empty());

    match topic.as_str() {
        "summary" => topic_summary(svc),
        "op" => topic_op(name, search),
        "blocks" => topic_blocks(search),
        "easings" => topic_easings(name, search),
        "text_effects" => topic_text_effects(search),
        "search" => topic_search(search),
        "guide" => topic_guide(name),
        "looks" => topic_looks(name, search),
        "moves" => topic_moves(svc, name, search),
        "recipes" => topic_recipes(name, search),
        "transitions" => topic_transitions(search),
        "effects" => topic_effects(name, search),
        "presets" => topic_presets(name, search),
        "fonts" if input.get("like").is_some_and(|like| !like.is_null()) => {
            crate::font_like::fonts_like(svc, input, caller).await
        }
        // One character: the fonts that really draw it (fontsLibraryText).
        "fonts" if kino_text::grapheme_spans(search).len() == 1 => {
            Ok(crate::font_help::one_character_fonts(svc, search).await)
        }
        "fonts" => topic_fonts(svc, search).await,
        "media" => crate::library_media::topic_media(svc, input, search).await,
        "pieces" => topic_pieces(svc, search),
        "templates" => topic_templates(svc, input, caller, search).await,
        "formats" => topic_formats(name, search),
        "stage_themes" => topic_stage_themes(name, search),
        "music" => crate::library_sounds::topic_music(svc, input, search, MUSIC_LANES),
        "soundtrack" => {
            if !crate::soundtrack_finder::has_action(input, name, search)
                && crate::call_target::call_project(svc, input, caller).is_none()
            {
                crate::library_sounds::topic_music(svc, input, search, MUSIC_LANES)
            } else {
                crate::soundtrack_finder::handle(svc, input, caller, name, search).await
            }
        }
        // name:"openverse" searches Openverse instead (sound_search.rs), only with the Settings switch on.
        // name:"commons" searches Wikimedia Commons recordings (commons.rs).
        "sfx" if name == Some("commons") => crate::commons::search(svc, input, search, true).await,
        "sfx" if name == Some("openverse") => {
            let max_seconds = input
                .get("max_seconds")
                .or_else(|| input.get("maxSeconds"))
                .and_then(Value::as_f64)
                .or_else(|| {
                    (input.get("full").and_then(Value::as_bool) == Some(true))
                        .then_some(crate::sound_search::MAX_SECONDS)
                });
            let words = if search.is_empty() {
                "openverse"
            } else {
                search
            };
            let found = crate::sound_search::search(svc, words, max_seconds).await?;
            let mut data = crate::sound_search::sounds_data(&found);
            data["topic"] = json!("sfx");
            Ok(ToolResponse::ok(
                data,
                crate::sound_search::sounds_text(&found),
            ))
        }
        "sfx" if input.get("actions").and_then(Value::as_bool) == Some(true) => {
            crate::library_sounds::topic_actions(svc, input, caller).await
        }
        "sfx" => crate::library_sounds::topic_sounds(svc, input, search),
        "stickers" => topic_stickers(svc, search),
        "luts" => topic_luts(search),
        "techniques" => topic_techniques(name, search),
        "rules" => topic_rules(input, name, search),
        "inspire" => handle_inspire(svc, caller, input, search).await,
        "footage" if crate::model_finder::handles(input) => {
            crate::model_finder::search(svc, input, search).await
        }
        "footage" => {
            let mut answer = if crate::footage_finder::handles(input) {
                let mut answer = crate::footage_finder::handle(svc, input, caller).await?;
                crate::ref_said::add_to_scan(svc, input, caller, &mut answer).await;
                answer
            } else {
                crate::commons::search(svc, input, search, false).await?
            };
            // Words such as "3d model of" ask for an object, which another call finds.
            if let Some((line, call)) = crate::model_finder::hint(search) {
                answer.text = format!("{line}\n{}", answer.text);
                answer.next = Some(call);
            }
            Ok(answer)
        }
        other => {
            let hint = closest_topic(other)
                .map(|t| format!(" Did you mean \"{t}\"?"))
                .unwrap_or_default();
            Err(AgentError::InvalidInput(format!(
                "Unknown library topic \"{other}\".{hint} Valid topics: {}.",
                MCP_LIBRARY_TOPICS.join(", ")
            )))
        }
    }
}

fn topic_summary(svc: &AgentService) -> Result<ToolResponse, AgentError> {
    let catalogs = load_catalogs(svc);
    let media_count = svc.media().read_all_records().map(|v| v.len()).unwrap_or(0);
    let pieces_count = svc.pieces().list().map(|v| v.len()).unwrap_or(0);
    let themes_count = builtin_stage_themes().len();
    let fonts_count = catalogs
        .as_ref()
        .map(|c| c.foundry_fonts.families.len())
        .unwrap_or(FALLBACK_FONTS.len());
    let music_count = catalogs
        .as_ref()
        .map(|c| c.sound_library.music.len())
        .unwrap_or(0);
    let sfx_count = catalogs
        .as_ref()
        .map(|c| c.sound_library.sounds.len())
        .unwrap_or(0);

    let counts = json!({
        "looks": LOOK_NAMES.len(),
        "moves": SHEETS.len(),
        "recipes": RECIPES.len(),
        "transitions": TRANSITIONS.len(),
        "effects": effects().len(),
        "presets": PRESETS.len(),
        "fonts": fonts_count,
        "media": media_count,
        "pieces": pieces_count,
        "templates": VIDEO_FORMATS.len(),
        "formats": FORMATS.len(),
        "stage_themes": themes_count,
        "music": music_count,
        "sfx": sfx_count,
        "stickers": DOODLE_KINDS.len(),
        "luts": BUILTIN_LUTS.len(),
        "techniques": TECHNIQUES.len(),
        "rules": RULES.len(),
    });
    let text = format!(
        "Library topics ({}): {}. Counts: moves ({}), recipes ({}), effects ({}), presets ({}), techniques ({}), rules ({}), media ({}).",
        MCP_LIBRARY_TOPICS.len(),
        MCP_LIBRARY_TOPICS.join(", "),
        SHEETS.len(),
        RECIPES.len(),
        effects().len(),
        PRESETS.len(),
        TECHNIQUES.len(),
        RULES.len(),
        media_count,
    );
    Ok(ToolResponse::ok(
        json!({ "topic": "summary", "topics": MCP_LIBRARY_TOPICS, "counts": counts }),
        text,
    )
    .with_next("library {\"topic\":\"op\"}"))
}

fn topic_looks(name: Option<&str>, search: &str) -> Result<ToolResponse, AgentError> {
    if let Some(wanted) = name {
        let spec = look_of(Some(wanted)).map_err(|e| AgentError::NotFound(e.to_string()))?;
        return Ok(ToolResponse::ok(
            json!({ "topic": "looks", "look": spec }),
            format!("Look \"{}\": {}", spec.name, spec.description),
        ));
    }
    let q = search.to_ascii_lowercase();
    let items: Vec<Value> = LOOK_NAMES
        .iter()
        .filter_map(|n| look_of(Some(n)).ok())
        .filter(|l| {
            q.is_empty()
                || l.name.to_ascii_lowercase().contains(&q)
                || l.description.to_ascii_lowercase().contains(&q)
        })
        .map(|l| json!({ "name": l.name, "description": l.description, "backdropKind": l.backdrop_kind, "palette": l.palette }))
        .collect();
    let names: Vec<&str> = items
        .iter()
        .filter_map(|v| v.get("name").and_then(Value::as_str))
        .collect();
    Ok(ToolResponse::ok(
        json!({ "topic": "looks", "looks": items }),
        format!("{} look(s): {}", items.len(), names.join(", ")),
    ))
}

fn topic_moves(
    svc: &AgentService,
    name: Option<&str>,
    search: &str,
) -> Result<ToolResponse, AgentError> {
    if name.is_some() || search.trim().is_empty() {
        let text = moves_library_text(name).map_err(|(message, near)| {
            AgentError::NotFound(match near.as_slice() {
                [] => message,
                near => format!("{message} Did you mean {}?", near.join(", ")),
            })
        })?;
        let data = match name.and_then(sheet_named) {
            Some(sheet) => json!({ "topic": "moves", "move": sheet.name }),
            None => json!({ "topic": "moves", "count": SHEETS.len() }),
        };
        return Ok(ToolResponse::ok(data, text));
    }

    let q = search.to_ascii_lowercase();
    let builtin: Vec<Value> = SHEETS
        .iter()
        .filter(|m| {
            m.name.to_ascii_lowercase().contains(&q)
                || m.about.to_ascii_lowercase().contains(&q)
                || m.fits.to_ascii_lowercase().contains(&q)
                || m.tags.iter().any(|t| t.to_ascii_lowercase().contains(&q))
        })
        .map(|m| json!({ "name": m.name, "tags": m.tags, "about": m.about, "fits": m.fits }))
        .collect();

    let bank_hits: Vec<Value> = if !q.is_empty() {
        load_catalogs(svc)
            .map(|cat| {
                cat.move_bank
                    .moves
                    .iter()
                    .filter(|m| {
                        m.what.to_ascii_lowercase().contains(&q)
                            || m.section.to_ascii_lowercase().contains(&q)
                            || m.beat.to_ascii_lowercase().contains(&q)
                            || m.event.to_ascii_lowercase().contains(&q)
                            || m.sound.to_ascii_lowercase().contains(&q)
                    })
                    .take(10)
                    .map(|m| {
                        json!({
                            "id": m.id,
                            "ref": m.ref_id,
                            "at": m.at,
                            "section": m.section,
                            "beat": m.beat,
                            "what": m.what,
                            "kino": m.kino,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    Ok(ToolResponse::ok(
        json!({ "topic": "moves", "moves": builtin, "bankMatches": bank_hits }),
        format!(
            "{} built-in move(s){}.",
            builtin.len(),
            if bank_hits.is_empty() {
                String::new()
            } else {
                format!(", {} move-bank match(es)", bank_hits.len())
            }
        ),
    ))
}

fn topic_recipes(name: Option<&str>, search: &str) -> Result<ToolResponse, AgentError> {
    if let Some(wanted) = name.filter(|name| !transition_names().contains(name)) {
        let recipe = recipe_of(wanted).map_err(|e| AgentError::NotFound(e.to_string()))?;
        let about = describe(recipe);
        let mut lines = vec![format!(
            "recipe {} ({}): {}",
            recipe.name, recipe.group, recipe.about
        )];
        let copy = about.get("copy").and_then(Value::as_object);
        for (key, says) in copy.into_iter().flatten() {
            lines.push(format!("  {key}: {}", says.as_str().unwrap_or_default()));
        }
        if let Some(media) = about.get("media").and_then(Value::as_str) {
            lines.push(format!(
                "  media: {media}; an imported picture or video by name"
            ));
        }
        return Ok(ToolResponse::ok(
            json!({ "topic": "recipes", "recipe": about }),
            lines.join("\n"),
        ));
    }
    let q = search.to_ascii_lowercase();
    let found = |words: &[&str]| {
        q.is_empty()
            || words
                .iter()
                .any(|word| word.to_ascii_lowercase().contains(&q))
    };
    let items: Vec<Value> = RECIPES
        .iter()
        .filter(|recipe| found(&[recipe.name, recipe.group, recipe.about]))
        .map(|recipe| Value::Object(describe(recipe)))
        .collect();
    let lines: Vec<String> = items
        .iter()
        .map(|item| {
            let copy = item["copy"].as_object().into_iter().flatten();
            let copy: Vec<&str> = copy.map(|(key, _)| key.as_str()).collect();
            let word = |key: &str| item[key].as_str().unwrap_or_default().to_string();
            format!(
                "{} {{{}}}: {}",
                word("name"),
                copy.join(", "),
                word("about")
            )
        })
        .collect();
    Ok(ToolResponse::ok(
        json!({ "topic": "recipes", "recipes": items }),
        format!("{} recipe(s).\n{}", items.len(), lines.join("\n")),
    ))
}

fn topic_transitions(search: &str) -> Result<ToolResponse, AgentError> {
    let q = search.to_ascii_lowercase();
    let found: Vec<(&str, &str)> = TRANSITIONS
        .iter()
        .copied()
        .filter(|(name, _)| q.is_empty() || name.contains(&q))
        .collect();
    let items: Vec<Value> = found
        .iter()
        .map(|(name, about)| json!({ "name": name, "description": about }))
        .collect();
    let lines: Vec<String> = found
        .iter()
        .map(|(n, about)| format!("{n}: {about}"))
        .collect();
    Ok(ToolResponse::ok(
        json!({ "topic": "transitions", "transitions": items }),
        format!("{} transition(s).\n{}", items.len(), lines.join("\n")),
    ))
}

fn topic_effects(name: Option<&str>, search: &str) -> Result<ToolResponse, AgentError> {
    let all = effects();
    if name.is_some_and(|n| n.eq_ignore_ascii_case(PROGRAM_EFFECT)) {
        return Ok(ToolResponse::ok(
            json!({ "topic": "effects", "effect": PROGRAM_EFFECT }),
            PROGRAMS_MD.to_string(),
        ));
    }
    if let Some(wanted) = name {
        if let Some(def) = all
            .iter()
            .find(|e| e.key.eq_ignore_ascii_case(wanted) || e.label.eq_ignore_ascii_case(wanted))
        {
            let mut text = format!(
                "Effect {} ({}) [{}]. Settings go in add_animation parameters:",
                def.key, def.label, def.group
            );
            for param in &def.parameters {
                text.push('\n');
                text.push_str(&effect_param_line(param));
            }
            let call = json!({ "ops": [{
                "op": "add_animation", "layer": "L1", "effect": def.key, "parameters": {}
            }] });
            return Ok(
                ToolResponse::ok(json!({ "topic": "effects", "effect": def }), text)
                    .with_next(format!("edit {call}")),
            );
        }
        return Err(AgentError::NotFound(format!(
            "Unknown effect \"{wanted}\"."
        )));
    }

    let q = search.to_ascii_lowercase();
    let found: Vec<_> = all
        .iter()
        .filter(|e| {
            q.is_empty()
                || e.key.to_ascii_lowercase().contains(&q)
                || e.label.to_ascii_lowercase().contains(&q)
                || e.group.to_ascii_lowercase().contains(&q)
        })
        .collect();
    let keys: Vec<&str> = found.iter().map(|e| e.key.as_str()).collect();
    let items: Vec<Value> = found
        .iter()
        .map(|e| json!({ "key": e.key, "label": e.label, "group": e.group, "kind": e.kind }))
        .collect();
    Ok(ToolResponse::ok(
        json!({
            "topic": "effects",
            "groups": EFFECT_GROUPS,
            "effects": items,
            "effectPresets": effect_presets().len(),
        }),
        format!(
            "{} effect(s) across {} groups: {}",
            items.len(),
            EFFECT_GROUPS.len(),
            keys.join(", ")
        ),
    ))
}

/// One setting as an agent sends it: name, type or choices, range and default.
fn effect_param_line(param: &EffectParamSchema) -> String {
    let kind = if param.options.is_empty() {
        format!("{:?}", param.param_type).to_ascii_lowercase()
    } else {
        let values: Vec<&str> = param.options.iter().map(|(v, _)| v.as_str()).collect();
        values.join("|")
    };
    let mut line = format!("{}: {kind}", param.name);
    match (param.min, param.max) {
        (Some(min), Some(max)) => line.push_str(&format!(" {min} to {max}")),
        (Some(min), None) => line.push_str(&format!(" from {min}")),
        (None, Some(max)) => line.push_str(&format!(" up to {max}")),
        (None, None) => {}
    }
    if !param.unit.is_empty() {
        line.push_str(&format!(" {}", param.unit));
    }
    let default = param.default.to_string();
    if !param.default.is_null() && default.len() <= 40 {
        line.push_str(&format!(", default {default}"));
    }
    line
}

fn topic_presets(name: Option<&str>, search: &str) -> Result<ToolResponse, AgentError> {
    let defs = preset_definitions();
    if let Some(wanted) = name
        && let Some(def) = defs
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(wanted) || p.name.eq_ignore_ascii_case(wanted))
    {
        return Ok(ToolResponse::ok(
            json!({ "topic": "presets", "preset": def }),
            format!("Preset {} ({}) [{}]", def.id, def.name, def.group),
        ));
    }

    let q = search.to_ascii_lowercase();
    let items: Vec<Value> = PRESETS
        .iter()
        .filter(|(id, label, kind)| {
            q.is_empty()
                || id.to_ascii_lowercase().contains(&q)
                || label.to_ascii_lowercase().contains(&q)
                || kind.to_ascii_lowercase().contains(&q)
        })
        .map(|(id, label, kind)| json!({ "id": id, "name": label, "kind": kind }))
        .collect();
    Ok(ToolResponse::ok(
        json!({ "topic": "presets", "presets": items, "catalogCount": defs.len() }),
        format!("{} animation preset(s).", items.len()),
    ))
}

/// One listed face family: bundled with kino, a foundry's, or a Google one set_font downloads.
struct FontRow {
    family: String,
    /// "kino" (bundled), the foundry's name, or "Google".
    from: String,
    category: String,
    classes: Vec<String>,
    weights: Vec<u16>,
}

impl FontRow {
    fn new(
        family: &str,
        from: &str,
        category: &str,
        stored: Vec<String>,
        mut weights: Vec<u16>,
    ) -> Self {
        let mut classes = crate::fontsource::class_tags_of(family, category);
        classes.extend(stored);
        classes.sort();
        classes.dedup();
        weights.sort_unstable();
        weights.dedup();
        Self {
            family: family.to_string(),
            from: from.to_string(),
            category: category.to_string(),
            classes,
            weights,
        }
    }

    /// Whether one search word names this family, or its look: class, weight or width.
    fn answers(&self, word: &str) -> bool {
        let class = |tag: &str| self.classes.iter().any(|c| c == tag);
        let heaviest = self.weights.last().copied().unwrap_or(400);
        let lightest = self.weights.first().copied().unwrap_or(400);
        let named = self.family.to_lowercase().contains(word) || self.from.to_lowercase() == word;
        named
            || match word {
                "heavy" | "black" => class("heavy") || heaviest >= 800,
                "bold" => class("heavy") || heaviest >= 700,
                "light" | "thin" => lightest <= 300,
                "sans" | "sans-serif" => class("sans") || self.category == "sans-serif",
                "serif" => class("serif") || self.category == "serif",
                // Headline faces: drawn for display, or heavy.
                "display" | "headline" | "title" => class("display") || class("heavy"),
                _ => crate::fontsource::class_word(word).is_some_and(class),
            }
    }

    fn line(&self) -> String {
        let weights = match (self.weights.first(), self.weights.last()) {
            (Some(a), Some(b)) if a != b => format!("{a}-{b}"),
            (Some(a), _) => a.to_string(),
            _ => String::new(),
        };
        let from = match self.from.as_str() {
            "kino" => "kino",
            "Google" => "Google",
            _ => {
                return format!(
                    "{} [{}, OFL]: {} {weights}",
                    self.family,
                    self.from,
                    self.classes.join(" ")
                );
            }
        };
        format!(
            "{} [{from}]: {} {weights}",
            self.family,
            self.classes.join(" ")
        )
    }
}

/// The faces a search finds, each with the search words it answers: the ones that answer every
/// word, else the ones that answer most. The family named comes first; faces alike in this keep
/// their order (kino's own, then foundries, then Google's).
fn rank_fonts<'a, 'w>(
    rows: &'a [FontRow],
    q: &str,
    words: &[&'w str],
) -> Vec<(&'a FontRow, Vec<&'w str>)> {
    let named = |row: &FontRow| row.family.to_lowercase() == q;
    let mut found: Vec<(&FontRow, Vec<&str>)> = rows
        .iter()
        .map(|row| {
            let met = (words.iter().copied())
                .filter(|word| named(row) || row.answers(word))
                .collect();
            (row, met)
        })
        .collect();
    let whole = found.iter().any(|(_, met)| met.len() == words.len());
    found.retain(|(_, met)| !met.is_empty() && (!whole || met.len() == words.len()));
    found.sort_by_key(|(row, met)| (!named(row), std::cmp::Reverse(met.len())));
    found
}

/// Lines in one fonts answer.
const FONT_LINES: usize = 24;

async fn topic_fonts(svc: &AgentService, search: &str) -> Result<ToolResponse, AgentError> {
    let mut rows = vec![
        FontRow::new(
            "Inter",
            "kino",
            "sans-serif",
            Vec::new(),
            vec![400, 500, 600, 700],
        ),
        FontRow::new(
            "Montserrat",
            "kino",
            "sans-serif",
            Vec::new(),
            vec![400, 500, 600, 700],
        ),
        FontRow::new("Noto Serif", "kino", "serif", Vec::new(), vec![400, 700]),
    ];
    if let Some(cat) = load_catalogs(svc) {
        rows.extend(cat.foundry_fonts.families.iter().map(|f| {
            let weights = f.faces.iter().map(|face| face.weight).collect();
            FontRow::new(
                &f.family,
                &f.foundry,
                &f.category,
                f.classes.clone(),
                weights,
            )
        }));
    }
    let own = rows.len();
    let downloads = crate::font_catalog::downloads_on(svc);
    let (google, _) = crate::fontsource::catalog_list(&svc.config().data_dir, downloads).await;
    for f in google.iter() {
        let text = |key: &str| f[key].as_str().unwrap_or_default();
        if rows
            .iter()
            .any(|row| row.family.eq_ignore_ascii_case(text("family")))
        {
            continue;
        }
        let list = |key: &str| f[key].as_array().into_iter().flatten();
        let classes = list("classes")
            .filter_map(|c| c.as_str().map(str::to_string))
            .collect();
        let weights = list("weights")
            .filter_map(|w| w.as_u64().map(|w| w as u16))
            .collect();
        rows.push(FontRow::new(
            text("family"),
            "Google",
            text("category"),
            classes,
            weights,
        ));
    }
    let q = search.trim().to_lowercase();
    let words: Vec<&str> = q
        .split([' ', ','])
        .filter(|word| !matches!(*word, "" | "font" | "fonts" | "typeface" | "face"))
        .collect();
    let total = rows.len();
    let google_total = total - own;
    let ranked = rank_fonts(&rows, &q, &words);
    let found: Vec<&FontRow> = if words.is_empty() {
        rows.iter().take(own).collect()
    } else {
        ranked.iter().map(|(row, _)| *row).collect()
    };
    let partly = (ranked.first()).is_some_and(|(_, met)| met.len() < words.len());
    let listed: Vec<String> = if words.is_empty() {
        vec![
            found
                .iter()
                .map(|row| row.family.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        ]
    } else {
        ranked
            .iter()
            .take(FONT_LINES)
            .map(|(row, met)| match partly {
                true => format!("{} ({})", row.line(), met.join(", ")),
                false => row.line(),
            })
            .collect()
    };
    let shown = if words.is_empty() {
        found.len()
    } else {
        found.len().min(FONT_LINES)
    };
    let head = if words.is_empty() {
        let more = match google_total {
            0 => String::new(),
            n => format!(
                " Also {n} Google families: search a name or a look (condensed, heavy, serif, mono, script, wide)."
            ),
        };
        format!("{shown} kino and foundry font families.{more}")
    } else if found.is_empty() {
        let offline = match google_total {
            0 => " Google's list is not on this computer (downloads are off).",
            _ => "",
        };
        format!(
            "No font family matches \"{q}\".{offline} Look words: condensed, heavy, bold, light, serif, sans, slab, mono, script, wide, display, rounded, pixel."
        )
    } else if partly {
        format!(
            "No font family matches every word of \"{q}\". The {shown} nearest, with the words each one matches:"
        )
    } else {
        format!(
            "{} font family match(es) for \"{q}\"{}.",
            found.len(),
            if found.len() > shown {
                format!(", first {shown}")
            } else {
                String::new()
            }
        )
    };
    let mut lines = vec![head];
    lines.extend(listed);
    lines.push(
        "set_font {layerIds, family, weight} downloads a catalog font when needed.".to_string(),
    );
    let items: Vec<Value> = found
        .iter()
        .take(50)
        .map(|row| {
            json!({ "family": row.family, "from": row.from, "category": row.category,
                "classes": row.classes, "weights": row.weights })
        })
        .collect();
    Ok(ToolResponse::ok(
        json!({ "topic": "fonts", "fonts": items, "total": total }),
        lines.join("\n"),
    ))
}

fn topic_pieces(svc: &AgentService, search: &str) -> Result<ToolResponse, AgentError> {
    let q = search.to_ascii_lowercase();
    let pieces = svc.pieces().list()?;
    let items: Vec<Value> = pieces
        .iter()
        .filter(|p| {
            q.is_empty()
                || p.piece.name.to_ascii_lowercase().contains(&q)
                || p.piece.description.to_ascii_lowercase().contains(&q)
        })
        .take(50)
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.piece.name,
                "description": p.piece.description,
                "kind": p.piece.kind,
                "savedAt": p.saved_at,
                "line": kino_store::piece_line(&p.piece),
            })
        })
        .collect();
    Ok(ToolResponse::ok(
        json!({ "topic": "pieces", "pieces": items, "total": pieces.len() }),
        format!("{} saved piece(s).", items.len()),
    ))
}

async fn topic_templates(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
    search: &str,
) -> Result<ToolResponse, AgentError> {
    let q = search.to_ascii_lowercase();
    let blueprints: Vec<Value> = VIDEO_FORMATS
        .iter()
        .filter(|f| q.is_empty() || f.name.contains(&q) || f.look.contains(&q))
        .map(|f| {
            json!({
                "name": f.name, "title": f.title, "aspects": f.aspects, "length": f.length,
                "look": f.look, "about": f.about,
            })
        })
        .collect();

    let mut scene_templates = Vec::new();
    let pid = crate::call_target::call_project(svc, input, caller);
    if let Some(id) = pid
        && let Ok(Some(entry)) = svc.store().get_project_readonly(&id).await
    {
        for scene in &entry.document.scenes {
            if let Some(tpl) = &scene.template {
                scene_templates.push(json!({
                    "sceneId": scene.id,
                    "sceneName": scene.name,
                    "template": tpl,
                }));
            }
        }
    }

    Ok(ToolResponse::ok(
        json!({
            "topic": "templates",
            "blueprints": blueprints,
            "sceneTemplates": scene_templates,
        }),
        format!(
            "{} video blueprint(s), {} project scene template(s).",
            blueprints.len(),
            scene_templates.len()
        ),
    ))
}

fn topic_formats(name: Option<&str>, search: &str) -> Result<ToolResponse, AgentError> {
    let videos = video_formats_text(name).map_err(AgentError::NotFound)?;
    if let Some(name) = name {
        return Ok(ToolResponse::ok(
            json!({ "topic": "formats", "format": name }),
            videos,
        ));
    }
    let q = search.to_ascii_lowercase();
    let presets: Vec<Value> = FORMATS
        .iter()
        .filter(|f| {
            q.is_empty()
                || f.id.to_ascii_lowercase().contains(&q)
                || f.label.to_ascii_lowercase().contains(&q)
                || f.aspect.to_ascii_lowercase().contains(&q)
        })
        .map(|f| {
            json!({
                "id": f.id,
                "label": f.label,
                "width": f.width,
                "height": f.height,
                "aspect": f.aspect,
                "orientation": f.orientation,
            })
        })
        .collect();
    let aspects: Vec<Value> = VIDEO_ASPECTS
        .iter()
        .map(|a| json!({ "id": a.id, "w": a.w, "h": a.h }))
        .collect();
    let resolutions: Vec<Value> = VIDEO_RESOLUTIONS
        .iter()
        .map(|r| json!({ "id": r.id, "shortSide": r.short_side }))
        .collect();
    let slots: Vec<Value> = NAMED_SLOTS
        .iter()
        .map(|(name, range)| json!({ "name": name, "range": range }))
        .collect();

    Ok(ToolResponse::ok(
        json!({
            "topic": "formats",
            "formats": presets,
            "aspects": aspects,
            "resolutions": resolutions,
            "slots": slots,
        }),
        format!(
            "{videos}\n{} frame size(s), {} aspect ratio(s), {} slot(s).",
            presets.len(),
            aspects.len(),
            slots.len()
        ),
    ))
}

fn topic_stage_themes(name: Option<&str>, search: &str) -> Result<ToolResponse, AgentError> {
    let themes = builtin_stage_themes();
    if let Some(wanted) = name {
        if let Some(found) = themes
            .iter()
            .find(|t| t.id.eq_ignore_ascii_case(wanted) || t.name.eq_ignore_ascii_case(wanted))
        {
            return Ok(ToolResponse::ok(
                json!({ "topic": "stage_themes", "theme": found }),
                format!("Stage theme {} ({})", found.id, found.name),
            ));
        }
        return Err(AgentError::NotFound(format!(
            "Unknown stage theme \"{wanted}\"."
        )));
    }
    let q = search.to_ascii_lowercase();
    let items: Vec<Value> = themes
        .iter()
        .filter(|t| {
            q.is_empty()
                || t.id.to_ascii_lowercase().contains(&q)
                || t.name.to_ascii_lowercase().contains(&q)
        })
        .map(|t| {
            json!({
                "id": t.id,
                "name": t.name,
                "mode": t.mode,
                "easterEgg": t.easter_egg,
            })
        })
        .collect();
    let docks: Vec<Value> = DOCK_LAYOUTS
        .iter()
        .map(|d| json!({ "id": d.id.as_str(), "name": d.label }))
        .collect();

    Ok(ToolResponse::ok(
        json!({ "topic": "stage_themes", "stageThemes": items, "dockLayouts": docks }),
        format!(
            "{} stage theme(s), {} dock layout(s).",
            items.len(),
            docks.len()
        ),
    ))
}

fn topic_stickers(svc: &AgentService, search: &str) -> Result<ToolResponse, AgentError> {
    let q = search.to_ascii_lowercase();
    let doodles: Vec<Value> = DOODLE_KINDS
        .iter()
        .filter(|d| q.is_empty() || d.to_ascii_lowercase().contains(&q))
        .map(|d| json!({ "kind": d, "type": "procedural-doodle" }))
        .collect();

    let media_stickers: Vec<Value> = svc
        .media()
        .read_all_records()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| {
            let probe = r
                .name
                .as_deref()
                .or(r.mime.as_deref())
                .unwrap_or(&r.id)
                .to_ascii_lowercase();
            let is_graphic = probe.ends_with(".svg")
                || probe.ends_with(".riv")
                || probe.ends_with(".png")
                || probe.ends_with(".webp")
                || probe.contains("svg");
            is_graphic && (q.is_empty() || probe.contains(&q))
        })
        .take(30)
        .map(|r| {
            let probe = r.name.as_deref().or(r.mime.as_deref()).unwrap_or(&r.id);
            json!({
                "id": r.id,
                "name": r.name,
                "kind": describe_media_kind(probe),
            })
        })
        .collect();

    Ok(ToolResponse::ok(
        json!({
            "topic": "stickers",
            "doodles": doodles,
            "mediaStickers": media_stickers,
        }),
        format!(
            "{} procedural doodle sticker(s), {} graphic/animated-vector media item(s).",
            doodles.len(),
            media_stickers.len()
        ),
    ))
}

fn topic_luts(search: &str) -> Result<ToolResponse, AgentError> {
    let q = search.to_ascii_lowercase();
    let items: Vec<Value> = BUILTIN_LUTS
        .iter()
        .filter(|(id, desc)| {
            q.is_empty()
                || id.to_ascii_lowercase().contains(&q)
                || desc.to_ascii_lowercase().contains(&q)
        })
        .map(|(id, desc)| json!({ "id": id, "description": desc }))
        .collect();
    Ok(ToolResponse::ok(
        json!({ "topic": "luts", "luts": items }),
        format!("{} built-in 3D LUT(s).", items.len()),
    ))
}

fn topic_techniques(name: Option<&str>, search: &str) -> Result<ToolResponse, AgentError> {
    if let Some(wanted) = name {
        if let Some(t) = TECHNIQUES
            .iter()
            .find(|t| t.tag.eq_ignore_ascii_case(wanted))
        {
            return Ok(ToolResponse::ok(
                json!({
                    "topic": "techniques",
                    "technique": {
                        "tag": t.tag,
                        "group": t.group,
                        "line": t.line,
                        "fits": t.fits,
                        "detect": t.detect,
                        "deal": t.deal,
                    }
                }),
                format!(
                    "Technique {} [{}]: {} (fits: {})",
                    t.tag, t.group, t.line, t.fits
                ),
            ));
        }
        return Err(AgentError::NotFound(format!(
            "Unknown technique \"{wanted}\"."
        )));
    }

    let q = search.to_ascii_lowercase();
    let items: Vec<Value> = TECHNIQUES
        .iter()
        .filter(|t| {
            q.is_empty()
                || t.tag.to_ascii_lowercase().contains(&q)
                || t.group.to_ascii_lowercase().contains(&q)
                || t.line.to_ascii_lowercase().contains(&q)
        })
        .map(|t| {
            json!({
                "tag": t.tag,
                "group": t.group,
                "line": t.line,
                "fits": t.fits,
            })
        })
        .collect();
    Ok(ToolResponse::ok(
        json!({
            "topic": "techniques",
            "techniques": items,
            "deckCards": DECK_TECHNIQUES,
        }),
        format!(
            "{} technique(s), {} creative deck card(s).",
            items.len(),
            DECK_TECHNIQUES.len()
        ),
    ))
}

/// The long rules behind some fields (light, blur, pen, cut-outs, ...), each named page with its
/// recipes.
fn field_pages() -> impl Iterator<Item = (&'static str, &'static str)> {
    include_str!("field_pages.md")
        .split("\n## ")
        .skip(1)
        .filter_map(|page| page.split_once(": ").map(|(name, _)| (name, page)))
}

fn field_page(wanted: &str) -> Option<&'static str> {
    let wanted = wanted.replace('_', "-");
    field_pages()
        .find(|(name, _)| name.eq_ignore_ascii_case(&wanted))
        .map(|(_, page)| page)
}

/// A page whole, or only its lines that hold the searched word.
fn page_parts(page: &str, search: &str) -> String {
    let word = search.trim().to_ascii_lowercase();
    let mut lines = page.trim().lines();
    let title = lines.next().unwrap_or_default();
    let found: Vec<&str> = lines
        .filter(|line| !line.is_empty() && line.to_ascii_lowercase().contains(&word))
        .collect();
    if word.is_empty() || found.is_empty() {
        return page.trim().to_string();
    }
    format!("{title}\n{}", found.join("\n"))
}

fn topic_rules(
    input: &Value,
    name: Option<&str>,
    search: &str,
) -> Result<ToolResponse, AgentError> {
    if let Some(wanted) = name {
        if let Some(rule) = RULES.iter().find(|r| r.code.eq_ignore_ascii_case(wanted)) {
            return Ok(ToolResponse::ok(
                json!({
                    "topic": "rules",
                    "rule": {
                        "code": rule.code,
                        "severity": format!("{:?}", rule.severity).to_ascii_lowercase(),
                        "needsPixels": rule.needs_pixels,
                        "finalOnly": rule.final_only,
                        "taste": rule.taste,
                        "summary": rule.summary,
                    }
                }),
                format!("Rule {} [{:?}]: {}", rule.code, rule.severity, rule.summary),
            ));
        }
        if let Some(page) = field_page(wanted) {
            return Ok(ToolResponse::ok(
                json!({ "topic": "rules", "page": wanted }),
                page_parts(page, search),
            ));
        }
        return Err(AgentError::NotFound(format!(
            "Unknown rule or page \"{wanted}\". Pages: {}. Rules: library {{topic:\"rules\", search:\"<word>\"}}.",
            field_pages()
                .map(|(name, _)| name)
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }

    let q = search.to_ascii_lowercase();
    let sev_filter = input
        .get("severity")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    let pixels_only = input.get("pixels").and_then(Value::as_bool);
    let taste_only = input.get("taste").and_then(Value::as_bool);

    let items: Vec<Value> = RULES
        .iter()
        .filter(|r| !r.unlisted)
        .filter(|r| {
            q.is_empty()
                || r.code.to_ascii_lowercase().contains(&q)
                || r.summary.to_ascii_lowercase().contains(&q)
        })
        .filter(|r| {
            sev_filter
                .as_deref()
                .is_none_or(|s| format!("{:?}", r.severity).eq_ignore_ascii_case(s))
        })
        .filter(|r| pixels_only.is_none_or(|p| r.needs_pixels == p))
        .filter(|r| taste_only.is_none_or(|t| r.taste == t))
        .map(|r| {
            json!({
                "code": r.code,
                "severity": format!("{:?}", r.severity).to_ascii_lowercase(),
                "needsPixels": r.needs_pixels,
                "finalOnly": r.final_only,
                "taste": r.taste,
                "summary": r.summary,
            })
        })
        .collect();

    Ok(ToolResponse::ok(
        json!({ "topic": "rules", "rules": items, "total": RULES.len() }),
        format!(
            "{} quality rule(s) matched (of {} total).",
            items.len(),
            RULES.len()
        ),
    ))
}

/// Each op's row in the field sheet: its fields, then the row's note without its brackets.
fn op_rows() -> &'static BTreeMap<String, (String, String)> {
    static MAP: OnceLock<BTreeMap<String, (String, String)>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = BTreeMap::new();
        for line in OP_FIELDS_MD.lines() {
            let Some((body, note)) = line
                .trim()
                .strip_prefix("- `")
                .and_then(|rest| rest.split_once('`'))
            else {
                continue;
            };
            let op_name: String = body
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !op_name.is_empty() && body.contains('{') {
                let note = note.trim();
                let note = note
                    .strip_prefix('(')
                    .and_then(|n| n.strip_suffix(')'))
                    .unwrap_or(note);
                map.entry(op_name)
                    .or_insert_with(|| (body.to_string(), note.to_string()));
            }
        }
        map
    })
}

/// One useful example of every op `edit` takes.
fn op_examples() -> &'static BTreeMap<String, Value> {
    static MAP: OnceLock<BTreeMap<String, Value>> = OnceLock::new();
    MAP.get_or_init(|| {
        serde_json::from_str::<Vec<Value>>(include_str!("op_examples.json"))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|op| Some((op["op"].as_str()?.to_string(), op)))
            .collect()
    })
}

/// The ops that take a field called `name`, for one who knows what to set but not the op that sets
/// it ("rhythm", "set_rhythm"). None for a field many ops have: it tells nothing. A value or a
/// word of a row's note is no field.
pub(crate) fn ops_with_field(name: &str) -> Vec<&'static str> {
    let name = name.strip_prefix("set_").unwrap_or(name);
    let has = |fields: &str| {
        fields
            .split(['{', ','])
            .flat_map(|part| part.split(" | "))
            .filter_map(|part| part.split(['?', ':', '}']).next())
            .any(|field| field.trim() == name)
    };
    let mut found = Vec::new();
    for (op, (fields, _)) in op_rows() {
        if has(fields.trim_start_matches(op.as_str())) {
            found.push(op.as_str());
        }
    }
    if found.len() > 3 { Vec::new() } else { found }
}

/// " Ops named like it: make_sound, place_sounds." for a field that is a word of other ops' names:
/// one of them may be what was meant. "" without one.
pub(crate) fn ops_named_like(name: &str) -> String {
    let one = |word: &str| word.strip_suffix('s').unwrap_or(word).to_string();
    let name = one(name.strip_prefix("set_").unwrap_or(name));
    let alike: Vec<String> = all_known_ops()
        .iter()
        .filter(|op| op.split('_').any(|part| one(part) == name))
        .take(6)
        .cloned()
        .collect();
    if alike.is_empty() {
        String::new()
    } else {
        format!(" Ops named like it: {}.", alike.join(", "))
    }
}

/// What a number that counts is, for one who looks for an op of that name.
const COUNTER_HELP: &str = "a number that counts is one text layer with a counter animation:\nadd_animation {layer, animation:{kind:\"counter\", from?:0, to, step?:1, start?, duration?:1, easing?:\"smooth\"}}\nthe layer's own text is the format: \"$1,234.50\", \"0042\", \"87%\" keep their signs, zeros, separators and decimals; every digit gets the same width, so nothing shakes; where the count of digits grows (9 to 10), textAlign \"left\" or \"right\" keeps the others in place. The move `count-up {layer | value, label?}` adds the fade and a label.";
const COUNTER_CALL: &str = "edit {\"ops\":[{\"op\":\"add_animation\",\"layer\":\"<text layer>\",\"animation\":{\"kind\":\"counter\",\"from\":0,\"to\":100,\"duration\":1.5,\"easing\":\"ease-out\"}}]}";

fn topic_op(name: Option<&str>, search: &str) -> Result<ToolResponse, AgentError> {
    let all_ops = all_known_ops();
    if let Some(wanted) = name {
        let Some(matched) = known_op(wanted) else {
            if ["counter", "count", "number", "countdown"].contains(&wanted) {
                return Ok(ToolResponse::ok(
                    json!({ "topic": "op", "op": "add_animation" }),
                    COUNTER_HELP,
                )
                .with_next(COUNTER_CALL));
            }
            let setters = ops_with_field(wanted);
            if let Some(first) = setters.first() {
                let field = wanted.strip_prefix("set_").unwrap_or(wanted);
                let mut text = format!("{field} is a field, set by:");
                for op in &setters {
                    text.push_str(&format!("\n{}", op_rows()[*op].0));
                    if let Some(example) = op_examples().get(*op) {
                        text.push_str(&format!("\n  edit {}", json!({ "ops": [example] })));
                    }
                }
                let alike = ops_named_like(wanted);
                if !alike.is_empty() {
                    text.push_str(&format!("\n{}", alike.trim_start()));
                }
                let data = json!({ "topic": "op", "field": field, "ops": setters });
                return Ok(ToolResponse::ok(data, text)
                    .with_next(format!("library {{topic:\"op\", name:\"{first}\"}}")));
            }
            // The guides name moves beside ops; its sheet has the call.
            if sheet_named(wanted).is_some() {
                return Ok(ToolResponse::ok(
                    json!({ "topic": "moves", "move": wanted }),
                    moves_library_text(Some(wanted)).unwrap_or_default(),
                ));
            }
            let near = closest(wanted, all_ops, 3);
            let hint = if near.is_empty() {
                String::new()
            } else {
                format!(" Did you mean {}?", near.join(", "))
            };
            return Err(AgentError::NotFound(format!(
                "Unknown operation \"{wanted}\".{hint}"
            )));
        };
        let (sig, note) = op_rows()
            .get(matched)
            .cloned()
            .unwrap_or_else(|| (format!("{matched} {{scene?, layer?, ...}}"), String::new()));
        let example = op_examples()
            .get(matched)
            .cloned()
            .unwrap_or_else(|| json!({ "op": matched }));
        let help = scene_op_help(matched)
            .or_else(|| crate::reach_ops::help(matched))
            .or_else(|| crate::layout_ops::help(matched));
        let kind = match runner(matched) {
            Some(Runner::Block | Runner::Layout | Runner::Footage) => "block",
            _ if help.is_some() => "block",
            _ => "engine",
        };
        // The answer's next line is the example, ready to send.
        let mut text = sig.clone();
        for more in [note.as_str(), help.unwrap_or("")] {
            if !more.is_empty() {
                text.push('\n');
                text.push_str(more);
            }
        }
        let next = format!("edit {}", json!({ "ops": [example] }));
        return Ok(ToolResponse::ok(
            json!({
                "topic": "op",
                "name": matched,
                "kind": kind,
                "signature": sig,
                "example": example,
            }),
            text,
        )
        .with_next(next));
    }

    let q = search.to_ascii_lowercase();
    let matched: Vec<&str> = all_ops
        .iter()
        .map(String::as_str)
        .filter(|op| q.is_empty() || op.contains(&q))
        .collect();
    let next_op = matched.first().copied().unwrap_or("add_layer");
    Ok(ToolResponse::ok(
        json!({ "topic": "op", "ops": matched }),
        format!("{} operation(s): {}", matched.len(), matched.join(", ")),
    )
    .with_next(format!(
        "library {}",
        json!({ "topic": "op", "name": next_op })
    )))
}

fn topic_blocks(search: &str) -> Result<ToolResponse, AgentError> {
    let q = search.to_ascii_lowercase();
    let looks: Vec<&str> = LOOK_NAMES
        .iter()
        .copied()
        .filter(|n| q.is_empty() || n.to_ascii_lowercase().contains(&q))
        .collect();
    let recipes: Vec<&str> = recipe_names()
        .into_iter()
        .filter(|n| q.is_empty() || n.to_ascii_lowercase().contains(&q))
        .collect();
    let moves: Vec<String> = SHEETS
        .iter()
        .map(|m| m.name.clone())
        .filter(|n| q.is_empty() || n.to_ascii_lowercase().contains(&q))
        .collect();
    Ok(ToolResponse::ok(
        json!({
            "topic": "blocks",
            "looks": looks,
            "recipes": recipes,
            "moves": moves,
            "transitions": transition_names(),
        }),
        format!(
            "Blocks: {} look(s), {} recipe(s), {} move(s), {} transition(s).",
            looks.len(),
            recipes.len(),
            moves.len(),
            TRANSITIONS.len()
        ),
    ))
}

fn topic_easings(name: Option<&str>, search: &str) -> Result<ToolResponse, AgentError> {
    if let Some(wanted) = name {
        if let Some((n, desc)) = EASINGS.iter().find(|(n, _)| n.eq_ignore_ascii_case(wanted)) {
            return Ok(ToolResponse::ok(
                json!({ "topic": "easings", "name": n, "description": desc }),
                format!("Easing {n}: {desc}"),
            ));
        }
        return match EasingSpec::from_value(&json!(wanted)) {
            Ok(EasingSpec::CubicBezier(curve)) => Ok(ToolResponse::ok(
                json!({ "topic": "easings", "name": wanted, "curve": curve }),
                format!("Easing {wanted}: the curve {}", json!(curve)),
            )),
            Ok(EasingSpec::Named(n)) => Ok(ToolResponse::ok(
                json!({ "topic": "easings", "name": n }),
                format!("Easing {wanted}: the same as {n}"),
            )),
            Err(message) => Err(AgentError::NotFound(message.to_string())),
        };
    }
    let q = search.to_ascii_lowercase();
    let found: Vec<&(&str, &str)> = EASINGS
        .iter()
        .filter(|(n, d)| {
            q.is_empty()
                || n.to_ascii_lowercase().contains(&q)
                || d.to_ascii_lowercase().contains(&q)
        })
        .collect();
    let items: Vec<Value> = found
        .iter()
        .map(|(n, d)| json!({ "name": n, "description": d }))
        .collect();
    let names: Vec<&str> = found.iter().map(|(n, _)| *n).collect();
    Ok(ToolResponse::ok(
        json!({ "topic": "easings", "easings": items }),
        format!(
            "{}\nAn easing is {EASING_FORMS}",
            if names.is_empty() {
                format!("No kino easing has \"{search}\" in it.")
            } else {
                names.join(", ")
            }
        ),
    ))
}

fn topic_text_effects(search: &str) -> Result<ToolResponse, AgentError> {
    let q = search.to_ascii_lowercase();
    let presets: Vec<&str> = PRESETS
        .iter()
        .map(|(id, _, _)| *id)
        .filter(|p| {
            let l = p.to_ascii_lowercase();
            (l.contains("text")
                || l.contains("type")
                || l.contains("word")
                || l.contains("char")
                || l.contains("fade"))
                && (q.is_empty() || l.contains(&q))
        })
        .collect();
    Ok(ToolResponse::ok(
        json!({ "topic": "text-effects", "presets": presets }),
        format!("{} text effect preset(s).", presets.len()),
    ))
}

fn topic_search(search: &str) -> Result<ToolResponse, AgentError> {
    let q = search.to_ascii_lowercase();
    let known = all_known_ops();
    let ops: Vec<&str> = known
        .iter()
        .map(String::as_str)
        .filter(|s| q.is_empty() || s.contains(&q))
        .take(15)
        .collect();
    let looks: Vec<&str> = LOOK_NAMES
        .iter()
        .copied()
        .filter(|s| q.is_empty() || s.to_ascii_lowercase().contains(&q))
        .take(10)
        .collect();
    let presets: Vec<&str> = PRESETS
        .iter()
        .map(|(id, _, _)| *id)
        .filter(|s| q.is_empty() || s.to_ascii_lowercase().contains(&q))
        .take(10)
        .collect();
    let rules: Vec<&str> = RULES
        .iter()
        .filter(|r| !r.unlisted)
        .filter(|r| {
            q.is_empty()
                || r.code.to_ascii_lowercase().contains(&q)
                || r.summary.to_ascii_lowercase().contains(&q)
        })
        .map(|r| r.code)
        .take(10)
        .collect();
    Ok(ToolResponse::ok(
        json!({
            "topic": "search",
            "query": search,
            "ops": ops,
            "looks": looks,
            "presets": presets,
            "rules": rules,
        }),
        format!(
            "Search \"{search}\": {} op(s), {} look(s), {} preset(s), {} rule(s).",
            ops.len(),
            looks.len(),
            presets.len(),
            rules.len()
        ),
    ))
}

fn cap_guide_text(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        return raw.trim_end().to_string();
    }
    let byte_end = raw
        .char_indices()
        .nth(max_chars)
        .map(|(i, _)| i)
        .unwrap_or(raw.len());
    let slice = &raw[..byte_end];
    let cut = slice.rfind('\n').unwrap_or(slice.len());
    format!(
        "{}\n... (truncated to stay concise)",
        slice[..cut].trim_end()
    )
}

const PROGRAM_NEXT: &str = "edit {\"ops\":[{\"op\":\"add_animation\",\"layer\":\"<layer>\",\"effect\":\"program\",\"code\":\"<WGSL>\"}]}";

fn topic_guide(name: Option<&str>) -> Result<ToolResponse, AgentError> {
    let guide_name = name.unwrap_or("workflow").to_ascii_lowercase();
    let (canonical, text, next) = match guide_name.as_str() {
        "direction" | "brief" => (
            "direction",
            cap_guide_text(GUIDE_DIRECTION_MD, GUIDE_MAX_CHARS),
            "notes {\"action\":\"brief\",\"fields\":{\"ask\":\"<what they typed>\"}}",
        ),
        "framing" | "crop" => (
            "framing",
            cap_guide_text(GUIDE_FRAMING_MD, GUIDE_MAX_CHARS),
            "look {\"mode\":\"source\"}",
        ),
        "recording" | "record" | "screen" => (
            "recording",
            cap_guide_text(GUIDE_RECORDING_MD, GUIDE_MAX_CHARS),
            "project {\"action\":\"record\",\"options\":{\"step\":\"windows\"}}",
        ),
        "lip-sync" | "lip_sync" | "lips" => (
            "lip-sync",
            GUIDE_LIP_SYNC_MD.trim_end().to_string(),
            "edit {\"ops\":[{\"op\":\"lip_sync\",\"layer\":\"<clip>\",\"voice\":\"<voice>\"}]}",
        ),
        "programs-more" => (
            "programs-more",
            PROGRAMS_MORE_MD.trim_end().to_string(),
            PROGRAM_NEXT,
        ),
        "programs-3d" => (
            "programs-3d",
            PROGRAMS_3D_MD.trim_end().to_string(),
            PROGRAM_NEXT,
        ),
        "programs-examples" => (
            "programs-examples",
            PROGRAMS_EXAMPLES_MD.trim_end().to_string(),
            PROGRAM_NEXT,
        ),
        "data-lists" | "data" => (
            "data-lists",
            DATA_LISTS_MD.trim_end().to_string(),
            "edit {\"ops\":[{\"op\":\"set_data\",\"name\":\"<list>\",\"rows\":[[0.5,300,80]]}]}",
        ),
        "places" | "place" | "add_side" | "stand" | "fly_to" | "focus_on" | "shoot" => (
            "places",
            PLACES_MD.trim_end().to_string(),
            "edit {\"ops\":[{\"op\":\"add_layer\",\"layerType\":\"camera\",\"name\":\"eye\"},{\"op\":\"add_side\",\"side\":\"floor\",\"name\":\"ground\"},{\"op\":\"stand\",\"layer\":\"<cut-out>\",\"on\":\"ground\"}]}",
        ),
        "bent-time" | "bend_time" => (
            "bent-time",
            BENT_TIME_MD.trim_end().to_string(),
            "edit {\"ops\":[{\"op\":\"bend_time\",\"moves\":[{\"at\":\"cue:<hit>\",\"speed\":0,\"over\":0.15},{\"at\":4,\"to\":1}]}]}",
        ),
        "drawn-places" | "drawn-place" | "solid" => (
            "drawn-places",
            DRAWN_PLACES_MD.trim_end().to_string(),
            "edit {\"ops\":[{\"op\":\"add_layer\",\"layerType\":\"camera\",\"name\":\"eye\"},{\"op\":\"add_animation\",\"layer\":\"<rectangle>\",\"effect\":\"program\",\"code\":\"<WGSL with fn solid>\"},{\"op\":\"stand\",\"layer\":\"<cut-out>\",\"on\":\"<rectangle>\"}]}",
        ),
        "models" | "model" => (
            "models",
            MODELS_MD.trim_end().to_string(),
            "edit {\"ops\":[{\"op\":\"add_animation\",\"layer\":\"<rectangle>\",\"effect\":\"program\",\"code\":\"<WGSL with //! model bust>\",\"models\":{\"bust\":\"<imported .glb>\"}}]}",
        ),
        "pose" => (
            "pose",
            POSE_MD.trim_end().to_string(),
            "edit {\"ops\":[{\"op\":\"pose\",\"layer\":\"<figure>\",\"pins\":{\"head\":[50,12]},\"to\":{\"head\":{\"turn\":-15}}}]}",
        ),
        "inside-a-shot" | "depth" => (
            "inside-a-shot",
            INSIDE_A_SHOT_MD.trim_end().to_string(),
            "edit {\"ops\":[{\"op\":\"depth\",\"layer\":\"<clip or picture>\"},{\"op\":\"add_animation\",\"layer\":\"<clip or picture>\",\"effect\":\"program\",\"code\":\"<WGSL>\"}]}",
        ),
        "sound-code" | "make_sound" | "make-sound" => (
            "sound-code",
            SOUND_CODE_MD.trim_end().to_string(),
            "edit {\"ops\":[{\"op\":\"make_sound\",\"name\":\"<sound>\",\"at\":0,\"dur\":2,\"watch\":true,\"code\":\"<JavaScript>\"}]}",
        ),
        "programs" | "program" => (
            "programs",
            PROGRAMS_MD.trim_end().to_string(),
            "library {topic:\"guide\", name:\"programs-3d\"} for 3D letters, throwing, piling up and light, \"programs-more\" for liquid, picture motion and transitions, \"drawn-places\" for a solid place the camera flies through, \"models\" for a scanned statue or any .glb in it, \"programs-examples\" for whole programs; edit {\"ops\":[{\"op\":\"add_animation\",\"layer\":\"<layer>\",\"effect\":\"program\",\"code\":\"<WGSL>\"}]}",
        ),
        _ => (
            "workflow",
            format!(
                "Workflow: status -> edit (batch ops) -> check (quality gates) -> look (inspect frames) -> render (draft then final).\nEmbedded guides: programs (write your own GPU effects), sound-code (write your own sounds), data-lists (one table of events for both), inside-a-shot (light a clip from inside, fly through a photo), places (rooms and streets you draw, with cut-out figures in them), drawn-places (a solid place one program makes, for the camera to fly through), models (a real 3D object to light, melt, slice or burst into dots), pose (a drawn figure that waves, looks up or walks), direction, framing, recording, lip-sync (a mouth to a voice).\nOther reference docs in skills/kino/references/: {}.",
                OTHER_REFERENCE_GUIDES.join(", ")
            ),
            "library {\"topic\":\"guide\",\"name\":\"direction\"}",
        ),
    };
    Ok(ToolResponse::ok(
        json!({
            "topic": "guide",
            "name": canonical,
            "available": ["programs", "programs-3d", "programs-more", "programs-examples", "sound-code", "data-lists", "inside-a-shot", "places", "bent-time", "drawn-places", "models", "pose", "direction", "framing", "recording", "lip-sync"],
            "references": OTHER_REFERENCE_GUIDES,
            "text": text,
        }),
        text,
    )
    .with_next(next))
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_single_json_next(next: Option<&str>) {
        let s = next.expect("next must be Some");
        assert!(!s.contains(" or "), "next must be single call: {s}");
        let (_, args) = s.split_once(' ').expect("verb + json");
        let v: Value = serde_json::from_str(args).expect("valid json");
        assert!(v.is_object(), "args must be object: {s}");
    }

    #[test]
    fn a_font_is_found_by_name_or_by_its_look() {
        let anton = FontRow::new("Anton", "Google", "sans-serif", Vec::new(), vec![400]);
        for word in ["anton", "condensed", "heavy", "display", "sans"] {
            assert!(anton.answers(word), "{word}");
        }
        assert!(!anton.answers("serif") && !anton.answers("mono") && !anton.answers("light"));
        assert_eq!(anton.line(), "Anton [Google]: condensed heavy sans 400");

        // No face answers every word: the ones that answer most come first, with those words.
        let inter = FontRow::new("Inter", "kino", "sans-serif", Vec::new(), vec![400]);
        let slab = FontRow::new("Zilla Slab", "Google", "serif", Vec::new(), vec![400]);
        let rows = [inter, slab, anton];
        let ranked = |q: &str| -> Vec<(String, usize)> {
            let words: Vec<&str> = q.split(' ').collect();
            (rank_fonts(&rows, q, &words).iter())
                .map(|(row, met)| (row.family.clone(), met.len()))
                .collect()
        };
        let row = |family: &str, met: usize| (family.to_string(), met);
        assert_eq!(
            ranked("condensed heavy stencil signpainter slab"),
            [row("Anton", 2), row("Zilla Slab", 1)]
        );
        // One that answers them all leaves the rest out.
        assert_eq!(ranked("condensed heavy"), [row("Anton", 2)]);
        assert_eq!(ranked("zilla slab"), [row("Zilla Slab", 2)]);
        assert!(ranked("signpainter").is_empty());
    }

    #[test]
    fn every_op_edit_takes_has_its_fields_and_an_example_that_translates() {
        // The names the examples use, so each one is checked as an agent would send it.
        use kino_schema::{Animation, LayerType, create_layer_with_id, create_scene_with_id};
        let mut doc = kino_schema::create_document();
        doc.scenes = ["Scene 1", "End card", "Lower third"]
            .map(create_scene_with_id)
            .into();
        for scene in &mut doc.scenes {
            scene.name = scene.id.clone();
        }
        doc.scenes[2].is_component = true;
        for (name, kind) in [
            ("title", LayerType::Text),
            ("subtitle", LayerType::Text),
            ("card", LayerType::Rectangle),
            ("heading", LayerType::Group),
            ("photo in card", LayerType::Group),
            ("photo", LayerType::Image),
            ("clip", LayerType::Video),
            ("music", LayerType::Audio),
            ("voice", LayerType::Audio),
            ("badge", LayerType::Component),
        ] {
            let mut layer = create_layer_with_id(kind, name);
            layer.name = name.into();
            if kind == LayerType::Text {
                let fade: Animation = serde_json::from_value(json!({ "id": format!("{name}-in"),
                    "name": "Fade", "kind": "in", "presetId": "preset-fade", "start": 0,
                    "duration": 0.5, "easing": "ease-out", "from": {}, "to": {} }))
                .expect("animation");
                layer.animations.push(fade);
            }
            doc.scenes[0].layers.push(layer);
        }
        let codes = crate::refs::assign_codes(&Default::default(), &doc, &Default::default());
        let ops = all_known_ops();
        // The other way round: nothing is documented that is no op.
        for documented in op_examples().keys().chain(op_rows().keys()) {
            assert!(runner(documented).is_some(), "{documented} is no op");
        }
        let mut refused = Vec::new();
        for op in ops {
            let resp = topic_op(Some(op), "").expect("op doc");
            let example = &resp.data["example"];
            assert_eq!(example["op"], json!(op));
            assert!(
                op_rows().contains_key(op),
                "skills/kino/references/fields.md has no row for {op}"
            );
            // Without one the answer is a bare {"op": ...}, which some ops do not refuse.
            assert!(
                op_examples().contains_key(op),
                "op_examples.json has no example for {op}"
            );
            assert!(
                resp.next
                    .as_ref()
                    .is_some_and(|n| n.contains(&example.to_string())),
                "{op}"
            );
            assert_single_json_next(resp.next.as_deref());
            let mut resolver = crate::refs::RefResolver::new(&doc, &codes);
            let translated = crate::translate::translate_operations_all(
                &doc,
                &mut resolver,
                "Scene 1",
                std::slice::from_ref(example),
            );
            if let Err(why) = translated {
                refused.push(format!("{op}: {example} -> {why:?}"));
            }
        }
        assert!(refused.is_empty(), "{}", refused.join("\n"));
        // Another word for an op answers with the op, and a row's note comes along.
        let other = topic_op(Some("set_text"), "").expect("op");
        assert_eq!(other.data["name"], json!("update_layer"));
        let footage = topic_op(Some("compose_footage"), "").expect("op");
        assert_eq!(footage.data["kind"], json!("block"));
        // The name kino's own instructions teach for it.
        let color = topic_op(Some("color_match"), "").expect("op");
        assert_eq!(color.data["name"], json!("match_color"));
        // A field's name, or a made-up op for it, answers with the ops that set it.
        for word in ["rhythm", "set_rhythm"] {
            let rhythm = topic_op(Some(word), "").expect("a field").text;
            for call in ["\"rhythm\":true", "\"rhythm\":{\"bpm\":120"] {
                assert!(rhythm.contains(call), "{rhythm}");
            }
        }
        let counter = topic_op(Some("counter"), "").expect("what counts").text;
        assert!(counter.contains("kind:\"counter\""), "{counter}");
        assert!(topic_op(Some("layer"), "").is_err());
        // A word of a row's prose is no field, and an op with the word in its name is shown too.
        assert!(topic_op(Some("caption"), "").is_err());
        let sound = topic_op(Some("sound"), "").expect("a field").text;
        assert!(sound.contains("Ops named like it: make_sound"), "{sound}");
        let fade = topic_op(Some("add_animation"), "").expect("op").text;
        assert!(
            fade.contains("spring?") && fade.contains("easing?"),
            "{fade}"
        );
        let easings = topic_easings(None, "").expect("easings").text;
        assert!(
            easings.contains("ease-out") && easings.contains("cubic-bezier("),
            "{easings}"
        );
        assert!(topic_easings(Some("easeInOutQuad"), "").is_ok());
        // The plain text alone names the fields and their ranges.
        let scene = topic_op(Some("update_scene"), "").expect("op").text;
        assert!(scene.contains("background?") && scene.contains("letterbox?: 1.2 to 6"));
        let look = topic_effects(Some("color-look"), "").expect("effect").text;
        assert!(
            look.contains("\nlook: matte|") && look.contains("\namount: number 0 to 1"),
            "{look}"
        );
    }

    #[test]
    fn topic_summary_advertises_only_mcp_accepted_topics() {
        let dir = std::env::temp_dir().join(format!("kino-lib-topics-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(crate::ServiceConfig::new(&dir)).expect("open svc");
        let resp = topic_summary(&svc).expect("summary");
        let advertised: Vec<&str> = resp.data["topics"]
            .as_array()
            .expect("topics array")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(advertised, MCP_LIBRARY_TOPICS.to_vec());
        for rejected in [
            "looks",
            "recipes",
            "transitions",
            "pieces",
            "templates",
            "stage_themes",
            "stickers",
            "luts",
            "summary",
        ] {
            assert!(
                !advertised.contains(&rejected),
                "should not advertise {rejected}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn topic_guide_serves_real_embedded_docs_and_valid_next() {
        for name in ["direction", "framing", "recording", "lip-sync"] {
            let resp = topic_guide(Some(name)).expect("guide");
            assert!(
                !resp.text.contains("goal, audience, and look"),
                "{name} had bogus stub"
            );
            assert!(
                resp.text.len() > 200,
                "{name} too short: {}",
                resp.text.len()
            );
            assert!(resp.text.chars().count() <= GUIDE_MAX_CHARS + 64);
            assert_single_json_next(resp.next.as_deref());
        }
        let fallback = topic_guide(None).expect("fallback guide");
        assert!(fallback.text.contains("direction"));
        assert!(fallback.text.contains("framing"));
        assert!(fallback.text.contains("recording"));
        assert_single_json_next(fallback.next.as_deref());

        let unknown = topic_guide(Some("does-not-exist")).expect("unknown guide fallback");
        assert_eq!(unknown.data["name"], json!("workflow"));
        assert!(unknown.text.contains(
            "Embedded guides: programs (write your own GPU effects), sound-code (write your own sounds), data-lists (one table of events for both), inside-a-shot (light a clip from inside, fly through a photo), places (rooms and streets you draw, with cut-out figures in them), drawn-places (a solid place one program makes, for the camera to fly through), models (a real 3D object to light, melt, slice or burst into dots), pose (a drawn figure that waves, looks up or walks), direction, framing, recording, lip-sync (a mouth to a voice)."
        ));
        assert_single_json_next(unknown.next.as_deref());
    }
}
