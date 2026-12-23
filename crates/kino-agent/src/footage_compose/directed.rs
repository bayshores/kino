//! `compose {footage}` as one build: the direction (a reference, a grammar, or one drawn for the
//! project), the measured clips, the voice and the song go to the pure compiler
//! [`kino_blocks::compile_direction_dna`], and what it answers is put into the scene.

use kino_blocks::{DnaClipMeta, DnaCompileInput, DnaCompiledPlan, LinePick, VoiceTrack};
use kino_schema::{Brand, DirectionDna};

use super::clips::{collect_project_dna_clips, find_song, named_music};
use super::*;

/// How the cut is directed, and where that came from.
struct Direction {
    dna: DirectionDna,
    label: String,
    grammar: Option<crate::treatments::EditorialGrammar>,
    /// The reference's own cuts, which ours must not copy.
    reference_cuts_s: Vec<f64>,
}

/// What is asked of the cut: the op's own fields, and for those it leaves out the ones the scene
/// was built with before. A field given as null is left out for good.
fn asked_of(op: &Map<String, Value>, existing: Option<&Scene>) -> Map<String, Value> {
    let saved = existing.and_then(|s| s.footage.as_ref());
    let mut asked = Map::new();
    for key in INPUT_KEYS.iter().copied().chain(["beats"]) {
        let given = match key {
            "music" => asked_song(op, existing).or_else(|| op.get(key).cloned()),
            "beats" => op.get(key).or_else(|| op.get("chapters")).cloned(),
            _ => op.get(key).cloned(),
        };
        let value = given.or_else(|| saved?.get(key).cloned());
        if let Some(value) = value.filter(|v| !v.is_null()) {
            asked.insert(key.into(), value);
        }
    }
    asked
}

async fn choose_direction(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Map<String, Value>,
    state: &kino_store::AgentState,
    house: &[kino_store::HouseMemoryRecord],
) -> Result<Direction, String> {
    let (mut dna, label, grammar) =
        match resolve_direction_dna(svc, state, &Value::Object(op.clone()), None) {
            Ok((dna, label)) => {
                let id = label.strip_prefix("grammar:").unwrap_or(&dna.seed_id);
                let grammar = crate::treatments::grammar_by_id(id);
                (dna, label, grammar)
            }
            // A reference or grammar asked for by name is never swapped for another one.
            Err(err)
                if ["ref", "refId", "grammar"]
                    .iter()
                    .any(|k| op.contains_key(*k)) =>
            {
                return Err(err);
            }
            Err(_) => {
                let grammar = draw_grammar(svc, doc, state, house).await;
                let label = format!("grammar:{}", grammar.id);
                (grammar.dna.clone(), label, Some(grammar))
            }
        };
    let cached = |id: Option<&str>| {
        id.filter(|id| !id.starts_with("grammar:"))
            .and_then(|id| load_cached_ref_dna(svc, id))
    };
    let reference_cuts_s = cached(dna.pacing_ref.as_deref())
        .map(|r| (r.shots.iter().skip(1).map(|s| f64::from(s.start_s))).collect())
        .unwrap_or_default();
    // The sound fingerprints are needed to match sound effects.
    if dna.sound.accents.iter().all(|a| a.clap_vec.is_empty())
        && let Some(full) = cached(dna.sound_ref.as_deref())
    {
        dna.sound = full.sound;
    }
    Ok(Direction {
        dna,
        label,
        grammar,
        reference_cuts_s,
    })
}

/// One of the editorial grammars, away from what recent projects used and the person refused.
async fn draw_grammar(
    svc: &crate::AgentService,
    doc: &Document,
    state: &kino_store::AgentState,
    house: &[kino_store::HouseMemoryRecord],
) -> crate::treatments::EditorialGrammar {
    let recent_decks = (svc.agent_state())
        .recent_decks(&doc.id, crate::treatments::RECENT_HOUSE_RECALL_WINDOW)
        .await
        .unwrap_or_default();
    let refused = crate::tries::read_taste_rejections(svc, state);
    let lower = |list: &[String]| -> HashSet<String> {
        list.iter().map(|s| s.trim().to_ascii_lowercase()).collect()
    };
    crate::treatments::select_editorial_grammar(
        &doc.id,
        &brief_ask_summary(state, Some(doc)),
        house,
        &recent_decks,
        &lower(&refused.fonts),
        &lower(&refused.moves),
        &lower(&refused.tags),
        requested_polarity_from_brief(state.brief.as_ref()),
    )
}

