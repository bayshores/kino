//! Sounds matched from a studied reference (`place_sounds {from:"dna"}`).

use super::*;

/// Where a candidate sound is. Only one in the media library has an address a layer can play, so
/// the others are imported first (`import_dna_sfx_targets`); neither is ever written on a layer.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum SoundAt {
    /// In the media library: its address.
    Media(String),
    /// Found online, its preview kept; the candidate's id names it.
    Found,
    /// In the built-in library; the candidate's id (`sfx:<id>`) names it.
    Library,
}

#[derive(Debug, Clone)]
pub(super) struct DnaSfxCandidate {
    id: String,
    at: SoundAt,
    name: String,
    words_text: String,
    duration_s: f64,
    peak_offset_s: f64,
    onsets: u32,
    clap_vec: Option<Vec<f32>>,
}

pub(super) fn decode_media_clap_vec(record: &MediaRecord) -> Option<Vec<f32>> {
    // Support either raw float arrays (`clapVec`) or encoded `{model, vector}` (`embedding`).
    if let Some(arr) = record
        .extra
        .get("clapVec")
        .or_else(|| record.extra.get("clap_vec"))
        .and_then(Value::as_array)
    {
        let vec: Vec<f32> = arr
            .iter()
            .filter_map(Value::as_f64)
            .map(|v| v as f32)
            .collect();
        if !vec.is_empty() {
            return Some(vec);
        }
    }
    let emb = record
        .extra
        .get("embedding")
        .or_else(|| record.extra.get("heard").and_then(|h| h.get("embedding")))?;
    let encoded = emb.get("vector")?.as_str()?;
    kino_ml::embeddings::decode_vector(encoded).ok()
}

