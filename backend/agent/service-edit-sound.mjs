// Scene sound actions, sound-effect placement, room ducking, and board sound notes.
import { readFile, stat } from "node:fs/promises";
import path from "node:path";
import { applyOperations } from "../../engine/operations.js";
import { parseDocument } from "../../engine/model.js";
import { projectFps } from "../../engine/frameRate.js";
import { refName } from "./describe.mjs";
import { heldSoundFor, missingSoundText } from "./sound-find.mjs";
import { FOOTAGE_VERSION } from "../footage/analyze.mjs";
import { NONE } from "../../engine/board.js";
import { boardKeepOps, keptDuck, shotFileSpan, shotKeep, silentBoardLine } from "../../engine/boardSound.js";
import { videoScene } from "./quality.mjs";
import { briefSaysNoCaptions, materialSteps, musicFact, offeredOpen, voiceFact } from "./material-steps.mjs";
import { techniquesUsed } from "../../engine/quality/techniques.js";
import { catalogLevel, effectRoom, KIND_WORDS as SOUND_KIND_WORDS, planSoundPass, ROOM_DUCK_MOST, transientOf, visibleActions } from "../../engine/soundActions.js";
import { centroidAt, centroidTrack, EDIT_KINDS, MATCH_BRIGHTNESS, pickForHit, THEMED_FAMILIES, themesCalledFor } from "../../engine/sfxFeatures.js";
import { planSongMoves } from "../../engine/songMoves.js";
import { movesChanged, noEffectsAsked, SILENT_MIN, silentHitCount, songHits } from "./silent-hits.mjs";
import { footageCueTime } from "../../engine/footageCues.js";
import { measurePeakWindows, sceneSoundClips } from "../export.mjs";
import { decodeMono } from "../audio-analysis.mjs";
import { makeTempFolder, removeTempFolder } from "../temp-folders.mjs";
import { kinoTimeline } from "../../engine/quality/kinoTimeline.js";
import { mediaPlaybackRange } from "../../engine/playback.js";
import { isLibraryId } from "../sound-library.mjs";
import { createHeardCache, HEARD_MAX_SECONDS } from "../sound-heard.mjs";
import { LIMITER_CEILING_DB, peakOver } from "../audio-levels.mjs";
import { dipAt, PEAK_RAMP } from "../../engine/peakTrim.js";
import { mediaIdFromSource } from "../../engine/replaceMedia.js";
import { measureLoudnessCurve } from "../loudness-curve.mjs";
import { clipLinesText } from "../../engine/speech.js";
import { call as nextOf } from "./next-call.mjs";
import { AgentError, soundError } from "./service-help.mjs";