/// The speech of the cut: a voice-over, or else the clips' own lines.
struct Speech {
    voice: Option<VoiceTrack>,
    lines: LinePick,
}

/// Measures the listed clips into `clips` and finds the speech.
async fn measure_speech(
    svc: &crate::AgentService,
    doc: &Document,
    brief: Option<&Value>,
    (footage, asked): (Option<&Value>, &Map<String, Value>),
    clips: &mut [DnaClipMeta],
    notes: &mut Vec<String>,
) -> Result<Speech, String> {
    let measured = match footage.and_then(Value::as_array) {
        Some(list) => clips::measure(svc, doc, brief, list, clips, notes).await?,
        None => Vec::new(),
    };
    let voice = match asked.get("voice").and_then(Value::as_str) {
        Some(name) => Some(facts::voice_track(svc, doc, brief, name, notes).await?),
        None => None,
    };
    let mut lines = LinePick::default();
    if voice.is_none() && !measured.is_empty() {
        let message: Vec<&str> = (doc.sources.iter().flatten())
            .map(|s| s.text.as_str())
            .collect();
        lines = kino_blocks::pick_spoken_lines(
            &measured,
            asked.get("lines"),
            asked.get("duration").and_then(Value::as_f64),
            &message.join(" "),
        );
        notes.extend(lines.notes());
    }
    Ok(Speech { voice, lines })
}

/// The project's brand, when there is exactly one.
fn only_brand(doc: &Document) -> Option<&Brand> {
    match doc.brands.as_deref() {
        Some([brand]) => Some(brand),
        _ => None,
    }
}

/// The title: the asked one, the brand's logo words or name, else the project's name.
fn title_of(doc: &Document, asked: &Map<String, Value>) -> String {
    let brand = only_brand(doc);
    let logo = brand
        .and_then(|b| (b.logos.iter().flatten()).find_map(|l| l.text.clone()))
        .filter(|t| !t.is_empty());
    (asked
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_string))
    .or(logo)
    .or_else(|| brand.map(|b| b.name.clone()))
    .or_else(|| project_title(&doc.name))
    .unwrap_or_else(|| "Ship faster".to_string())
}

/// The fonts and words of the cut. A brand's own fonts go before the direction's.
fn type_of(
    svc: &crate::AgentService,
    doc: &Document,
    asked: &Map<String, Value>,
    direction: &Direction,
    recent_fonts: &HashSet<String>,
    closing_for: (&str, u64),
) -> kino_blocks::ResolvedTypeTarget {
    let grammar = direction.grammar.as_ref();
    let (display, body) = resolve_foundry_pair_excluding(
        svc,
        &direction.dna.typography,
        recent_fonts,
        grammar.map(|g| (g.display_font, g.display_weight)),
        grammar.map(|g| (g.caption_font, g.caption_weight)),
    );
    let mut fonts = [(display.family, display.weight), (body.family, body.weight)];
    let own = only_brand(doc)
        .and_then(|b| b.fonts.as_deref())
        .unwrap_or_default();
    for (slot, font) in fonts.iter_mut().zip(own.iter().chain(own.last())) {
        *slot = (font.family.clone(), font.weight.map_or(slot.1, f64::from));
    }
    let [display, body] = fonts;
    let title = title_of(doc, asked);
    let end_text = (asked.get("end").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let (ask, seed) = closing_for;
            crate::treatments::derive_closing_copy(grammar, Some(&title), ask, seed)
        });
    kino_blocks::ResolvedTypeTarget {
        display_family: display.0,
        display_weight: display.1,
        body_family: body.0,
        body_weight: body.1,
        title_text: Some(title),
        end_text,
        beat_headlines: parse_beat_headlines(asked),
    }
}

/// The frame: the asked format, an empty scene's own size, else 16:9.
fn frame_of(
    asked: &Map<String, Value>,
    existing: Option<&Scene>,
) -> Result<kino_blocks::formats::FrameFormat, String> {
    let own = (existing.filter(|s| s.footage.is_none()))
        .map(|s| format!("{}x{}", s.width, s.height))
        .filter(|size| FORMATS.iter().any(|f| f.id == size));
    let format = (asked.get("format").and_then(Value::as_str))
        .or(own.as_deref())
        .unwrap_or("16:9");
    parse_format(Some(format)).map_err(|e| e.to_string())
}