pub(super) fn collect_editorial_dna_candidates(
    svc: &AgentService,
    media: &[MediaRecord],
) -> Vec<DnaSfxCandidate> {
    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();
    // Found sounds kino has measured: one already imported is listed once, in step 2, with its
    // measures and its CLAP vector.
    let data_dir = &svc.config().data_dir;
    let mut found = crate::sound_rank::list_inspired_sound_entries(data_dir);
    found.retain(|(record, _)| record.sound.is_some());

    // 1. Project media library short audio SFX (excluding music beds and Kenney game packs).
    for item in media {
        let kind = item
            .mime
            .clone()
            .or_else(|| {
                item.extra
                    .get("type")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        if !kind.starts_with("audio") {
            continue;
        }
        let dur = record_duration(item).unwrap_or(0.6);
        let credit = credit_id(item);
        if dur > 6.0
            || credit.starts_with("music:")
            || found.iter().any(|(record, _)| record.id == credit)
        {
            continue;
        }
        let source = item
            .extra
            .get("source")
            .and_then(Value::as_str)
            .or_else(|| {
                item.extra
                    .get("credit")
                    .and_then(|c| c.get("source"))
                    .and_then(Value::as_str)
            });
        let family = item
            .extra
            .get("heard")
            .and_then(|h| h.get("family"))
            .and_then(Value::as_str);
        if !is_editorial_sfx_allowed(&item.id, source, family, None, &[])
            || !is_editorial_sfx_allowed(&credit, source, family, None, &[])
            || is_game_pack_sfx_id(item.name.as_deref().unwrap_or(""))
        {
            continue;
        }
        let tags = item
            .extra
            .get("tags")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let name = item.name.clone().unwrap_or_else(|| item.id.clone());
        let peak_offset_s = item
            .extra
            .get("peakAt")
            .and_then(Value::as_f64)
            .unwrap_or(0.04)
            .clamp(0.0, dur.max(0.05));
        let onsets = item
            .extra
            .get("onsets")
            .and_then(Value::as_u64)
            .unwrap_or(1) as u32;
        // A built-in sound already imported is not listed again in step 3.
        seen_ids.insert(credit);
        if seen_ids.insert(item.id.clone()) {
            out.push(DnaSfxCandidate {
                id: item.id.clone(),
                at: SoundAt::Media(record_src(item)),
                name: name.clone(),
                words_text: format!("{} {} {}", item.id, name, tags),
                duration_s: dur.clamp(0.15, 4.0),
                peak_offset_s,
                onsets: onsets.max(1),
                clap_vec: decode_media_clap_vec(item),
            });
        }
    }

    // 2. Cached `inspire kind:"sounds"` records with 512-d CLAP vectors.
    for (sound_ref, vec) in found {
        if is_game_pack_sfx_id(&sound_ref.id) || is_game_pack_sfx_id(&sound_ref.title) {
            continue;
        }
        let dur = sound_ref
            .sound
            .as_ref()
            .map(|s| s.length)
            .unwrap_or(sound_ref.duration)
            .clamp(0.18, 4.0);
        let peak_offset_s = sound_ref.sound.as_ref().map_or(0.04, |s| s.peak_at);
        let onsets = sound_ref.sound.as_ref().map_or(1, |s| s.onsets.max(1));
        let at = match crate::sound_library::held_found_sound(media, &sound_ref.id) {
            Some(held) => SoundAt::Media(record_src(held)),
            None if crate::inspire_sounds::preview_file(data_dir, &sound_ref.id).is_some() => {
                SoundAt::Found
            }
            None => continue,
        };
        if seen_ids.insert(sound_ref.id.clone()) {
            out.push(DnaSfxCandidate {
                id: sound_ref.id.clone(),
                at,
                name: sound_ref.title.clone(),
                words_text: format!("{} {} {}", sound_ref.id, sound_ref.title, sound_ref.channel),
                duration_s: dur,
                peak_offset_s,
                onsets,
                clap_vec: vec,
            });
        }
    }

    // 3. Built-in SoundLibraryCatalog entries, strictly excluding Kenney game packs.
    if let Some(lib) = Library::load(svc) {
        for s in &lib.catalog.sounds {
            let heard = heard_of(s);
            let family = heard.as_ref().map(|h| h.family.as_str());
            if is_game_pack_sfx_source(&s.source)
                || is_game_pack_sfx_id(&s.id)
                || !is_editorial_sfx_allowed(&s.id, Some(&s.source), family, None, &[])
                || s.seconds > 4.0
            {
                continue;
            }
            let key = format!("sfx:{}", s.id);
            if seen_ids.insert(key.clone()) {
                out.push(DnaSfxCandidate {
                    id: key,
                    at: SoundAt::Library,
                    name: s.id.clone(),
                    words_text: format!(
                        "{} {} {}",
                        s.id,
                        s.words,
                        heard.as_ref().map_or("", |h| h.words.as_str())
                    ),
                    duration_s: s.seconds.clamp(0.18, 4.0),
                    peak_offset_s: 0.04,
                    onsets: 1,
                    clap_vec: None,
                });
            }
        }
    }

    out
}

pub(super) fn keyword_match_score(label: &str, candidate_words: &str) -> usize {
    let want: Vec<String> = words(label).into_iter().map(|w| stem(&w)).collect();
    if want.is_empty() {
        return 0;
    }
    let have: HashSet<String> = words(candidate_words)
        .into_iter()
        .map(|w| stem(&w))
        .collect();
    want.iter().filter(|w| have.contains(*w)).count()
}

pub(super) fn is_heavy_impact_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    ["impact", "sub", "boom", "riser", "drop", "swell", "hit"]
        .iter()
        .any(|kw| lower.contains(kw))
}

/// One accent's chosen sound, with the riser and low body of a heavy hit.
pub(super) struct DnaPick {
    accent: kino_schema::AccentDna,
    sound: DnaSfxCandidate,
    riser: Option<DnaSfxCandidate>,
    sub: Option<DnaSfxCandidate>,
}

/// A sound in the media library: its address and name.
pub(super) struct Playable {
    src: String,
    name: String,
}

/// The picks as targets, each sound at its media address; one without an address is left out.
pub(super) fn playable_targets(
    picks: Vec<DnaPick>,
    playable: &HashMap<String, Playable>,
) -> Vec<kino_blocks::ResolvedSfxTarget> {
    let extra = |sound: Option<DnaSfxCandidate>| {
        sound.and_then(|sound| Some(playable.get(&sound.id)?.src.clone()))
    };
    picks
        .into_iter()
        .filter_map(|pick| {
            let sound = playable.get(&pick.sound.id)?;
            Some(kino_blocks::ResolvedSfxTarget {
                label: pick.accent.label,
                src: sound.src.clone(),
                name: sound.name.clone(),
                duration_s: pick.sound.duration_s,
                peak_offset_s: pick.sound.peak_offset_s,
                offset_from_cut_s: pick.accent.offset_from_cut_s,
                rel_db: pick.accent.rel_db,
                riser_src: extra(pick.riser),
                sub_src: extra(pick.sub),
            })
        })
        .collect()
}

/// CLAP-matched non-game editorial SFX targets for `sound_dna.accents`. The choice is among every
/// sound kino knows, and a pick that is not in the media library yet is left out: choosing among
/// the media library alone would put its least bad clip, a voice line, on every cut.
/// `import_dna_sfx_targets` imports such a pick instead.
pub(crate) fn resolve_dna_sfx_targets(
    svc: &AgentService,
    sound_dna: &kino_schema::SoundDna,
    media: &[MediaRecord],
) -> Vec<kino_blocks::ResolvedSfxTarget> {
    let candidates = collect_editorial_dna_candidates(svc, media);
    let playable = candidates.iter().filter_map(held).collect();
    playable_targets(pick_dna_sounds(svc, sound_dna, &candidates), &playable)
}

pub(super) fn held(sound: &DnaSfxCandidate) -> Option<(String, Playable)> {
    let SoundAt::Media(src) = &sound.at else {
        return None;
    };
    let (src, name) = (src.clone(), sound.name.clone());
    Some((sound.id.clone(), Playable { src, name }))
}

/// The same targets, with each pick that is found online or built in imported into the media
/// library first. Also returns why a pick could not come in.
pub(crate) async fn import_dna_sfx_targets(
    svc: &AgentService,
    sound_dna: &kino_schema::SoundDna,
    media: &mut Vec<MediaRecord>,
) -> (Vec<kino_blocks::ResolvedSfxTarget>, Vec<String>) {
    let candidates = collect_editorial_dna_candidates(svc, media);
    let picks = pick_dna_sounds(svc, sound_dna, &candidates);
    let catalog = Library::load(svc).map(|library| library.catalog);
    let mut playable: HashMap<String, Playable> = candidates.iter().filter_map(held).collect();
    let mut problems = Vec::new();
    let mut wanted: Vec<DnaSfxCandidate> = Vec::new();
    for pick in &picks {
        for sound in std::iter::once(&pick.sound)
            .chain(&pick.riser)
            .chain(&pick.sub)
        {
            if !playable.contains_key(&sound.id) && !wanted.iter().any(|w| w.id == sound.id) {
                wanted.push(sound.clone());
            }
        }
    }
    for sound in wanted {
        let record = match &sound.at {
            SoundAt::Media(_) => continue,
            SoundAt::Found => crate::sound_library::found_sound_media(svc, &sound.id, media).await,
            SoundAt::Library => {
                let catalog = catalog.as_ref();
                crate::sound_library::library_sound_media(svc, catalog, &sound.id, media).await
            }
        };
        match record {
            Ok(record) => {
                let src = record_src(&record);
                let name = record.name.unwrap_or_else(|| sound.name.clone());
                playable.insert(sound.id.clone(), Playable { src, name });
            }
            Err(problem) => problems.push(format!("{}: {problem}", sound.name)),
        }
    }
    (playable_targets(picks, &playable), problems)
}

/// The candidate that fits each accent best. An accent that no candidate fits has no pick.
pub(super) fn pick_dna_sounds(
    svc: &AgentService,
    sound_dna: &kino_schema::SoundDna,
    candidates: &[DnaSfxCandidate],
) -> Vec<DnaPick> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let taste = crate::sound_rank::read_taste(&svc.config().data_dir);
    let mut accents = sound_dna.accents.clone();
    if accents.is_empty() {
        accents.push(kino_schema::AccentDna {
            offset_from_cut_s: 0.0,
            dur_s: 0.4,
            rel_db: -4.0,
            label: if sound_dna.bpm >= 120.0 {
                "impact whoosh".to_string()
            } else {
                "foley click".to_string()
            },
            clap_vec: Vec::new(),
        });
    }

    let entries: Vec<crate::sound_rank::Entry> = candidates
        .iter()
        .map(|c| crate::sound_rank::Entry {
            id: c.id.clone(),
            vector: c.clap_vec.clone(),
            seconds: c.duration_s,
            onsets: c.onsets,
        })
        .collect();

    // Find optional riser / sub companion sources for multi-layer impact hits.
    let riser_cand = candidates
        .iter()
        .find(|c| keyword_match_score("riser swell", &c.words_text) > 0);
    let sub_cand = candidates
        .iter()
        .find(|c| keyword_match_score("sub bass low boom", &c.words_text) > 0);

    let mut picks = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();

    for accent in &accents {
        let mut chosen: Option<&DnaSfxCandidate> = None;

        // 1. Primary path: 512-d CLAP prototype cosine ranking against candidates with CLAP vectors.
        if !accent.clap_vec.is_empty() && entries.iter().any(|e| e.vector.is_some()) {
            let ranked = crate::sound_rank::rank_sounds_by_clap_vector(
                &entries,
                &accent.clap_vec,
                &taste,
                &accent.label,
            );
            chosen = ranked
                .iter()
                .find(|r| !used_ids.contains(&r.id))
                .or_else(|| ranked.first())
                .and_then(|r| candidates.iter().find(|c| c.id == r.id));
        }

        // 2. Fallback: editorial keyword match against non-game local/library pool.
        if chosen.is_none() {
            let mut scored: Vec<(&DnaSfxCandidate, usize)> = candidates
                .iter()
                .map(|c| (c, keyword_match_score(&accent.label, &c.words_text)))
                .filter(|(_, score)| *score > 0)
                .collect();
            scored.sort_by(|a, b| {
                used_ids
                    .contains(&a.0.id)
                    .cmp(&used_ids.contains(&b.0.id))
                    .then(b.1.cmp(&a.1))
                    .then(a.0.id.cmp(&b.0.id))
            });
            chosen = scored.first().map(|(c, _)| *c);
        }

        if let Some(pick) = chosen {
            used_ids.insert(pick.id.clone());
            let heavy = is_heavy_impact_label(&accent.label);
            let beside = |other: Option<&DnaSfxCandidate>| {
                other.filter(|c| heavy && c.id != pick.id).cloned()
            };
            picks.push(DnaPick {
                accent: accent.clone(),
                sound: pick.clone(),
                riser: beside(riser_cand),
                sub: beside(sub_cand),
            });
        }
    }

    picks
}