export function createServiceEditSound(ctx) {
  const { agentState, audioPeaks, deps, loudnessCurves, operationContext, transcripts } = ctx;
  // The scene's visible actions (engine/soundActions.js): kino's moves from the scene's timeline
  // model, and its clips' impacts and light from their saved measurements only (a clip not measured
  // yet is counted, not decoded here). Returns {actions, more, unmeasured}.
  async function sceneSoundActions(document, scene) {
    const fonts = await ctx.fontsFor(document);
    const model = kinoTimeline(document, scene.id, { fonts, fps: projectFps(document) });
    const { events, unmeasured } = await savedClipEvents(document, scene);
    const found = visibleActions(techniquesUsed(model), events, document.cues ?? [], { fps: model.fps || 30 });
    return { ...found, unmeasured };
  }

  // The scene's clips' impacts and light in scene time, from their saved measurements only (up to
  // 12 clips): {events: [{kind, at, layer, from?}], unmeasured}.
  async function savedClipEvents(document, scene) {
    const events = [];
    let unmeasured = 0;
    for (const layer of scene.layers.filter((item) => item.type === "video" && item.src).slice(0, 12)) {
      const id = mediaIdFromSource(layer.src);
      let saved = null;
      try { saved = id && deps.mediaRoot ? JSON.parse(await readFile(path.join(deps.mediaRoot, `${id}.footage-v${FOOTAGE_VERSION}`), "utf8")) : null; } catch { saved = null; }
      if (!Array.isArray(saved?.events)) { unmeasured += 1; continue; }
      for (const event of saved.events) {
        if (event.kind !== "impact" && event.kind !== "light") continue;
        try {
          const placed = footageCueTime(document, layer.id, event.t);
          if (!placed.shown || placed.layer.id !== layer.id) continue;
          const from = event.from !== undefined ? footageCueTime(document, layer.id, event.from).time : undefined;
          events.push({ kind: event.kind, at: placed.time, layer: layer.id, ...(from !== undefined ? { from } : {}) });
        } catch { /* an animated speed has no steady time: left out */ }
      }
    }
    return { events, unmeasured };
  }

  // The sound line's count (silent-hits.mjs): the scene's visible actions on the song's hits with no
  // sound effect. `uses` is the check's {tag: [{at, itemId}]} for the scene (findingsFor uses), so
  // no timeline is built again; the clips' events are their saved measurements. 0 without a song
  // kino heard a beat in, or when the brief or the person's notes say no sound effects.
  async function silentHitsIn(document, scene, uses, saved) {
    const hits = uses ? songHits(document, scene) : [];
    if (!hits.length || noEffectsAsked(ctx.askedItems(saved, { guessed: true }))) return 0;
    const fps = projectFps(document);
    const { events } = await savedClipEvents(document, scene);
    return silentHitCount(visibleActions(uses, events, [], { fps }).all, hits, scene, { fps });
  }

  // The scene this edit changed the moves of with the most silent hits (at least SILENT_MIN), as
  // {count, scene: its name or code}; null when none.
  async function silentMovesOf(before, after, changes, uses, codes) {
    let best = null;
    let saved;
    for (const scene of after.scenes ?? []) {
      if (scene.isComponent || !uses?.[scene.id] || !songHits(after, scene).length) continue;
      if (!movesChanged((before.scenes ?? []).find((item) => item.id === scene.id), scene, changes)) continue;
      saved ??= await agentState.read(after.id).catch(() => null);
      const count = await silentHitsIn(after, scene, uses[scene.id], saved);
      if (count >= SILENT_MIN && count > (best?.count ?? 0)) best = { count, scene: refName(scene.id, codes), songMoves: songMovesOffered(after, scene, uses[scene.id]) };
    }
    return best;
  }

  // The song pass's picks in `scene` (engine/songMoves.js), which place_sounds {at:"all"} makes: the
  // sound line names them. The picture's actions come from the check's uses; nothing is measured.
  function songMovesOffered(document, scene, uses) {
    try {
      const fps = projectFps(document);
      return planSongMoves(document, scene, { actions: visibleActions(uses, [], [], { fps }).all, fps }).moves;
    } catch { return []; }
  }

  // The sound stop's fact line (lead decision): effects placed against the visible actions found, in
  // the video's scene. A fact, never a finding: zero effects stays a valid mix. Empty when nothing is known.
  async function effectsLineOf(document) {
    const scene = videoScene(document) ?? document.scenes?.[0];
    if (!scene) return "";
    const found = await sceneSoundActions(document, scene).catch(() => null);
    if (!found) return "";
    const placed = scene.layers.filter((layer) => layer.type === "audio" && /^sfx-/.test(layer.id)).length;
    if (!placed && !found.all.length) return "";
    return `Sound effects: ${placed} on ${found.all.length} visible ${found.all.length === 1 ? "action" : "actions"}.`;
  }

  // The facts materialSteps reads (material-steps.mjs), from what kino keeps: saved transcripts only
  // (nothing is heard here), the video scene's layers and its visible actions from saved measurements.
  async function materialFactsOf(document, state) {
    const scene = videoScene(document) ?? document.scenes?.[0];
    if (!scene) return null;
    const several = document.scenes.filter((entry) => !entry.isComponent).length > 1;
    const voices = [];
    const music = [];
    for (const layer of scene.layers) {
      if (!layer.src || layer.enabled === false || (layer.type !== "audio" && layer.type !== "video") || /^sfx-/.test(layer.id)) continue;
      let file;
      try { file = ctx.mediaFileOf(layer); } catch { continue; }
      if (await ctx.isMusicFile(file)) {
        const fact = layer.type === "audio" ? musicFact(scene, layer) : null;
        if (fact) music.push(fact);
        continue;
      }
      const transcript = transcripts.saved ? await transcripts.saved(file, document, layer).catch(() => null) : null;
      const fact = voiceFact(scene, layer, transcript);
      if (fact?.words.length) voices.push(fact);
    }
    const found = await sceneSoundActions(document, scene).catch(() => null);
    return {
      scene: several ? (scene.name ?? scene.id) : null, voices, music,
      captions: scene.layers.some((layer) => layer.type === "text" && layer.role === "caption"),
      noCaptions: briefSaysNoCaptions(state?.brief),
      actions: found?.all ?? [],
      effects: scene.layers.filter((layer) => layer.type === "audio" && /^sfx-/.test(layer.id)).length,
    };
  }

  // The first material step still open (offered once per revision of its layers), as a next call
  // carrying its why; the offer is recorded in the agent state. null when none applies.
  async function materialNext(record, state) {
    const facts = await materialFactsOf(record.document, state).catch(() => null);
    const open = facts ? offeredOpen(materialSteps(facts), state.materialOffered, record.revision) : null;
    if (!open) return null;
    const before = state.materialOffered?.[open.key];
    if (!before || before.sig !== open.sig) {
      await agentState.update(record.document.id, (draft) => { draft.materialOffered = { ...(draft.materialOffered ?? {}), [open.key]: { sig: open.sig, rev: record.revision } }; });
    }
    return { ...nextOf(open.call.tool, open.call.input), why: open.why, step: open.step };
  }

  // A whip pan takes a whoosh this long at most (the study's edit-pack whooshes: 0.5 to 2.1 s, median 0.95).
  const WHIP_SECONDS = 1.2;

  // The library sounds offered for one action kind, in this project's order, skipping files the scene plays.
  // A move kind offers measured edit sounds only (engine/sfxFeatures.js EDIT_KINDS: never a game pack's or a tone).
  function offersFor(kind, document, scene, media, count = 3) {
    const played = new Set(scene.layers.map((layer) => mediaIdFromSource(layer.src)).filter(Boolean));
    const skip = new Set(media.filter((item) => played.has(item.id) && String(item.credit?.id ?? "").startsWith("sfx:")).map((item) => item.credit.id.slice(4)));
    return deps.soundLibrary?.offerSounds?.(SOUND_KIND_WORDS[kind] ?? kind, { seed: document.id, skip, low: kind === "impact", count, ...(EDIT_KINDS[kind] ? { edit: EDIT_KINDS[kind] } : {}), ...(kind === "whip" ? { maxSeconds: WHIP_SECONDS } : {}) }) ?? [];
  }

  // The song's brightness (spectral centroid every 0.1 s, engine/sfxFeatures.js centroidTrack), so
  // the pass picks effects as bright as the song at each hit. One decode a file, kept by its size
  // and modified time; at most SONG_BRIGHTNESS_LIMIT files (the oldest goes first).
  const SONG_BRIGHTNESS_LIMIT = 8;

  const songBrightness = new Map();

  async function songBrightnessOf(file) {
    const { size, mtimeMs } = await stat(file);
    const key = `${file}:${size}:${mtimeMs}`;
    if (!songBrightness.has(key)) {
      if (songBrightness.size >= SONG_BRIGHTNESS_LIMIT) songBrightness.delete(songBrightness.keys().next().value);
      songBrightness.set(key, decodeMono(file).then(({ samples, sampleRate }) => centroidTrack(samples, sampleRate)).catch((error) => { songBrightness.delete(key); throw error; }));
    }
    return songBrightness.get(key);
  }

  // What a sound with no stored record (the person's own file, a changed kit cut) sounds like: facts and
  // CLAP labels, once per file size and modified time (backend/sound-heard.mjs), at most 64 files.
  const heardCache = createHeardCache({ embed: (samples, rate) => deps.embedSound?.(samples, rate), decode: decodeMono });

  // Words in the brief, the person's messages or the song's name that call for a game, sci-fi or cartoon sound.
  // The brief's never line refuses a family ("no game sounds"), and a refused family is never asked (themesCalledFor).
  async function themesAskedFor(document, scene) {
    const saved = await agentState.read(document.id).catch(() => null);
    const lines = (value) => (Array.isArray(value) ? value : [value]).map((entry) => (typeof entry === "string" ? entry : entry?.text));
    const fields = Object.entries(saved?.brief?.fields ?? {});
    const said = [...fields.filter(([name]) => name !== "never").flatMap(([, value]) => lines(value)),
      ...scene.layers.filter((layer) => layer.type === "audio" && !/^sfx-/.test(layer.id)).map((layer) => `${layer.name ?? ""} ${String(layer.src ?? "").split("/").pop()}`)].filter(Boolean).join("\n");
    const never = fields.filter(([name]) => name === "never").flatMap(([, value]) => lines(value)).filter(Boolean).join("\n");
    return themesCalledFor({ said, never });
  }

  // Each action's offers ({id: [sound]}): the nth action of a kind starts n places further along its
  // kind's list, so three impacts are offered three files, and place_sounds places what was offered.
  function offersForActions(actions, document, scene, media) {
    const pools = new Map(), seen = new Map(), offers = {};
    for (const action of actions) {
      if (!pools.has(action.kind)) pools.set(action.kind, offersFor(action.kind, document, scene, media, 6));
      const pool = pools.get(action.kind), n = seen.get(action.kind) ?? 0;
      seen.set(action.kind, n + 1);
      offers[action.id] = pool.length ? [0, 1, 2].map((step) => pool[(n + step) % pool.length]).filter((sound, index, list) => list.indexOf(sound) === index) : [];
    }
    return offers;
  }

  // A sound may play this many times in one at:"all" pass, never on two neighboring actions.
  const PASS_REPEATS = 2;

  // The pass chooses each hit's sound by brightness from this many of its kind (the kit has 26 whooshes).
  const PASS_POOL = 40;

  // place_sounds at:"all": every visible action without an effect near it, its transient on the
  // song's hit within 3 frames (engine/soundActions.js planSoundPass); the files are each action's
  // offers, then its kind's next ones, rotated. Pushes the sounds and returns the engine's `pass`.
  async function soundPass(document, scene, actions, { offered, media, operation, soundOf, sounds, brightness = null }) {
    // The transients of the effects already there (scene s): a reversed swell's is its end.
    const existing = [];
    for (const layer of scene.layers.filter((item) => item.type === "audio" && /^sfx-/.test(item.id) && item.src)) {
      const start = Number(layer.mediaStart ?? 0);
      if (layer.mediaReverse) { existing.push({ id: layer.id, time: start + Number(layer.mediaDuration ?? 0) }); continue; }
      let peaks = null;
      try { peaks = await audioPeaks.get(ctx.mediaFileOf(layer)); } catch { peaks = null; }
      existing.push({ id: layer.id, time: start + transientOf(peaks) - Number(layer.mediaOffset ?? 0) });
    }
    const plan = planSoundPass(actions, document.cues ?? [], { fps: projectFps(document), duration: scene.duration, effects: existing.map((entry) => entry.time), rhythm: document.rhythm });
    const pools = new Map(), uses = new Map(), files = new Map(), unsounded = [];
    let previous = null, synced = 0;
    for (const entry of plan.place) {
      const { action } = entry;
      if (!pools.has(action.kind)) pools.set(action.kind, offersFor(action.kind, document, scene, media, PASS_POOL));
      // An air or click sound as bright as the song at the hit (MATCH_BRIGHTNESS), fewest uses first, never twice in a row.
      const candidates = [...new Map([...(offered[action.id] ?? []), ...pools.get(action.kind)].map((sound) => [sound.id, sound])).values()];
      const pick = pickForHit(candidates, { near: MATCH_BRIGHTNESS.has(action.kind) ? brightness?.(entry.at) ?? 0 : 0, uses, previous, repeats: PASS_REPEATS });
      if (!pick) { unsounded.push({ action: action.id, kind: action.kind, ...(candidates.length ? {} : { none: true }) }); continue; }
      uses.set(pick.id, (uses.get(pick.id) ?? 0) + 1);
      previous = pick.id;
      if (!files.has(pick.id)) files.set(pick.id, await librarySoundMedia(`sfx:${pick.id}`, media));
      sounds.push(await soundOf(files.get(pick.id), { at: entry.at, kind: action.kind, action, tags: action.tags, under: operation.under, swell: entry.swell && operation.swell !== false }));
      if (entry.cue) synced += 1;
    }
    const off = plan.off.map(({ action, nearest }) => ({ action: action.id, at: action.at, nearest }));
    const round2 = (value) => Math.round(value * 100) / 100;
    const retime = off.length ? `edit {ops:[{op:"retime", scene:"${scene.id}", snap:"song", from:${round2(Math.max(0, Math.min(...off.map((entry) => entry.at)) - 0.1))}, to:${round2(Math.min(scene.duration, Math.max(...off.map((entry) => entry.at)) + 0.1))}}]}` : null;
    return {
      off, unsounded, synced,
      // An action covered by a sound this pass placed earlier names no layer (it lands on the same hit).
      covered: plan.covered.map((action) => ({ action: action.id, layer: existing.find((entry) => Math.abs(entry.time - action.at) <= 0.15 + 1e-9)?.id ?? "a sound on the same hit" })),
      ...(retime ? { retime } : {}),
    };
  }

  // place_sounds {sceneId, at: ["a2" | seconds | {at, sound?, what?, under?}], under?}: each entry
  // becomes {at, kind, src, peaks, curve, peak} for the engine (soundActions.js applyPlaceSounds),
  // with the scene's beds (audio and video layers playing 3 s or more, not a voice) and their curves.
  async function runPlaceSounds(document, operation, work) {
    const scene = document.scenes.find((item) => item.id === operation.sceneId);
    if (!scene) throw new Error(`Scene ${operation.sceneId} was not found.`);
    const everything = operation.at === "all";
    const entries = everything ? [] : (Array.isArray(operation.at) ? operation.at : [operation.at]).map((entry) => (entry && typeof entry === "object" ? entry : { at: entry }));
    const needsActions = everything || entries.some((entry) => typeof entry.at === "string");
    const { all = [] } = needsActions ? await sceneSoundActions(document, scene) : {};
    // The edit kit downloads in the background on the first placement by action (sound-kit.mjs
    // start, never awaited): this pass uses what is on disk now, and the receipt says so.
    let kitNote = null;
    if (needsActions && all.length) {
      const kit = deps.soundLibrary?.ensureKit?.();
      if (kit?.state === "downloading") kitNote = `edit kit downloading (${kit.have} of ${kit.of} packs so far): the next pass uses it`;
      else if (kit?.state === "failed") kitNote = `edit kit not fetched (${kit.reason}); ${kit.have} of ${kit.of} packs on disk, tried again in 30 min`;
    }
    const media = (await deps.listMedia?.()) ?? [];
    const offered = needsActions ? offersForActions(all, document, scene, media) : {};
    const taken = new Set();
    const sounds = [];
    // Each file is measured once per call (a file placed twice reads its waveform and loudness once).
    const measured = new Map();
    let themesCalled = null;
    // The game, sci-fi or cartoon families this pass may offer: the brief's (never refuses one) and the ones the words of this entry name ("what: laser zap"), unless the brief's never line refuses them.
    async function themesFor(what) {
      const called = (themesCalled ??= await themesAskedFor(document, scene));
      return [...new Set([...called.asked, ...themesCalledFor({ said: String(what ?? "") }).asked])].filter((family) => !called.refused.includes(family));
    }
    // One sound entry for the engine: the file's transient, its loudness and its kind's louder pool.
    async function soundOf(file, { at, kind, action = null, tags = null, what, under, swell = false }) {
      const src = file.src ?? `/api/media/${file.id}`;
      const fileOnDisk = ctx.mediaFileOf({ src });
      if (!measured.has(src)) {
        const peaks = await audioPeaks.get(fileOnDisk).catch(() => null);
        // An effect (3 s or shorter) is measured with 0.4 s of silence after it, so its loudest 400 ms
        // window is read even when the sound is shorter than one. The plain curve misses that window
        // (a 0.3 s file reads [null, null, -12.5]), and the catalog peak less a guessed 12 dB stood in:
        // the run 8 render then heard the effects 0 to 0.7 LU over the song's momentary reading
        // (.scratch/barwave/wave/sounds-on-actions-review/RESULT.md has the before and after).
        const curve = await (!(Number(file.duration) > 3) ? measureLoudnessCurve(fileOnDisk, undefined, { pad: 0.4 }) : Promise.reject(new Error("long")))
          .catch(() => loudnessCurves.get(fileOnDisk)).catch(() => null);
        measured.set(src, { peaks, curve });
      }
      const { peaks, curve } = measured.get(src);
      const libraryId = String(file.credit?.id ?? "").replace(/^sfx:/, "");
      const listed = libraryId ? deps.soundLibrary?.catalog?.().sounds?.find((sound) => sound.id === libraryId) : undefined;
      // The library sounds of the same kind with their measured level (catalogLevel): the receipt
      // offers the next louder one when this sound reaches the volume limit short of its aim.
      const kindWords = what ?? SOUND_KIND_WORDS[kind];
      const edit = what === undefined && EDIT_KINDS[kind] ? { edit: EDIT_KINDS[kind] } : {};
      const pool = kindWords ? (deps.soundLibrary?.offerSounds?.(kindWords, { seed: document.id, low: kind === "impact" || what !== undefined, count: 40, themes: await themesFor(what), ...edit }) ?? [])
        .filter((sound) => sound.id !== libraryId).map((sound) => ({ id: sound.id, level: catalogLevel(sound), family: sound.heard?.family })).filter((sound) => Number.isFinite(sound.level)) : [];
      const level = catalogLevel(listed);
      // What it sounds like: the catalog's stored record, else measured now (a file under 10 s only).
      const heard = listed?.heard ?? (Number(file.duration) <= HEARD_MAX_SECONDS ? await heardCache.get(fileOnDisk).catch(() => null) : null);
      let themeAsked = false;
      if (heard?.family && THEMED_FAMILIES.includes(heard.family)) themeAsked = (themesCalled ??= await themesAskedFor(document, scene)).asked.includes(heard.family);
      return { at, kind: kind ?? "hit", ...(action ? { action: action.id, tags } : {}), src, name: file.name, duration: file.duration, peaks, curve, peak: listed?.peak,
        ...(heard ? { heard } : {}), ...(themeAsked ? { themeAsked } : {}),
        ...(Number.isFinite(level) ? { level } : {}), ...(pool.length ? { pool } : {}), ...(Number.isFinite(under) ? { under } : {}), ...(swell ? { swell: true } : {}) };
    }
    // Beds: what the effect plays over. A voice (a saved transcript) is not a bed; a sound effect is
    // not either. The first song among them (an audio layer of a music file) gives the pass's swells.
    const beds = [];
    let song = null;
    for (const layer of scene.layers) {
      if (!layer.src || (layer.type !== "audio" && layer.type !== "video") || /^sfx-/.test(layer.id) || Number(layer.volume ?? 1) <= 0) continue;
      const range = mediaPlaybackRange(layer, scene.duration);
      if (!range || range.duration < 3) continue;
      try {
        const file = ctx.mediaFileOf(layer);
        const music = await ctx.isMusicFile(file);
        if (!music && Array.isArray((await transcripts.saved?.(file, document, layer).catch(() => null))?.words)) continue;
        if (music && layer.type === "audio") song ??= layer.id;
      } catch { continue; }
      beds.push(layer.id);
    }
    song ??= beds.find((id) => scene.layers.find((layer) => layer.id === id)?.type === "audio") ?? null;
    // The song's brightness at a scene time (its media time there), for the pass's picks: 0 (no
    // preference) without a song, with a speed change, or when it cannot be decoded.
    let brightness = null;
    const songLayer = everything && song ? scene.layers.find((layer) => layer.id === song) : null;
    const songRange = songLayer ? mediaPlaybackRange(songLayer, scene.duration) : null;
    if (songRange && !songRange.remapped) {
      const track = await songBrightnessOf(ctx.mediaFileOf(songLayer)).catch(() => null);
      if (track) brightness = (at) => centroidAt(track, songRange.offset + (at - songRange.start));
    }
    const pass = everything ? await soundPass(document, scene, all, { offered, media, operation, soundOf, sounds, brightness }) : null;
    for (const entry of entries) {
      let at = entry.at, kind = entry.kind, action = null, tags = null;
      if (typeof at === "string") {
        action = all.find((item) => item.id === at.trim().toLowerCase());
        if (!action) throw new AgentError("bad_input", `place_sounds: no action "${at}" in ${scene.name ?? scene.id}${all.length ? ` (${all.length}: ${all.slice(0, 6).map((item) => `${item.id} ${item.at}`).join(", ")})` : ""}. library {topic:"sounds", actions:true} lists them; a time in seconds places one anywhere.`);
        ({ at, kind } = { at: action.at, kind: kind ?? action.kind });
        tags = action.tags;
      }
      if (!Number.isFinite(at)) throw new AgentError("bad_input", "place_sounds at lists action ids (\"a2\"), seconds, or {at, sound?, what?}.");
      let file = null;
      if (entry.sound !== undefined) {
        const wanted = String(entry.sound).trim();
        if (isLibraryId(wanted)) file = await librarySoundMedia(wanted, media);
        else file = media.find((item) => [item.id, item.src, item.name].some((value) => String(value ?? "") === wanted)) ?? media.find((item) => item.id === mediaIdFromSource(wanted));
        if (!file) throw new AgentError("not_found", `place_sounds: no sound "${wanted}" in the media library. sfx:<id> (library sounds) or an imported file's name.`);
      } else {
        const words = entry.what ?? (kind ? SOUND_KIND_WORDS[kind] : null);
        if (!words) throw new AgentError("bad_input", `place_sounds at ${at}: say what the sound is ({at:${at}, what:"whoosh"}) or give sound (sfx:<id> or a file).`);
        // The person's own import whose name or credit has every word comes before the library.
        const played = new Set(scene.layers.filter((layer) => !/^sfx-/.test(layer.id)).map((layer) => mediaIdFromSource(layer.src)).filter(Boolean));
        file = entry.what !== undefined ? heldSoundFor(words, media, { skip: played, all: true }) : null;
        const pool = file ? [] : entry.what !== undefined
          ? deps.soundLibrary?.offerSounds?.(entry.what, { seed: document.id, low: true, count: 6, themes: await themesFor(entry.what) }) ?? []
          : action ? [...(offered[action.id] ?? []), ...offersFor(kind, document, scene, media, 6)] : offersFor(kind, document, scene, media, 6);
        const pick = pool.find((sound) => !taken.has(sound.id)) ?? pool[0];
        if (pick) {
          taken.add(pick.id);
          file = await librarySoundMedia(`sfx:${pick.id}`, media);
        } else if (!file) {
          // Not in the library: a held sound with some of the words, else the finder call.
          file = heldSoundFor(words, media, { skip: played });
          if (!file) throw new AgentError("not_found", missingSoundText(String(words), deps.soundLibrary?.nearestKinds?.(words) ?? [], ctx.soundSearchOn()));
        }
        kind ??= String(entry.what ?? words).split(/\s+/)[0];
      }
      sounds.push(await soundOf(file, { at, kind, action, tags, what: entry.what, under: entry.under }));
    }
    const resolved = { type: "place_sounds", sceneId: scene.id, sounds, beds, levels: await ctx.levelsOf(document, beds), ...(Number.isFinite(operation.under) ? { under: operation.under } : {}),
      ...(pass ? { pass, pump: operation.pump !== false, ...(song ? { song } : {}) } : {}),
      // The song pass (engine/songMoves.js) after the effects, on by default: song:false stops it.
      ...(pass && operation.song !== false ? { songMoves: { actions: all.map((action) => ({ at: action.at, kind: action.kind })), fps: projectFps(document) } } : {}) };
    const context = await operationContext(document, [resolved]);
    if (work.reports) context.reports = work.reports;
    const next = parseDocument(applyOperations(document, [resolved], context));
    const capped = await roomForPlaced(document, scene, next.scenes.find((item) => item.id === scene.id));
    const report = work.reports?.get(resolved);
    if (report && kitNote) report.summary += ` · ${kitNote}`;
    if (report && capped.length) {
      report.peaks = capped;
      report.summary += ` · peak: ${capped.map(roomLine).join("; ")}; so the mix stays under the limiter (${LIMITER_CEILING_DB} dBFS)`;
    }
    // The report belongs to the agent's operation (the receipt reads reports by operation).
    if (work.reports?.has(resolved)) { work.reports.set(operation, work.reports.get(resolved)); work.reports.delete(resolved); }
    return next;
  }

  // Room under the sounds place_sounds just added to `after` (vs `before`, the scene it was placed
  // in) where the mix passes the master limiter's ceiling with one playing: the sounds under each
  // such place dip there ("Peak down"/"Peak up", engine/peakTrim.js dipAt: PEAK_RAMP in and out, so
  // 0.2 s for one 0.1 s window over) by what it is over, at most ROOM_DUCK_MOST dB, and the new sound
  // keeps the level it was placed at. It comes down only for what the dip cannot fit (it alone
  // passes the ceiling, or the rest is too loud for the deepest dip), or where a voice plays there (a
  // voice is never dipped under a hit) or a dip cannot follow a volume moving there: then by (ceiling
  // - rest) / (mix - rest), as before. engine/soundActions.js effectRoom sizes both from the measured
  // 0.1 s peaks: the new sounds' share of the peak, not their own peak summed in phase. The mix is
  // measured once with them (mixPeaksOf, kept for the next check); nothing more runs when no place
  // has a new sound, or when the default render's "auto" gain alone keeps every peak under the
  // ceiling (as check {fix:"auto"} leaves it). Then one FFmpeg run for the rest of the mix and one
  // per new sound there. [{layer, at, ownDbfs, restDbfs, overDb, factor, volume, dip?: {db, seconds,
  // from, to, layers}, why?}]; [] when nothing passes or the sound cannot be read. A place where the
  // rest alone passes the ceiling is left to the "mix:" line.
  async function roomForPlaced(document, before, after) {
    const old = new Set(before.layers.map((layer) => layer.id));
    // place_sounds names every layer it adds sfx-<kind>-<n> (a song split by the song pass is not one).
    const added = after.layers.filter((layer) => !old.has(layer.id) && layer.type === "audio" && layer.src && /^sfx-/.test(layer.id));
    if (!added.length || !deps.mediaRoot) return [];
    const addedIds = new Set(added.map((layer) => layer.id));
    const mix = await ctx.mixPeaksOf(after).catch(() => null);
    if (!mix || (mix.auto && !mix.auto.places && !mix.auto.held)) return [];
    const places = mix.places.filter((place) => place.playing.some((clip) => addedIds.has(clip.layerId)));
    if (!places.length) return [];
    const until = Math.min(after.duration, Math.max(...places.map((place) => place.to)) + 0.1);
    const linear = (db) => 10 ** (db / 20);
    const round1 = (value) => Math.round(10 * value) / 10;
    const ceiling = linear(LIMITER_CEILING_DB);
    const directory = await makeTempFolder("kino-mix-");
    try {
      const clips = await sceneSoundClips(after, { mediaRoot: deps.mediaRoot, directory, duration: after.duration });
      const rest = await measurePeakWindows(clips.filter((clip) => !addedIds.has(clip.layerId)), until);
      const owns = new Map();
      const ownOf = async (layer) => {
        if (!owns.has(layer.id)) owns.set(layer.id, await measurePeakWindows(clips.filter((clip) => clip.layerId === layer.id), until));
        return owns.get(layer.id);
      };
      // A voice (a saved transcript on a file that is not music) under a place is never dipped.
      const voices = new Map();
      const isVoice = async (layer) => {
        if (!voices.has(layer.id)) {
          let voice = false;
          try {
            const file = ctx.mediaFileOf(layer);
            voice = !(await ctx.isMusicFile(file)) && Array.isArray((await transcripts.saved?.(file, document, layer).catch(() => null))?.words);
          } catch { voice = false; }
          voices.set(layer.id, voice);
        }
        return voices.get(layer.id);
      };
      const plans = new Map();
      for (const place of places) {
        const other = peakOver(rest, place.from, place.to);
        const restLevel = other === null ? 0 : linear(other);
        const mixLevel = linear(place.peakDbtp);
        let own = 0;
        for (const layer of added.filter((item) => place.playing.some((clip) => clip.layerId === item.id))) {
          const peak = peakOver(await ownOf(layer), place.from, place.to);
          if (peak !== null) own += linear(peak);
        }
        const room = effectRoom({ mix: mixLevel, rest: restLevel, own, ceiling });
        if (!room) continue;
        const under = [...new Set(clips.filter((clip) => !addedIds.has(clip.layerId) && clip.start < place.to + PEAK_RAMP && clip.end > place.from - PEAK_RAMP).map((clip) => clip.layerId))]
          .map((id) => after.layers.find((layer) => layer.id === id)).filter(Boolean);
        let why = null, dips = [];
        if (room.gain < 1) {
          for (const layer of under) if (!why && (await isVoice(layer))) why = `${layer.name ?? layer.id} speaks there and is not dipped under a hit`;
          for (const layer of why ? [] : under) {
            const made = dipAt(layer, place, room.gain, after.duration);
            if (!made) { why = `${layer.name ?? layer.id}'s volume moves there in a way a dip cannot follow`; break; }
            if (made.length) dips.push([layer, made]);
          }
        }
        if (why || (room.gain < 1 && !dips.length)) {
          plans.set(place, { gain: 1, factor: Math.min(1, Math.floor(100 * (ceiling - restLevel) / (mixLevel - restLevel)) / 100), other, why: why ?? "nothing heard under it to dip" });
          continue;
        }
        for (const [layer, made] of dips) layer.animations = [...(layer.animations ?? []), ...made];
        plans.set(place, { ...room, other, alone: own > ceiling, dipped: dips.map(([layer]) => layer.name ?? layer.id) });
      }
      const placed = [];
      for (const layer of added) {
        const mine = places.filter((place) => plans.has(place) && place.playing.some((clip) => clip.layerId === layer.id));
        if (!mine.length) continue;
        // Its place with the lowest factor (then the deepest dip) is the one the receipt names.
        const worst = mine.reduce((a, b) => {
          const pa = plans.get(a), pb = plans.get(b);
          return pb.factor < pa.factor || (pb.factor === pa.factor && pb.gain < pa.gain) ? b : a;
        });
        const plan = plans.get(worst);
        const factor = Math.min(...mine.map((place) => plans.get(place).factor));
        if (factor < 1) layer.volume = Math.max(0.01, Math.round(1000 * (layer.volume ?? 1) * factor) / 1000);
        const own = peakOver(await ownOf(layer), worst.from, worst.to);
        const from = Math.round(100 * Math.max(0, worst.from - PEAK_RAMP)) / 100, to = Math.round(100 * Math.min(after.duration, worst.to + PEAK_RAMP)) / 100;
        placed.push({ layer: layer.id, at: worst.at, ownDbfs: own, restDbfs: plan.other === null ? "silent" : round1(plan.other),
          overDb: plan.other !== null && own !== null ? round1(own - plan.other) : null, factor, volume: layer.volume ?? 1,
          ...(plan.gain < 1 ? { dip: { db: round1(-20 * Math.log10(plan.gain)), seconds: Math.round(100 * (to - from)) / 100, from, to, layers: plan.dipped } } : {}),
          ...(plan.why ? { why: plan.why } : factor < 1 ? { why: plan.alone ? "alone it passes the ceiling" : `the deepest dip (${ROOM_DUCK_MOST} dB) is not enough` } : {}) });
      }
      return placed;
    } catch { return []; }
    finally { await removeTempFolder(directory); }
  }

  // One effect's line of the place_sounds receipt's "peak:" clause: the dip under it, and whether it came down.
  function roomLine(entry) {
    const level = entry.overDb === null ? `${entry.ownDbfs} dBFS alone` : `${entry.ownDbfs} dBFS, ${entry.overDb > 0 ? "+" : ""}${entry.overDb} dB over the rest of the mix (${entry.restDbfs} dBFS)`;
    const dip = entry.dip ? `${entry.dip.layers.join(", ")} ${entry.dip.layers.length === 1 ? "dips" : "dip"} ${entry.dip.db} dB for ${entry.dip.seconds} s (${entry.dip.from}-${entry.dip.to} s)` : "";
    const down = entry.factor < 1 ? `x${entry.factor} -> volume ${entry.volume}${entry.why ? ` (${entry.why})` : ""}` : `it keeps volume ${entry.volume}`;
    return `${entry.layer} ${level} at ${entry.at} s: ${dip ? `${dip}, ` : ""}${down}`;
  }

  // A library sound's media record: the one this project already imported (same credit id), or a new import.
  async function librarySoundMedia(id, media) {
    const known = media.find((item) => item.credit?.id === id);
    if (known) return known;
    if (!deps.soundLibrary) throw new AgentError("failed", "The sound library is not available here.");
    try { return await deps.soundLibrary.importItem(id); } catch (error) { throw soundError(error); }
  }

  // Building the board: each shot with sound {keep} whose layer this edit placed keeps that stretch
  // of its clip's sound (keep_line {from, to}, subtitle off; its dip as keep_line sets it), then one
  // dip covers every kept stretch (a later keep_line's dip replaces the earlier ones). A shot whose
  // keep_line is refused is named in the notes and the edit goes on (engine/boardSound.js).
  async function keepBoardSound(before, after, work) {
    const planned = boardKeepOps(before, after);
    if (!planned.length) return after;
    let next = after;
    const kept = [];
    let dip = null;
    for (const { n, operation } of planned) {
      try {
        next = await ctx.runWithTranscript(next, operation, work);
        // A named sound's stretch is the one keep_line found (its receipt's scene seconds).
        const [from, to] = operation.sound !== undefined ? work.reports?.get(operation)?.scene ?? [] : [operation.from, operation.to];
        if (Number.isFinite(from)) kept.push({ layerId: operation.layerId, from, to });
        const duck = work.reports?.get(operation)?.duck;
        // A line too quiet to reach the music gets the music out (0) from keep_line; one shared dip
        // then follows the last line that reaches the music, so those lines keep their measured dip.
        if (duck && duck !== "none" && (duck.to > 0 || dip === null)) dip = duck.to;
      } catch (error) { work.notes.push(`board shot ${n} keeps its clip's sound, but keep_line was refused: ${error.message}`); }
    }
    const music = next.board.music !== NONE ? next.board.music : null;
    const duck = keptDuck(next, planned[0].operation.sceneId, kept, music, dip);
    if (duck) {
      const context = await operationContext(next, [duck]);
      if (work.reports) context.reports = work.reports;
      next = parseDocument(applyOperations(next, [duck], context));
    }
    const seconds = kept.reduce((sum, entry) => sum + entry.to - entry.from, 0);
    if (kept.length) work.notes.push(`board: ${kept.length === 1 ? "1 shot keeps" : `${kept.length} shots keep`} the clip's own sound (${Number(seconds.toFixed(2))} s, keep_line, subtitle off)`);
    // The scene already had a dip: kept as it was (engine/boardSound.js), and the call that adds these stretches to it.
    if (kept.length && planned[0].operation.duckNone) {
      const scene = next.scenes.find((item) => item.id === planned[0].operation.sceneId);
      const name = (id) => scene?.layers.find((layer) => layer.id === id)?.name ?? id;
      work.notes.push(`board: the music keeps the dip it had, none added under the kept clip sound; duck_audio {layer:"<music>", under:[<its voice>, ${[...new Set(kept.map((entry) => JSON.stringify(name(entry.layerId))))].join(", ")}]} dips it under both`);
    }
    return next;
  }

  // What each footage shot's clip holds, from what kino saved beside the file (nothing is measured
  // here): its loudness over the shot (<file>.lufs, energy mean of the momentary values) and the
  // lines heard in it (savedLinesOf). Plus the board's silent-plan line (silentBoardLine).
  async function boardSoundNotes(document) {
    const board = document.board;
    const parts = [];
    for (const [index, shot] of board.shots.entries()) {
      const span = shotFileSpan(shot);
      const id = typeof shot.media === "string" ? mediaIdFromSource(shot.media) : null;
      if (!span || !id || !deps.mediaRoot) continue;
      const file = path.join(deps.mediaRoot, id);
      const curve = await Promise.resolve(loudnessCurves.saved?.(file)).catch(() => null);
      const values = (curve?.momentary ?? []).filter((value, at) => value !== null && at * curve.step >= span[0] && at * curve.step <= span[1]);
      const lufs = values.length ? Math.round(10 * Math.log10(values.reduce((sum, value) => sum + 10 ** (value / 10), 0) / values.length)) : null;
      const lines = (await ctx.savedLinesOf(shot.media, document, 6)).filter((line) => line.end > span[0] && line.start < span[1]);
      const keep = shotKeep(shot);
      const what = [lufs !== null ? `${lufs} LUFS` : "", lines.length ? clipLinesText(lines, 1) : "", keep ? `keeps ${keep === "all" ? "all" : `${keep[0]}-${keep[1]} s`}` : ""].filter(Boolean);
      if (what.length) parts.push(`${index + 1} ${what.join(", ")}`);
    }
    const notes = [];
    if (parts.length) notes.push(`clip sound by shot (file seconds): ${parts.slice(0, 8).join("; ")}${parts.length > 8 ? `; +${parts.length - 8} more` : ""}`);
    const silent = silentBoardLine(board);
    if (silent) notes.push(silent);
    return notes;
  }

  return { boardSoundNotes, effectsLineOf, keepBoardSound, librarySoundMedia, materialNext, offersForActions, runPlaceSounds, sceneSoundActions, silentHitsIn, silentMovesOf, songMovesOffered };
}