/// A scene someone else filled is not built over.
fn refuse_a_full_scene(existing: Option<&Scene>) -> Result<(), String> {
    match existing {
        Some(scene)
            if scene.footage.is_none()
                && !scene.layers.is_empty()
                && !scene.layers.iter().any(|l| l.id.starts_with("dna-")) =>
        {
            Err(format!(
                "Scene {} already has layers; compose {{footage}} builds into a new scene: leave scene out and give id, or delete its layers first.",
                scene.id
            ))
        }
        _ => Ok(()),
    }
}

/// Execute `compose {footage:[...]}`, with or without `from`, `ref` and `grammar`.
pub(super) async fn apply(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Map<String, Value>,
) -> Result<(Reached, FootageWork), String> {
    let existing = target_scene(doc, op);
    refuse_a_full_scene(existing)?;
    let state = (svc.agent_state().read(&doc.id).await).map_err(|e| e.to_string())?;
    let house = svc.house().others(&doc.id, Some(&doc.name));
    let recent = crate::treatments::HouseRepulsionProfile::from_house(
        &house,
        crate::treatments::RECENT_HOUSE_RECALL_WINDOW,
    );
    let asked = asked_of(op, existing);
    let mut notes = Vec::new();
    let mut direction = choose_direction(svc, doc, op, &state, &house).await?;

    let mut all_media = svc.media().read_all_records().unwrap_or_default();
    let footage = op.get("footage");
    let mut clips = collect_project_dna_clips(
        &all_media,
        footage.and_then(Value::as_array).map(Vec::as_slice),
    )?;
    if clips.is_empty() {
        return Err(
            "footage needs at least one imported video or picture; a sound alone goes in voice or music."
                .to_string(),
        );
    }
    let named = named_music(&all_media, asked.get("music"))?;
    let brief = state.brief.as_ref();
    let speech = measure_speech(svc, doc, brief, (footage, &asked), &mut clips, &mut notes).await?;
    // The voice, now or before, and the clips' own sound files are no songs.
    let voices = [
        asked.get("voice"),
        existing.and_then(|s| s.footage.as_ref()?.get("voice")),
    ];
    let not_songs: Vec<&str> = (voices.into_iter().flatten().filter_map(Value::as_str))
        .chain(clips.iter().filter_map(|c| c.sound_src.as_deref()))
        .collect();
    let music = if op.get("music").is_some_and(Value::is_null) {
        kino_blocks::MusicPlan::default()
    } else {
        find_song(
            svc,
            &all_media,
            named.as_ref(),
            &not_songs,
            direction.dna.sound.bpm,
        )
        .await
    };
    if let (None, Some(name)) = (&named, &music.name) {
        notes.push(format!(
            "song: {name}, the first long sound in the library; music:<name> takes another, music:null none"
        ));
    }
    if let Some(name) = treatment_named(asked.get("treatment")) {
        kino_blocks::lay_treatment(&mut direction.dna, name, music.bpm);
    }
    if let Some(name) = asked.get("pace").and_then(Value::as_str) {
        kino_blocks::lay_pace(&mut direction.dna, name, music.bpm);
    }

    // CLAP-matched non-game editorial sounds; one not in the media library yet is imported.
    let (sfx, not_placed) =
        crate::place_sounds::import_dna_sfx_targets(svc, &direction.dna.sound, &mut all_media)
            .await;

    let create_scene = existing.is_none();
    let scene_id = existing.map_or_else(
        || {
            op.get("newSceneId")
                .and_then(Value::as_str)
                .unwrap_or("edit")
                .to_string()
        },
        |scene| scene.id.clone(),
    );
    let scene_name = (op.get("name").and_then(Value::as_str))
        .or(existing.map(|s| s.name.as_str()))
        .unwrap_or("Edit")
        .to_string();
    let frame = frame_of(&asked, existing)?;
    let duration_s = (asked.get("duration").and_then(Value::as_f64))
        .or(speech.voice.as_ref().map(VoiceTrack::cut_length))
        .or((!speech.lines.lines.is_empty()).then_some(speech.lines.duration_s))
        .unwrap_or_else(|| clips.iter().map(|c| c.dur_s).sum::<f64>().clamp(8.0, 16.0));
    let seed = (asked.get("seed").and_then(Value::as_f64))
        .map_or_else(|| u64::from(project_seed(&doc.id)), |seed| seed as u64);
    let closing_for = (&*brief_ask_summary(&state, Some(doc)), seed);
    let typography = type_of(
        svc,
        doc,
        &asked,
        &direction,
        &recent.recent_fonts,
        closing_for,
    );
    let has_song = music.src.is_some();
    let mut compiled = kino_blocks::compile_direction_dna(&DnaCompileInput {
        scene_id: scene_id.clone(),
        scene_name,
        create_scene,
        width: f64::from(frame.width),
        height: f64::from(frame.height),
        fps: doc.fps.map_or(30.0, |f| f.as_f64()),
        duration_s,
        seed,
        dna: direction.dna.clone(),
        reference_cuts_s: direction.reference_cuts_s.clone(),
        clips,
        music,
        typography: typography.clone(),
        sfx,
        optics: op.get("optics").and_then(Value::as_bool).unwrap_or(true),
        voice: speech.voice,
        lines: speech.lines.lines,
        accents: asked.get("accents") == Some(&json!(true)),
        cards: (asked
            .get("cards")
            .and_then(Value::as_array)
            .into_iter()
            .flatten())
        .filter_map(|card| card.as_str().map(str::to_string))
        .collect(),
        card_gap: asked.get("cardGap").and_then(Value::as_f64),
    })
    .map_err(|e| e.to_string())?;

    let record = record_of(&direction, &compiled, &typography, asked);
    let mut head = vec![format!(
        "compose from {}: {} shots, CV {}, colorSpace linear-hdr, font {} {}",
        direction.label,
        compiled.slots.len(),
        compiled.pacing_cv,
        typography.display_family,
        typography.display_weight as i64
    )];
    let document = put_in(
        svc,
        doc,
        &state,
        &scene_id,
        (&mut compiled, record, has_song),
        &mut notes,
    )
    .await?;
    head.extend(compiled.summary.clone());
    head.append(&mut notes);
    head.extend((not_placed.iter()).map(|problem| format!("not placed: {problem}")));
    // The look comes from the direction; match:true also matches it to the saved references.
    let plan = (compiled.summary.iter().cloned())
        .chain(shot_lines(&compiled, &all_media))
        .collect();
    let work = FootageWork {
        scene_id: scene_id.clone(),
        created_scene_id: create_scene.then_some(scene_id),
        matched: op.get("match") == Some(&Value::Bool(true)),
        plan,
        direction_dna: Some(direction.dna.compact_for_state()),
    };
    Ok((
        Reached {
            document,
            notes: head,
        },
        work,
    ))
}