/// Extract visual cut/transition timestamps in a scene for `place_sounds {from:"dna"}`.
pub(super) fn scene_cut_times(scene: &Scene) -> Vec<f64> {
    let mut cuts: Vec<f64> = Vec::new();
    for layer in &scene.layers {
        if layer.layer_type != LayerType::Video || !shown_with_groups(&scene.layers, layer) {
            continue;
        }
        let start = layer
            .animations
            .iter()
            .find_map(|a| match a {
                kino_schema::Animation::Show(s) => Some(s.start),
                _ => None,
            })
            .unwrap_or(layer.media_start);
        if start > 0.12
            && start < scene.duration - 0.15
            && !cuts.iter().any(|&c| (c - start).abs() < 0.12)
        {
            cuts.push(round2(start));
        }
    }
    cuts.sort_by(f64::total_cmp);
    cuts
}

/// Apply `place_sounds {from:"dna", ref?, scene?}` directly onto `doc`, placing CLAP-matched
/// multi-layer `Align::Land` editorial SFX hits at learned cut/transition offsets and applying
/// learned music dropouts/swells (strictly excluding Kenney game-pack defaults).
pub(crate) async fn apply_from_dna(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    state: &kino_store::AgentState,
    active_dna: Option<&kino_schema::DirectionDna>,
) -> Result<crate::reach_ops::Reached, String> {
    let (mut dna, source_label) =
        crate::footage_compose::resolve_direction_dna(svc, state, op, active_dna)?;
    // Reload full RefDna from dna_cache when sound_ref is known so 512-d CLAP prototype vectors
    // stripped by compact_for_state() are available for CLAP ranking.
    if dna.sound.accents.iter().all(|a| a.clap_vec.is_empty())
        && let Some(sound_ref) = dna.sound_ref.as_deref()
        && let Some(full_ref) = crate::footage_compose::load_cached_ref_dna(svc, sound_ref)
    {
        dna.sound = full_ref.sound;
    }

    let scene_id = op
        .get("sceneId")
        .or_else(|| op.get("scene"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            doc.scenes
                .iter()
                .find(|s| !s.is_component)
                .map(|s| s.id.clone())
        })
        .ok_or_else(|| "place_sounds {from:\"dna\"}: project has no scene.".to_string())?;
    let si = doc
        .scenes
        .iter()
        .position(|s| s.id == scene_id)
        .ok_or_else(|| format!("place_sounds {{from:\"dna\"}}: no scene \"{scene_id}\"."))?;

    let mut media = svc.media().read_all_records().unwrap_or_default();
    let (targets, problems) = import_dna_sfx_targets(svc, &dna.sound, &mut media).await;
    if targets.is_empty() {
        let mut refusal = "place_sounds {from:\"dna\"}: no non-game editorial SFX candidates found in project media, inspire sounds, or sound library."
            .to_string();
        if let Some(problem) = problems.first() {
            refusal.push_str(&format!(" The best match could not come in: {problem}"));
        } else if !dna.sound.accents.is_empty() {
            let labels: Vec<&str> = (dna.sound.accents.iter().map(|a| a.label.as_str())).collect();
            refusal.push_str(&format!(" None fits \"{}\".", labels.join("\", \"")));
        }
        return Err(refusal);
    }

    let mut next = doc.clone();
    let fps = fps_of(doc);
    let scene = &mut next.scenes[si];
    let scene_dur = scene.duration;

    // Detect dense tracks (fast DnB/EDM/rock or wall-of-sound loudness) and switch to sparse,
    // attenuated song-led accents so SFX never fight the drums/bass.
    let music_maps = crate::music_maps::music_maps_for(svc, scene);
    let music_lufs: Vec<f64> = scene
        .layers
        .iter()
        .filter(|l| l.layer_type == LayerType::Audio && !l.id.starts_with("sfx-"))
        .filter_map(|l| {
            let file = crate::audio_measure::library_file(svc, l)?;
            let raw = std::fs::read_to_string(format!("{}.lufs", file.display())).ok()?;
            let val: Value = serde_json::from_str(&raw).ok()?;
            if let Some(i) = val
                .get("integrated")
                .or_else(|| val.get("integratedLufs"))
                .and_then(Value::as_f64)
            {
                return Some(i);
            }
            let curve = val.get("lufs")?.as_array()?;
            let loud: Vec<f64> = curve
                .iter()
                .filter_map(Value::as_f64)
                .filter(|v| v.is_finite() && *v > -50.0)
                .collect();
            (!loud.is_empty()).then(|| loud.iter().sum::<f64>() / loud.len() as f64)
        })
        .collect();
    let dense_track = detect_dense_track(&music_maps, &music_lufs);

    // Replace previous DNA SFX layers idempotently.
    scene.layers.retain(|l| !l.id.starts_with("sfx-dna-"));

    let mut cuts = scene_cut_times(scene);
    if cuts.is_empty() && scene_dur > 1.5 {
        cuts.push(round2(scene_dur * 0.35));
        if scene_dur > 4.0 {
            cuts.push(round2(scene_dur * 0.70));
        }
    }
    let selected_cuts: Vec<f64> = if dense_track && cuts.len() > 4 {
        (0..4).map(|i| cuts[(i * (cuts.len() - 1)) / 3]).collect()
    } else {
        cuts.iter().copied().take(MAX_ACTIONS).collect()
    };
    let dense_gain = if dense_track { 0.63 } else { 1.0 };

    let mut placed_names: Vec<String> = Vec::new();
    let mut total_layers = 0usize;
    for (idx, cut_at) in selected_cuts.into_iter().enumerate() {
        let target = &targets[idx % targets.len()];
        let land_at = (cut_at + f64::from(target.offset_from_cut_s))
            .clamp(0.05, (scene_dur - 0.12).max(0.06));
        let base_vol =
            (0.85 * 10_f64.powf(f64::from(target.rel_db.clamp(-18.0, 3.0)) / 20.0) * dense_gain)
                .clamp(0.14, 0.95);
        let spec = SfxChoreographySpec {
            id_prefix: format!("sfx-dna-{}", idx + 1),
            land_at,
            fps,
            transient_src: target.src.clone(),
            transient_peak_offset_s: target.peak_offset_s,
            transient_duration_s: target.duration_s.clamp(0.18, 1.6),
            riser_src: target.riser_src.clone(),
            riser_duration_s: 0.42,
            riser_reverse: false,
            sub_body_src: target.sub_src.clone(),
            sub_duration_s: 0.60,
            reverb_tail: None,
            room_tone_src: None,
            room_tone_span: None,
            room_tone_volume: 0.08,
            base_volume: round2(base_vol),
        };
        if let Ok(built) = build_layered_sfx_hit(&spec, scene_dur) {
            total_layers += built.layers.len();
            scene.layers.extend(built.layers);
            if !placed_names.contains(&target.name) {
                placed_names.push(target.name.clone());
            }
        }
    }

    // Apply learned pre-drop music dropout/swell when SoundDna requests it.
    let mut dropout_applied = false;
    if dna.sound.dropout_before_drop > 0.05
        && let Some(music_layer) = scene.layers.iter_mut().find(|l| {
            l.layer_type == LayerType::Audio && !l.id.starts_with("sfx-") && l.volume > 0.0
        })
    {
        let already = music_layer
            .animations
            .iter()
            .any(|a| a.id().ends_with(".dropout"));
        let drop_at = cuts
            .iter()
            .copied()
            .find(|&t| t >= scene_dur * 0.25)
            .unwrap_or(scene_dur * 0.5);
        let dip_len = f64::from(dna.sound.dropout_before_drop).clamp(0.2, 0.75);
        let dip_start = (drop_at - dip_len).max(0.1);
        let vocal_in_dropout = dense_track
            && music_maps.get(&music_layer.src).is_some_and(|map| {
                if !map.vocals_measured {
                    return false;
                }
                let song_dip = music_layer.media_offset + (dip_start - music_layer.media_start);
                let song_end = song_dip + dip_len;
                map.voice
                    .iter()
                    .any(|&[from, to]| song_end > from + 0.2 && song_dip < to - 0.2)
            });
        if !already && !vocal_in_dropout {
            let base_vol = music_layer.volume;
            if let Ok(dip_anim) = serde_json::from_value::<kino_schema::Animation>(json!({
                "id": format!("{}.dropout", music_layer.id),
                "name": "DNA pre-drop dropout",
                "kind": "custom",
                "start": round2(dip_start),
                "duration": round2(dip_len * 0.65),
                "easing": [0.4, 0.0, 0.2, 1.0],
                "from": { "volume": base_vol },
                "to": { "volume": round2((base_vol * 0.18).max(0.08)) },
            })) {
                music_layer.animations.push(dip_anim);
                dropout_applied = true;
            }
            if let Ok(swell_anim) = serde_json::from_value::<kino_schema::Animation>(json!({
                "id": format!("{}.swell", music_layer.id),
                "name": "DNA drop swell",
                "kind": "custom",
                "start": round2(dip_start + dip_len * 0.65),
                "duration": round2(dip_len * 0.35 + 0.12),
                "easing": [0.22, 1.0, 0.36, 1.0],
                "from": { "volume": round2((base_vol * 0.18).max(0.08)) },
                "to": { "volume": round2((base_vol * 1.08).min(0.95)) },
            })) {
                music_layer.animations.push(swell_anim);
            }
        }
    }

    let note = format!(
        "place_sounds from {source_label}: placed {total_layers} Align::Land SFX layer(s) ({}){}{}",
        placed_names.join(", "),
        if dense_track {
            "; song-led dense-track mix (sparse accents, -4 dB)"
        } else {
            ""
        },
        if dropout_applied {
            "; applied pre-drop music dropout/swell"
        } else {
            ""
        }
    );
    let mut notes = vec![note];
    if !problems.is_empty() {
        notes.push(format!("not placed: {}", problems.join("; ")));
    }
    Ok(crate::reach_ops::Reached {
        document: next,
        notes,
    })
}

/// True when the scene's music track is dense enough that heavy SFX layering fights the mix
/// (fast BPM >= 145 such as DnB/hard EDM/fast rock, mean energy >= 72, or loudness >= -11.5 LUFS).
pub(crate) fn detect_dense_track(
    maps: &HashMap<String, std::sync::Arc<kino_audio_plan::MusicMap>>,
    measured_lufs: &[f64],
) -> bool {
    if measured_lufs.iter().any(|&l| l.is_finite() && l >= -11.5) {
        return true;
    }
    maps.values().any(|map| {
        let fast = map.bpm.is_finite() && map.bpm >= 145.0;
        let loud = !map.energy.is_empty()
            && (map.energy.iter().map(|&e| e as f64).sum::<f64>() / map.energy.len() as f64)
                >= 72.0;
        fast || loud
    })
}