/// One line per shot, for the plan a dry run shows.
fn shot_lines(compiled: &DnaCompiledPlan, media: &[MediaRecord]) -> Vec<String> {
    (compiled.slots.iter())
        .map(|slot| {
            let name = (media.iter().find(|r| r.id == slot.clip_id))
                .map_or(slot.clip_id.clone(), record_name);
            let way_in = slot.optical_transition.as_deref().unwrap_or("hard cut");
            format!(
                "shot {}: {name} from {} s, {} to {} s, {way_in}",
                slot.index + 1,
                round3(slot.media_offset_s),
                slot.start_s,
                slot.end_s
            )
        })
        .collect()
}

/// The scene's `footage` record: what was asked for, for the next cut, and how this one was made.
fn record_of(
    direction: &Direction,
    compiled: &DnaCompiledPlan,
    typography: &kino_blocks::ResolvedTypeTarget,
    asked: Map<String, Value>,
) -> Value {
    let dna = &direction.dna;
    let grammar = direction.grammar.as_ref();
    let world = dna.world_polarity.as_str();
    let grammar_id = grammar.map_or(dna.seed_id.as_str(), |g| g.id);
    let mut record = json!({
        "from": "dna",
        "source": direction.label,
        "grammarId": if grammar_id.is_empty() { &direction.label } else { grammar_id },
        "narrativeForm": dna.narrative_form,
        "openingDevice":
            grammar.map_or_else(|| format!("ref-open-{world}"), |g| g.opening_device.to_string()),
        "endingDevice":
            grammar.map_or_else(|| format!("ref-end-{world}"), |g| g.ending_device.to_string()),
        "worldPolarity": world,
        "worldBg": compiled.world_bg,
        "displayFamily": typography.display_family,
        "bodyFamily": typography.body_family,
        "pacingCv": compiled.pacing_cv,
        "slots": compiled.slots,
    });
    if let Some(fields) = record.as_object_mut() {
        fields.extend(asked);
    }
    record
}

/// Puts a compiled cut into its scene: what compose made there before goes, the layers come, then
/// the captions, the ducked song and the made graphics.
async fn put_in(
    svc: &crate::AgentService,
    doc: &Document,
    state: &kino_store::AgentState,
    scene_id: &str,
    (compiled, record, has_song): (&mut DnaCompiledPlan, Value, bool),
    notes: &mut Vec<String>,
) -> Result<Document, String> {
    let mut working = doc.clone();
    clear_earlier_cut(&mut working, scene_id, has_song)?;
    let before = (working.scenes.iter().find(|s| s.id == scene_id))
        .map(Before::of)
        .unwrap_or_default();
    let beside = beside_others(&working, scene_id, compiled);
    let applied = kino_ops::apply_operations(
        &working,
        &compiled.operations,
        &kino_ops::OperationContext::default(),
    )
    .map_err(|e| format!("compose {{footage}} could not place its layers: {e}"))?;
    let mut next = applied.document;
    if !compiled.after.is_empty() {
        let mut ops = compiled.after.clone();
        next = run_leaving_out_clashes(svc, &next, state, scene_id, &mut ops, notes).await?;
    }
    // Beside another footage scene the cues stay that scene's: their names carry no scene.
    if !compiled.cues.is_empty() && !beside {
        let mut cues: Vec<Cue> = next.cues.take().unwrap_or_default();
        cues.retain(|c| !(c.kind == CueKind::Marker && numbered_cue(&c.name, "dna-")));
        cues.extend(
            compiled
                .cues
                .iter()
                .filter_map(|c| serde_json::from_value(c.clone()).ok()),
        );
        next.cues = Some(cues);
    }
    if let Some(scene) = next.scenes.iter_mut().find(|s| s.id == scene_id) {
        scene.footage = Some(record);
        record_made(scene, &before);
    }
    Ok(next)
}

/// Layer names are one per video: beside another scene built from footage, this cut's names end
/// with the scene's id. Says whether that was needed.
fn beside_others(doc: &Document, scene_id: &str, compiled: &mut DnaCompiledPlan) -> bool {
    let taken: HashSet<&str> = (doc.scenes.iter().filter(|s| s.id != scene_id))
        .flat_map(|s| s.layers.iter().map(|l| l.id.as_str()))
        .collect();
    let ours: HashSet<String> = (compiled.operations.iter())
        .filter_map(|op| op["properties"]["id"].as_str())
        .chain(compiled.after.iter().filter_map(|op| op["id"].as_str()))
        .map(str::to_string)
        .collect();
    if !ours.iter().any(|id| taken.contains(id.as_str())) {
        return false;
    }
    let tail = format!("-{}", crate::scene_ops::slug(scene_id));
    for op in compiled.operations.iter_mut().chain(&mut compiled.after) {
        rename_layers(op, &ours, &tail);
    }
    for slot in &mut compiled.slots {
        slot.layer_id.push_str(&tail);
    }
    true
}

/// Adds `tail` to every one of `ours` that `value` names in a field that holds layer names.
fn rename_layers(value: &mut Value, ours: &HashSet<String>, tail: &str) {
    const NAMING: [&str; 7] = [
        "id", "layer", "layerId", "layers", "under", "parentId", "target",
    ];
    let rename = |name: &mut Value| {
        if let Value::String(name) = name
            && ours.contains(name)
        {
            name.push_str(tail);
        }
    };
    match value {
        Value::Object(fields) => {
            for (key, field) in fields {
                if NAMING.contains(&key.as_str()) {
                    rename(field);
                    field.as_array_mut().into_iter().flatten().for_each(rename);
                }
                rename_layers(field, ours, tail);
            }
        }
        Value::Array(list) => list.iter_mut().for_each(|v| rename_layers(v, ours, tail)),
        _ => {}
    }
}
