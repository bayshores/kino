// The agent service: the 10 verbs an agent uses (status, edit, check, look, inspect, render,
// library, history, notes, project). The MCP tools and the `kino` command line are thin
// clients of this one module, through POST /api/agent/<verb>.
//
// Every verb answers { text, data?, images?, isError? }:
// - text: what the agent reads (short plain text, or compact JSON for receipts)
// - data: the same facts as an object, for programs (MCP structuredContent, `kino --json`)
// - images: [{ path, mime, data(base64) }] for `look`
// Problems are answers too (isError: true), never HTTP errors, so the agent always gets a
// readable reason, the operation number and a "did you mean".
import { AsyncLocalStorage } from "node:async_hooks";
import { mkdir, readFile, rename, writeFile } from "node:fs/promises";
import { callStarted } from "../render-activity.mjs";
import path from "node:path";
import { randomUUID } from "node:crypto";
import { LIBRARY_TOPICS } from "./actions.mjs";
import { createFootageActions } from "../footage-finder/actions.mjs";
import { parseFps, projectFps } from "../../engine/frameRate.js";
import { ensureDocumentFonts } from "../font-selection.mjs";
import { hideShareSecrets } from "../shares.mjs";
import { assignCodes, closest, createResolver } from "./refs.mjs";
import { pictureAlpha } from "./picture-alpha.mjs";
import { boxColor, shotColor } from "./shot-color.mjs";
import { currentTurn } from "./state.mjs";
import { callLabel } from "./labels.mjs";
import { refName } from "./describe.mjs";
import { applyBrief, asksOf, briefChanges, hasBrief } from "./brief.mjs";
import { createFootageFacts } from "./footage.mjs";
import { createFootageCache } from "../footage/analyze.mjs";
import { createHeroCache } from "../footage/heroes.mjs";
import { createPeopleCache } from "../footage/people.mjs";
import { createSoundsCache } from "../footage/sounds.mjs";
import { statusMove, StopWaits, waitingStop } from "./stops.mjs";
import { logCall, stepNameOf } from "./step-log.mjs";
import { knownDropped, pickedType } from "./treatments.mjs";
import { openFindingLines } from "./checks.mjs";
import { createQualityChecker } from "./quality.mjs";
import { jobFace } from "../../engine/typeRoles.js";
import { blocksFinal } from "../../engine/quality/index.js";
import { readMediaSource, renderSceneFrames } from "../export.mjs";
import { scriptPictureChanges } from "../script-layer-frames.mjs";
import { createBeatAnalysisCache, isSoundEffect } from "../audio-analysis.mjs";
import { createTries, pickQuote } from "./tries.mjs";
import { measureSketch } from "./sketches.mjs";
import { createJudge } from "./judge.mjs";
import { createPicks } from "./picks.mjs";
import { createTasteLog, pairChoice, roundChoice } from "./taste-log.mjs";
import { createBlockRunner } from "./blocks.mjs";
import { referenceLead } from "../audio-levels.mjs";
import { createSongShapeCache } from "../song-shape.mjs";
import { createSoundBandsCache } from "../sound-bands.mjs";
import { createAudioPeaksCache } from "../audio-peaks.mjs";
import { createLoudnessCurves } from "../loudness-curve.mjs";
import { createTranscriptCache, TRANSCRIPT_VERSION } from "../speech/transcribe.mjs";
import { speechNamesFor } from "../speech/name-hint.mjs";
import { createSyncEnvelopeCache } from "../clip-sync.mjs";
import { soundEvents } from "../../engine/speech.js";
import { createReachWorkspace } from "./reach-workspace.mjs";
import { createReachExports } from "./reach-exports.mjs";
import { changedParts } from "./crew-locks.mjs";
import { callDetails as answerDetails, takeSaid } from "./said.mjs";
import { answerText, STATUS_CALL, unfilledSlot } from "./next-call.mjs";
import { AgentError, APP_SEEN_MS, compact, errorReply, fitReceipt, INBOX_FOR_OTHERS_KEPT, VERBS } from "./service-help.mjs";
import { createServiceRender } from "./service-render.mjs";
import { createServiceEditOps } from "./service-edit-ops.mjs";
import { createServiceEditSound } from "./service-edit-sound.mjs";
import { createServiceEdit } from "./service-edit.mjs";
import { createServiceSketches } from "./service-sketches.mjs";
import { createServiceCheck } from "./service-check.mjs";
import { createServiceLook } from "./service-look.mjs";
import { createServiceLookClips } from "./service-look-clips.mjs";
import { createServiceViewerCritique } from "./service-viewer-critique.mjs";
import { createServiceVersusGates } from "./service-versus-gates.mjs";
import { createServiceNotes } from "./service-notes.mjs";
import { createServiceStops } from "./service-stops.mjs";
import { createServiceDeck } from "./service-deck.mjs";
import { createServiceProject } from "./service-project.mjs";
import { createServiceLibrary } from "./service-library.mjs";
import { createServiceFootage } from "./service-footage.mjs";
import { createServiceSoundtrack } from "./service-soundtrack.mjs";
import { createServiceLive } from "./service-live.mjs";
import { createServiceNext } from "./service-next.mjs";

export { AgentError, APP_SEEN_MS, fitReceipt, notAnOp, pageOf, pngTokens, searchGuide, VERBS } from "./service-help.mjs";

export function createAgentService(deps) {
  const { store, agentState, look, fontCatalog, loadFonts, operationContext, exportBatches, agentDirectory } = deps;

  const now = deps.now ?? Date.now;

  // Someone at the kino app: the dashboard window's reads (dashboard-routes.mjs calls appSeen;
  // agent calls never do). change +1 opens a stream, -1 closes one, 0 is a read or a ping.
  let appStreams = 0;

  let appSeenAt = -Infinity;

  const appSeen = (change = 0) => { appStreams = Math.max(0, appStreams + change); appSeenAt = now(); };

  const appSeenWithin = (ms = APP_SEEN_MS) => appStreams > 0 || now() - appSeenAt <= ms;

  const quality = deps.quality ?? createQualityChecker({ mediaRoot: deps.mediaRoot, renderFrames: deps.renderFrames ?? renderSceneFrames,
    // held_static: whether a script layer's drawn picture changes where nothing else moves.
    scriptChanges: (scene, layerIds, times, { signal }) => scriptPictureChanges(scene, layerIds, times, { renderer: deps.scriptRenderer, signal, mediaRoot: deps.mediaRoot,
      readImage: (src, label) => readMediaSource(src, deps.mediaRoot, label) }),
    // screen_unreadable: a video measured before kino read its picture facts gets them once.
    videoFacts: deps.videoFacts ?? null,
    // clip_reuse: the project's imported videos that no scene plays.
    listMedia: deps.listMedia ? () => deps.listMedia() : null,
    // reference_drift: the project's saved Inspire references, measured like a render.
    references: deps.inspire ? (projectId, options) => deps.inspire.savedFingerprints(projectId, options) : null,
    // reference_closeness: the saved references' lent cuts (an edit must not copy their order).
    rhythms: deps.inspire?.savedRhythms ? (projectId) => deps.inspire.savedRhythms(projectId) : null,
    // seen_before: what kino rendered in other projects (house-memory.mjs).
    house: deps.house ? (projectId, name) => deps.house.others(projectId, name) : null,
    measureRender: deps.measureRender ?? null });

  // The building-block ops (recipe, compose, place, set_cue, …) and relative times (blocks.mjs).
  const blocks = createBlockRunner({ fontsFor: (document) => fontsFor(document), listMedia: async () => (await deps.listMedia?.()) ?? [], fontCatalog, operationContext,
    deckDeals: (document, count) => ctx.nextDecks(document.id, document, count),
    pictureAlpha: (src) => pictureAlpha(deps.mediaRoot, src),
    // backdrop-flash color "auto": a clip's dominant hue at the move's start (one small frame).
    shotColor: (layer, time) => shotColor(deps.mediaRoot, layer, time),
    // impact-accent: a clip's measured impacts and light (footage/events.mjs, kept beside the file).
    clipEvents: (src) => ctx.clipEventsOf(src),
    // compose {footage}: the material's measures, the deck it is cut with, and its ops applied.
    footageFacts: (document, input) => footageFacts(document, input), footageDeck: (document, options) => ctx.footageDeck(document, options),
    runOps: (document, ops) => ctx.runOps(document, ops),
    // frame_shot: the faces saved for a layer's file, the ones check reads (never a new decode).
    subjectSamples: async (layer) => {
      let file;
      try { file = ctx.mediaFileOf(layer); } catch { return []; }
      return ((await usableSubjects(file)) ?? (await peopleCache.saved(file)))?.samples ?? [];
    },
    // match_references: each shot's exposure toward the saved references (exposure-match.mjs).
    matchExposure: (document, operation) => ctx.runMatch(document, operation),
    // lift_dark: a curve from each dark shot's own tones (lift-dark.mjs).
    liftShots: (document, operation) => ctx.runLift(document, operation),
    // deblock_upscaled: the source's block step in punch-ins, and a deblock before the scale (upscale-blocks.mjs).
    deblockShots: (document, operation) => ctx.runDeblock(document, operation),
    // A board shot's move.ref: the project's saved references and their keys, so a refusal can name what is accepted now (null without inspire).
    savedRefs: (document) => (deps.inspire?.savedKeys ? deps.inspire.savedKeys(document.id).catch(() => null) : null),
    // board {snap:"beats"}: the turn and the measured beat times after it (board-pace.mjs).
    boardPace: (document, options) => ctx.boardPaceFor(document, options),
    // retime {snap:"song"}: the scene song's saved onsets (with weights), beats and bar lines in scene seconds.
    songGrid: (document, scene) => ctx.songGridFor(document, scene),
    // board text with no family, weight, size or fill: the measured type labels, the spine (its payoff beat) and face widths.
    boardType: async (document, work = null) => {
      const { measured, skipped } = await ctx.measuredTypeLabels(document.id);
      const faces = (await loadFonts()).faces ?? [];
      const layers = (document.scenes ?? []).flatMap((scene) => scene.layers ?? []);
      // The project's largest text: a payoff with no measured label takes its share of the frame.
      const largest = layers.filter((layer) => layer.type === "text" && String(layer.text ?? "").trim() && Number(layer.fontSize) > 0)
        .sort((a, b) => Number(b.fontSize) - Number(a.fontSize))[0];
      const brief = (await agentState.read(document.id).catch(() => null))?.brief;
      const picks = await ctx.briefPicks(document, brief, faces);
      return { labels: measured, skipped: await ctx.unsaidSkips(document.id, skipped, work?.labelSkips, 2), spine: brief?.style?.spine ?? null, advance: await ctx.faceAdvance(),
        follow: (job, family = null) => jobFace(job, { layers, faces, family, pick: picks[job] }),
        largest: largest ? { size: Number(largest.fontSize), name: largest.name ?? largest.id } : null,
        // A shot's own picture behind its words (shot-color.mjs boxColor on one small frame).
        behind: (picture, box) => boxColor(deps.mediaRoot, picture, 0, box) };
    },
    // Every recipe, move or compose takes the type the brief's style spec names; a picked type with no fonts yet is named in the receipt.
    styleType: async (document) => {
      const brief = (await agentState.read(document.id).catch(() => null))?.brief;
      // typeLabeled: a saved reference has a type label (the picked type may follow what the references show).
      const typeLabeled = Boolean((await deps.inspire?.typeLabels?.(document.id).catch(() => []))?.length);
      return { fonts: brief?.style?.fonts ?? null, type: brief?.style?.type ?? pickedType(brief?.treatments), typeLabeled };
    } });

  // detect_beats: decoded and analysed sound, kept in a .beats file beside each media file.
  const beatAnalysis = deps.beatAnalysis ?? createBeatAnalysisCache();

  // fit_music: the song's sections (song-shape.mjs), kept in a .song file beside each media file.
  const songShapes = deps.songShapes ?? createSongShapeCache();

  // Each song's band levels and hits (sound-bands.mjs): check's music_follow and look motion read them.
  const soundBands = deps.soundBands ?? createSoundBandsCache();

  // speech_cut hears each cut: the waveform peaks the Timeline draws, in a .peaks file beside each media file.
  const audioPeaks = deps.audioPeaks ?? createAudioPeaksCache();

  // Each sound file's loudness in LUFS over time (duck_audio's depth, the measured sound rules).
  const loudnessCurves = deps.loudnessCurves ?? createLoudnessCurves();

  // cut_speech, add_captions {speech} and inspect speech:<layer>: a word transcript of the voice
  // (whisper.cpp on this computer), kept beside each media file.
  // whisper is told the names of the project's brief (backend/speech/name-hint.mjs), so it spells
  // "Zuri" instead of hearing "David"; a transcript is kept per file and names. Each read passes
  // the document and the layer: a voice cut_speech cut keeps reading the transcript its cuts
  // were made on (speechNamesFor), so new names never move its cuts.
  const transcriptCache = deps.transcripts ?? createTranscriptCache();

  async function namesOf(document, layer) {
    if (!document || !layer) return { names: [], pinned: false };
    const brief = (await agentState.read(document.id).catch(() => null))?.brief ?? null;
    return speechNamesFor(document, brief, layer.src);
  }

  // A sound effect's transcript is empty, without running whisper (isSoundEffect).
  const effectTranscript = () => ({ version: TRANSCRIPT_VERSION, words: [], effect: true, cached: true });

  const transcripts = {
    /** The transcript of `file` (the sound `layer` of `document` plays), made when there is none. */
    get: async (file, document, layer) => (await isSoundEffect(file)) ? effectTranscript() : transcriptCache.get(file, { names: (await namesOf(document, layer)).names }),
    /** The saved one, or null: never transcribes. `any`: one heard with older names counts too. */
    saved: transcriptCache.saved ? async (file, document, layer, { any = false } = {}) => {
      if (await isSoundEffect(file)) return effectTranscript();
      const { names, pinned } = await namesOf(document, layer);
      return transcriptCache.saved(file, { names, exact: pinned, any });
    } : undefined,
    /** The clip as said: in its own language with whisper's English when it is not English (transcribe.mjs heard). */
    heard: transcriptCache.heard ? async (file, document, layer, english) => transcriptCache.heard(file, { names: (await namesOf(document, layer)).names, english }) : undefined,
  };

  // compose {footage}: each clip's faces, motion and text, and each sound's loudness, kept beside the file.
  const footageCache = deps.footageCache ?? createFootageCache();

  // Each clip's hero moments (footage/heroes.mjs), made once from its footage measure, in a .heroes-v1 file beside it.
  const heroCache = deps.heroCache ?? createHeroCache();

  // The people in each clip (head_cut_off, overlay_covers_subject), in a .people-v1 file beside it.
  const peopleCache = deps.peopleCache ?? createPeopleCache();

  // A clip's sounds besides words (a laugh, steps, a door), in a .sounds-v1 file beside it.
  const soundsCache = deps.soundsCache ?? createSoundsCache();

  // {events, bed} (engine/speech.js soundEvents) for a clip, or {why} when it cannot be classified.
  async function clipSounds(file, options) {
    try {
      const found = await soundsCache.get(file);
      return found.unavailable ? { why: found.unavailable } : soundEvents(found.windows, options);
    } catch (error) { return { why: error?.message ?? "the sounds could not be measured" }; }
  }

  // A file's saved .subjects-v1 when saliency ran on it. A header that says saliency did not run
  // (saliency is not true) is not measured: an empty subjects list there is not "nothing stands
  // out", so its readers fall back to the faces in people-v1 and mark nothing as salient.
  const usableSubjects = async (file) => {
    const saved = await peopleCache.savedSubjects?.(file).catch(() => null);
    return saved?.saliency === true ? saved : null;
  };

  // library {topic:"footage"}: found video for the project (deps.footage is footage-finder/index.mjs).
  // The subject's origin ({word, about}) of the footage call running, so a search keeps the edit
  // uploads that carry the word (footage-finder/search.mjs isOriginEdit).
  const footageOrigin = new AsyncLocalStorage();

  const originFinder = deps.footage ? { ...deps.footage, search: (words, options) => deps.footage.search(words, { ...options, origin: footageOrigin.getStore() ?? null }) } : null;

  const footageActions = deps.footage ? createFootageActions({ finder: originFinder, ...(deps.footageWaitMs !== undefined ? { waitMs: deps.footageWaitMs } : {}) }) : null;

  // The footage step in status shows only once the tool schema takes the topic (LIBRARY_TOPICS
  // gains "footage" with importing), so its next call validates; deps.footageStep sets it in tests.
  const footageStepShown = deps.footageStep ?? LIBRARY_TOPICS.includes("footage");

  const footageFacts = createFootageFacts({ listMedia: async () => (await deps.listMedia?.()) ?? [], mediaRoot: deps.mediaRoot, transcripts, beatAnalysis, footageCache, songShapes, peopleCache });

  // sync_clips: each file's sound curves, kept in a .sync file beside it.
  const syncCurves = deps.syncCurves ?? createSyncEnvelopeCache();

  const manageWorkspace = createReachWorkspace(deps);

  // Judge rounds (judge.mjs): the person picks blind between edit and reference frames.
  const judge = createJudge({ agentState, inspire: deps.inspire, directory: path.join(agentDirectory, "judge"), emit: (...args) => deps.emit?.(...args),
    editFrame: async (document, sceneId, time, width) => (await look.frame(await ctx.prepare(document, sceneId, await fontsFor(document)), time, width)).png });

  // The taste log (taste-log.mjs): every answer that is a preference, kept in <data>/taste/choices.jsonl (capped).
  const tasteDirectory = deps.tasteDirectory ?? path.join(agentDirectory, "taste");

  const tasteLog = createTasteLog({ directory: tasteDirectory });

  // Try rounds (tries.mjs): 2 to 4 versions of one moment of the video; the person picks one.
  const tries = createTries({ agentState, directory: path.join(agentDirectory, "try"), cacheDirectory: path.join(agentDirectory, "try-cache"), emit: (...args) => deps.emit?.(...args),
    documentWith: (record, ops) => ctx.documentWith(record, ops),
    label: (projectId, round) => tasteLog.append(roundChoice(projectId, round, new Date(now()).toISOString())),
    // A question option's reference or song: one kino keeps, a sound (its preview plays) or a picture (its frame strips).
    async resolveClip(clip, field) {
      if (clip.kind === "song") {
        if (!deps.soundtrack?.songFile?.(clip.song)) throw new Error(`${field}.song ${clip.song} has no preview kept here: measure it first (library {topic:"soundtrack"}).`);
        return { media: "sound" };
      }
      if (await deps.inspire?.soundFile?.(clip.ref)) return { media: "sound" };
      const kept = await deps.inspire?.stripsFor?.(clip.ref);
      if (kept?.strips?.length) return { media: "video", strips: kept.strips.slice(0, 8).map((strip) => strip.file) };
      if (await deps.inspire?.thumbFile?.(clip.ref)) return { media: "video" };
      throw new Error(`${field}.ref ${clip.ref} is not a reference kino keeps: find and measure it with library {topic:"inspire"} first.`);
    },
    renderClip: async (document, sceneId, from, to, outputPath, { sound = false, loudness = null } = {}) => look.clip(await ctx.prepare(document, sceneId, await fontsFor(document)), { from, to, outputPath, sound, loudness }),
    levelClip: async (document, sceneId, from, to, inputPath, outputPath, { loudness } = {}) => look.levelClip(await ctx.prepare(document, sceneId, await fontsFor(document)), { from, to, inputPath, outputPath, loudness }),
    // The one loudness a sketch round plays at when the project has one: the saved references' median, as a render's "auto".
    sketchLoudness: async (projectId) => { const lead = referenceLead(await ctx.referenceLoudness(projectId)); return lead ? { lufs: lead.targetLufs, why: lead.why } : null; },
    // Sketch rounds (sketches.mjs): the shown treatments, the clip's numbers, and the pick saved as their typed pick is.
    briefOf: (state) => ({ treatments: state.brief?.treatments ?? null, known: Boolean(state.brief?.treatments?.list && knownDropped(state.brief.treatments, state.origin, asksOf(state.brief).map((entry) => entry.text))) }),
    measureSketch,
    // The saved references' kept pace numbers (never measured again): each sketch's median shot is set beside them.
    referencePace: async (projectId) => (await deps.inspire?.savedPace?.(projectId)) ?? [],
    buildSketch: (record, round, option) => ctx.buildSketch(record, round, option),
    pickTreatment(state, round, option) {
      const quote = pickQuote(round, option);
      const changes = briefChanges(state.brief, { fields: { treatments: { pick: option.treatment, quote } } }, { said: [...ctx.saidElsewhere(state), quote], origin: state.origin ?? null });
      applyBrief(state, changes, { now: now(), client: "dashboard" });
    } });

  // The blind pick box (picks.mjs): two videos side by side; the person picks, the ladder reads picks.jsonl.
  const picks = createPicks({ directory: tasteDirectory, mediaRoot: deps.mediaRoot, label: (record) => tasteLog.append(pairChoice(record)),
    emit: (view) => deps.emit?.(null, { kind: "picks", picks: view }) });

  const manageExports = createReachExports({ exportBatches, agentDirectory, fontsFor, draftWidth: () => deps.renderDefaults?.()?.draftWidth, async checkFinal(document, sceneIds, options) {
    const fonts = await fontsFor(document);
    const codes = await syncCodes(document.id, document);
    for (const sceneId of sceneIds) {
      const { findings } = await ctx.findingsFor(document, { fonts, codes, sceneId, pixels: true, outputFps: parseFps(options?.fps) ?? projectFps(document) });
      const real = await ctx.isRealEdit(document);
      const errors = findings.filter((finding) => blocksFinal(finding, real));
      if (errors.length) throw new AgentError("check_failed", `${errors.length} open findings block final export of ${refName(sceneId, codes)}: ${openFindingLines(errors).join("; ")}. Run check, fix each or waive it with a reason.`);
    }
  } });

  let current = null;

  // Who made the call that is running (meta.by is "you" for a person).
  const caller = new AsyncLocalStorage();

  const byYou = () => caller.getStore()?.by === "you";

  // The live view (milestone LIVE): a handler notes what its call is about (`where`, as
  // labels.mjs callTarget takes it) and, for a look, what it covered (live.mjs coveredLayers).
  function noteLive(where, covers) {
    const live = caller.getStore()?.live;
    if (!live) return;
    live.where = where;
    if (covers) live.covers = covers;
  }

  // A look notes the revision it draws: only saves in it count as looked at (live.mjs looked).
  function noteDrawn(record) {
    const live = caller.getStore()?.live;
    if (live) live.drew = { rev: record.revision, document: record.document };
  }

  // The agent that asked, for what is saved with its id (an approval): with this server run's
  // boot, so a restart never hands the wait to the agent that gets the same id next.
  const savedAgent = (meta) => (meta.live && !meta.live.replay ? { ...meta.live.agent, boot: deps.live.boot ?? null } : meta.agent ?? null);

  // ---- current project ------------------------------------------------------------------
  const currentFile = path.join(agentDirectory, "current.json");

  async function readCurrent() {
    if (current) return current;
    try { current = JSON.parse(await readFile(currentFile, "utf8")).project ?? null; } catch { current = null; }
    return current;
  }

  async function setCurrent(projectId) {
    current = projectId;
    await mkdir(agentDirectory, { recursive: true, mode: 0o700 });
    const temporary = `${currentFile}.${randomUUID()}.tmp`;
    await writeFile(temporary, compact({ project: projectId }), { mode: 0o600 });
    await rename(temporary, currentFile);
  }
  function clearCurrent() { current = null; }
  async function clearCurrentIf(projectId) { if (current === projectId) await setCurrent(null); }

  async function projectFor(input, { open = true } = {}) {
    const wanted = input.project ?? (open ? await readCurrent() : null);
    if (!wanted) throw new AgentError("no_project", "No project is open. Call status to list projects, then project open, or project create.");
    let record = await store.getProject(String(wanted));
    if (!record) {
      const projects = await store.listProjects();
      // A project's name works like its ID when one project has it (project open ride).
      const named = projects.filter((project) => String(project.name ?? "").trim().toLowerCase() === String(wanted).trim().toLowerCase());
      if (named.length === 1) record = await store.getProject(named[0].id);
    }
    if (!record) {
      const projects = await store.listProjects();
      const suggestions = closest(String(wanted), projects.flatMap((project) => [project.id, project.name])).slice(0, 3);
      throw new AgentError("unknown_project", `No project "${wanted}".`, { didYouMean: suggestions });
    }
    if (record.trashedAt) throw new AgentError("archived", `Project "${wanted}" is archived. Restore it in the dashboard first.`);
    // The dashboard and every read (meta.keepCurrent) look at a project without switching the agent's open one.
    if (input.project && input.project !== current && !caller.getStore()?.keepCurrent) await setCurrent(record.document.id);
    return record;
  }

  // Short codes for everything in the document (saved, so a code keeps its meaning).
  function syncCodes(projectId, document) {
    return agentState.update(projectId, (state) => (state.codes = assignCodes(state.codes, document)));
  }

  // Fonts as the renderer sees them: downloads catalog faces the document uses.
  async function fontsFor(document) {
    const fonts = await loadFonts();
    await ensureDocumentFonts(document, fontCatalog, { allowMissing: true, fonts });
    return fonts;
  }

  function sceneFor(document, codes, ref, fallback) {
    if (ref == null || ref === "") return document.scenes.find((scene) => scene.id === fallback) ?? document.scenes[0];
    const id = createResolver(document, codes).resolve(String(ref), "scene");
    return document.scenes.find((scene) => scene.id === id);
  }

  // ---- turn bookkeeping and the inbox ---------------------------------------------------
  // Runs after every project verb: counts the call in the current turn, records an edit, and
  // takes the inbox (your notes and actions since the agent's last call) to hand over.
  // A call made by the person (by:"you") is not the agent's: it leaves the turns, the inbox
  // and what the agent has seen alone, and only applies `change` when it is `shared` (a revert
  // notice for the agent, a new plan).
  // The step open when this call arrived (answer's openStepOf) gets the call in the step log
  // (step-log.mjs). Once per call: a handler that finishes twice still counts one call.
  function logOpenStep(state) {
    const open = caller.getStore()?.openStep;
    if (!open || open.logged) return;
    open.logged = true;
    state.stepLog = logCall(state.stepLog, open.name, open.at, now());
  }

  async function finishCall(projectId, { edit, change, shared = false } = {}) {
    // A call you approved in the dashboard runs again for the agent (meta.approved): its edit
    // belongs to the agent's turn, and the inbox stays for the agent's own next call.
    if (caller.getStore()?.approved) {
      return agentState.update(projectId, (state) => {
        const turn = currentTurn(state, now());
        turn.calls += 1;
        if (edit) turn.edits.push(edit);
        logOpenStep(state);
        change?.(state);
        return { turn: turn.id, inbox: [] };
      });
    }
    if (byYou()) {
      if (change && shared) await agentState.update(projectId, (state) => { change(state); });
      return { turn: null, inbox: [] };
    }
    const delivered = [];
    const finished = await agentState.update(projectId, (state) => {
      const turn = currentTurn(state, now());
      turn.calls += 1;
      if (edit) turn.edits.push(edit);
      logOpenStep(state);
      change?.(state);
      // A line for one agent (a helper's hand-back to its lead, crew.mjs) waits for that agent's
      // own call; every other line goes to the agent that calls next.
      const me = caller.getStore()?.live?.agent?.id ?? null;
      const inbox = state.inbox.filter((item) => !item.agentId || item.agentId === me);
      state.inbox = state.inbox.filter((item) => item.agentId && item.agentId !== me).slice(-INBOX_FOR_OTHERS_KEPT);
      for (const item of inbox) {
        const note = item.noteId && state.notes.find((entry) => entry.id === item.noteId);
        if (note && note.status === "new") { note.status = "seen"; delivered.push(structuredClone(note)); }
        // The agent has the person's dashboard answer to this stop now: the stop lines say so.
        const answer = item.stopId && state.stops?.find((round) => round.id === item.stopId)?.answer;
        if (answer && !answer.heardAt) answer.heardAt = new Date(now()).toISOString();
      }
      return { turn: turn.id, inbox: inbox.map((item) => item.text) };
    });
    // The dashboard shows these notes as delivered.
    for (const note of delivered) await deps.emit?.(projectId, { kind: "note", note });
    return finished;
  }

  // Ends a project verb: records the call and attaches the inbox to the answer.
  async function done(projectId, reply, options) {
    return { ...reply, project: projectId, finish: await finishCall(projectId, options) };
  }

  // An agent's saves and stop asks on one project run one at a time (notesStop, saveDocument).
  // An edit that passed waitingFor before a stop was asked then cannot save after the stop told
  // the agent to wait: either its save comes first and the ask sees the new revision, or the ask
  // comes first and the save is refused.
  const stopLines = new Map();

  function oneAtATime(projectId, run) {
    const result = (stopLines.get(projectId) ?? Promise.resolve()).then(run);
    const ended = result.catch(() => {});
    stopLines.set(projectId, ended);
    ended.then(() => { if (stopLines.get(projectId) === ended) stopLines.delete(projectId); });
    return result;
  }

  // Saves an agent's write (deps.saveDocument). A stop asked while the write was running refuses
  // it here (call() answers {waiting}), so nothing reaches the project after the stop's answer.
  // Calls from the dashboard and calls the person approved save as they always did.
  async function saveDocument(projectId, ...rest) {
    const meta = caller.getStore() ?? {};
    // The live view shows what this call's own saves changed (not another agent's).
    const noteSave = (saved) => {
      if (meta.live && saved?.document) meta.live.saves.push({ before: rest[0], after: saved.document, rev: saved.revision ?? null });
      if (saved?.document) ctx.rememberLive(projectId, saved.document);
      return saved;
    };
    if (meta.reviewed || meta.approved) {
      return oneAtATime(projectId, async () => {
        const saved = noteSave(await deps.saveDocument(projectId, ...rest));
        // Your write (an undo, a restore) or one you approved can change the work a waiting stop
        // showed: it closes now, so the dashboard never shows a stop kino would refuse to take.
        await ctx.stops.settleUnlocked(projectId);
        return saved;
      });
    }
    return oneAtATime(projectId, async () => {
      const round = waitingStop(await agentState.read(projectId)) ? await ctx.stops.live(await store.getProject(projectId)) : null;
      // A revised storyboard (only board ops, answer() checked) saves while its board round waits.
      const revising = round && round.kind === "board" && meta.boardRevise?.id === round.id;
      if (round && !revising) throw new StopWaits({ projectId, round });
      // The crew (crew.mjs): this agent now holds the parts it changed, unless another agent
      // holds one of them; then nothing is saved and it waits.
      if (deps.crew && meta.live?.agent && !meta.live.replay) {
        const wait = deps.crew.claim(meta.live.agent, projectId, changedParts(rest[0], rest[1]));
        if (wait) throw new ctx.LockWaits(projectId, wait);
      }
      const saved = noteSave(await deps.saveDocument(projectId, ...rest));
      // The waiting round shows the saved revision at once, before anything settles it as moved on.
      if (revising && saved?.document) meta.boardRevise.answer = await ctx.stops.reviseWaitingBoard(projectId, saved);
      return saved;
    });
  }

  // The project's step log with the call being answered added (it is logged when the call ends).
  async function stepLogNow(projectId) {
    const log = (await agentState.read(projectId).catch(() => null))?.stepLog ?? null;
    const open = caller.getStore()?.openStep;
    return open && !open.logged ? logCall(log, open.name, open.at, now()) : log;
  }

  const SLOW_CALL_MS = 20_000;

  async function call(verb, input = {}, meta = {}) {
    const started = now();
    // why and next (said.mjs): what the agent says about this call. No handler sees them.
    const taken = takeSaid(input);
    input = taken.input;
    if (Object.keys(taken.said).length) meta = { ...meta, said: taken.said };
    // An agent's call counts as running (render-activity.mjs): background work (Inspire's
    // measuring, reference_drift, the preview cache) waits until calls have been quiet a second.
    const ended = meta.by === "you" ? null : callStarted();
    try {
      return await timedCall(verb, input, meta, started);
    } finally { ended?.(); }
  }

  async function timedCall(verb, input, meta, started) {
    const live = deps.live && Object.hasOwn(handlers, verb) && meta.by !== "you" && !meta.quiet ? await ctx.liveStart(verb, input, meta) : null;
    if (live) meta = { ...meta, live };
    try {
      const reply = await answer(verb, input, meta, live, started);
      // A slow call is named in the server log (first passes keep it), so the next slow run shows
      // which call and mode waited. Only the verb and the mode or action words: never content.
      const took = now() - started;
      // A wait for the person (notes ask with an id, no pick) is not a slow call: it holds up to ASK_WAIT_MS by design.
      const waitsForPerson = verb === "notes" && input?.action === "ask" && input.id !== undefined && input.pick === undefined;
      if (took > SLOW_CALL_MS && !waitsForPerson) console.warn(`[kino] slow call: ${verb}${input?.mode ? ` mode ${input.mode}` : ""}${input?.action ? ` ${input.action}` : ""}${input?.fix ? " fix" : ""} took ${Math.round(took / 1000)} s`);
      return reply;
    } catch (error) {
      if (live) try { ctx.liveFailed(live, now() - started); } catch { /* the live view never hides the error */ }
      throw error;
    }
  }

  // The step open when an agent call arrives, { name, at }, for the step log (step-log.mjs); null
  // when the call is not the agent's work on a project. A video with no brief is in its brief (or,
  // with layers already, in a change to it: the build); with a brief the name is the one in
  // status's `step:` line. Never makes the call fail.
  async function openStepOf(verb, input, meta, at) {
    if (meta.by === "you" || meta.quiet || !Object.hasOwn(handlers, verb)) return null;
    try {
      const action = input?.action;
      // Waiting on a final render's job is the final render step, though the wait names no quality.
      const asked = verb === "render" && input?.job && ctx.renders.get(String(input.job))?.quality === "final" ? { ...input, quality: "final" } : input;
      if (verb === "project" && ["create", "duplicate"].includes(action)) return { name: "brief", at };
      // Opening, listing or removing projects is not work on the project the agent had open.
      if (verb === "project" && ["open", "list", "archive", "trash", "delete", "restore"].includes(action)) return null;
      const id = typeof input?.project === "string" ? input.project : await readCurrent();
      const record = id ? await store.getProject(String(id)).catch(() => null) : null;
      if (!record || record.trashedAt) return null;
      const state = await agentState.read(record.document.id);
      // No brief: an empty video is still in its brief; one with layers is a change to it, whose
      // passes before the final render are named by the call.
      if (!hasBrief(state.brief)) return { name: ctx.hasLayers(record.document) ? stepNameOf(null, { verb, input: asked }) : "brief", at };
      const move = statusMove(state, await ctx.directionFacts(record.document), ctx.stops.rules());
      return { name: stepNameOf(move, { waiting: waitingStop(state)?.kind ?? null, verb, input: asked }), at };
    } catch { return null; }
  }

  async function answer(verb, input, meta, live, started) {
    let reply;
    let refusedFor = null;
    let held = false;
    const openStep = await openStepOf(verb, input, meta, started);
    if (openStep) meta = { ...meta, openStep };
    if (!Object.hasOwn(handlers, verb)) reply = errorReply(new AgentError("unknown_verb", `Unknown verb "${verb}".`, { didYouMean: closest(String(verb), VERBS) }));
    else {
      const safeInput = input && typeof input === "object" ? input : {};
      // A slot of kino's next call sent back as it was ("<your headline>"): nothing is saved.
      const slot = unfilledSlot(safeInput);
      // Hold: you paused agent writes. Calls from the dashboard and calls you approved go ahead.
      // A stop waiting for your answer refuses that project's writes the same way; hold wins.
      const gated = !meta.reviewed && !meta.approved && ctx.isWrite(verb, safeInput);
      let starting = null;
      try {
        // The crew's limits for this agent come first (crew.mjs): a stopped agent stays stopped.
        let crewAnswer = await ctx.crewGate(verb, safeInput, meta);
        held = gated && !crewAnswer && Boolean(deps.hold?.().on);
        let waiting = gated && !held && !crewAnswer ? await ctx.waitingFor(verb, safeInput) : null;
        // A revised storyboard goes through while its board round waits; the round shows it.
        const boardRevise = waiting && ctx.revisesBoard(verb, safeInput, waiting) ? { id: waiting.round.id, answer: null } : null;
        if (boardRevise) {
          meta = { ...meta, boardRevise };
          waiting = null;
        }
        refusedFor = waiting?.round.id ?? null;
        if (!crewAnswer && !held && !waiting) {
          const claimed = await ctx.renderClaim(verb, safeInput, meta);
          crewAnswer = claimed?.answer ?? null;
          starting = claimed?.starting ?? null;
        }
        if (slot) throw new AgentError("bad_input", `${slot.path} is still "${slot.value}", a slot in kino's next call: replace it with your own words and send the call again. Nothing was saved.`, { slot: slot.path });
        // Only a call that changes the project makes it the open one: a read (inspect, look,
        // status, library, notes) of another project leaves the agent's open project as it was.
        const keepCurrent = meta.keepCurrent || !ctx.opensProject(verb, safeInput);
        reply = await caller.run({ ...meta, keepCurrent }, () => (crewAnswer ? ctx.crewReply(crewAnswer, safeInput) : held ? ctx.heldReply(safeInput) : waiting ? ctx.waitingReply(waiting) : handlers[verb](safeInput, meta)));
        if (boardRevise?.answer && !reply.isError) reply = ctx.withRevisedAsk(reply, boardRevise.answer, safeInput);
      } catch (error) {
        // A stop asked while this write ran refused its save (saveDocument).
        if (error instanceof StopWaits) {
          refusedFor = error.waiting.round.id;
          reply = await caller.run(meta, () => ctx.waitingReply(error.waiting)).catch(errorReply);
        } else if (error instanceof ctx.LockWaits) {
          reply = await caller.run(meta, () => ctx.crewReply(error.answer, safeInput, error.projectId)).catch(errorReply);
        } else reply = errorReply(error);
      } finally {
        if (starting) ctx.renderStarted(starting);
      }
    }
    let finish = reply.finish;
    const projectId = reply.project ?? (typeof input?.project === "string" ? input.project : null) ?? await readCurrent();
    const known = projectId ? await store.getProject(String(projectId)).catch(() => null) : null;
    if (known?.trashedAt) ctx.liveDocs.delete(known.document.id);
    else if (known) ctx.rememberLive(known.document.id, known.document);
    // A refused call still counts in the turn and still hands over the inbox.
    if (!finish && reply.isError && known && !known.trashedAt) finish = await caller.run(meta, () => finishCall(String(projectId))).catch(() => null);
    // The next call (next-call.mjs): worked out before the answer is cut short, written in last.
    const next = await caller.run(meta, () => ctx.nextCallFor(verb, input, reply, known && !known.trashedAt ? known.document.id : null)).catch(() => STATUS_CALL);
    // A JSON answer (a receipt, a refusal, a held write) keeps its next in its JSON.
    const json = Boolean(reply.receipt) || Boolean(reply.data && reply.text === compact(reply.data));
    const inbox = !reply.receipt && finish?.inbox?.length ? finish.inbox : [];
    // early: where the inbox (and a short next) go in a text answer, so the first 8 lines hold them.
    const early = reply.early;
    if (reply.receipt && reply.data) reply = { ...reply, data: fitReceipt(reply.data) };
    reply = { text: reply.receipt ? compact(reply.data) : reply.text, ...(reply.data ? { data: reply.data } : {}), ...(reply.images?.length ? { images: reply.images } : {}), ...(reply.isError ? { isError: true } : {}) };
    // A material step (material-steps.mjs) is the step: line's words too, so the answer names one call.
    if (next.why && next.step && !json && typeof reply.text === "string") reply.text = reply.text.replace(/^step: .*$/m, `step: ${next.step} (${next.why})`);
    reply = { ...reply, text: answerText({ text: reply.text, data: reply.data, json, early: reply.isError ? null : early }, next, inbox) };
    reply = await ctx.capAnswer(reply, verb, projectId, next);
    // meta.quiet: the dashboard's own background reads (checks) stay out of the agent's log.
    if (known && !meta.quiet) {
      const label = live?.label ?? callLabel(verb, input, { document: known.document, codes: (await agentState.read(known.document.id).catch(() => null))?.codes });
      // A call you approved keeps the agent that asked, unless it asked before a restart (its id
      // may be another agent's now): then the row names its client only.
      const agent = live?.replay ? (live.agent && (live.agent.boot ?? null) === (deps.live.boot ?? null) ? live.agent : null) : live?.agent;
      const event = { verb, client: meta.client ?? null, by: meta.by ?? "agent", ms: now() - started, chars: reply.text.length,
        images: (reply.images ?? []).map((image) => image.path), isError: Boolean(reply.isError), summary: reply.text.split("\n")[0].slice(0, 200),
        label, ...(agent ? { agent } : {}), ...ctx.callDetails(input, reply, finish, meta, refusedFor), ...(meta.said ?? {}) };
      // A few lines of the answer for the dashboard's agent pane (said.mjs).
      const details = answerDetails(reply).map(hideShareSecrets);
      if (details.length) event.details = details;
      // A share link is a secret: the event log names the link, never its URL. Any other call
      // whose answer or input repeats one (render wait Q…, an inbox line) loses the secret too.
      if (verb === "project" && typeof reply.data?.url === "string" && (input.action === "share" || (input.options?.resource === "shares" && input.options?.action === "create"))) event.summary = "Created sharing link (secret omitted from activity log).";
      event.summary = hideShareSecrets(event.summary);
      event.input = hideShareSecrets(event.input);
      const entry = await agentState.record(String(projectId), event).catch(() => null);
      if (entry) await deps.emit?.(String(projectId), { kind: "call", event: entry });
    }
    const outcome = held ? { held: true } : refusedFor ? { refused: refusedFor } : null;
    // The crew's "last" and its lanes: what the agent's call was and whether it changed something.
    if (deps.crew && live?.agent && !live.replay) {
      const refused = held || refusedFor || reply.data?.crew || reply.isError;
      deps.crew.after(live.agent, { verb, label: live.label, summary: reply.text.split("\n")[0], isError: Boolean(reply.isError), write: live.write && !refused, ms: now() - started });
    }
    if (live) await ctx.liveDone(live, { projectId, known, reply, finish, ms: now() - started, outcome }).catch(() => {});
    if (deps.live && meta.by === "you" && !meta.quiet) await ctx.liveAfterYou(projectId, known).catch(() => {});
    // A chat kino runs (chat.mjs) works on the project its agent creates, opens or names. A read of
    // another project does not move a chat that has one (`moves`).
    if (deps.chat?.owns(meta.session) && !meta.approved) {
      const opened = verb === "project" && ["create", "open", "duplicate"].includes(input?.action);
      const named = !reply.isError && known && !known.trashedAt && (opened || typeof input?.project === "string");
      await deps.chat.heard(meta.session, named ? known.document.id : null, { moves: opened || Boolean(live?.write) }).catch(() => {});
    }
    return reply;
  }

  const ctx = { agentDirectory, agentState, appSeenWithin, audioPeaks, beatAnalysis, blocks, byYou, caller, clearCurrent, clearCurrentIf, clipSounds, deps, done, exportBatches, finishCall, fontCatalog, fontsFor, footageActions, footageCache, footageOrigin, footageStepShown, heroCache, judge, loadFonts, look, loudnessCurves, manageExports, manageWorkspace, noteDrawn, noteLive, now, oneAtATime, operationContext, peopleCache, picks, projectFor, quality, readCurrent, savedAgent, saveDocument, sceneFor, setCurrent, songShapes, soundBands, stepLogNow, store, syncCodes, syncCurves, transcripts, tries, usableSubjects };
  Object.assign(ctx, createServiceRender(ctx));
  Object.assign(ctx, createServiceEditOps(ctx));
  Object.assign(ctx, createServiceEditSound(ctx));
  Object.assign(ctx, createServiceEdit(ctx));
  Object.assign(ctx, createServiceSketches(ctx));
  Object.assign(ctx, createServiceCheck(ctx));
  Object.assign(ctx, createServiceLook(ctx));
  Object.assign(ctx, createServiceLookClips(ctx));
  Object.assign(ctx, createServiceViewerCritique(ctx));
  Object.assign(ctx, createServiceVersusGates(ctx));
  Object.assign(ctx, createServiceNotes(ctx));
  Object.assign(ctx, createServiceStops(ctx));
  Object.assign(ctx, createServiceDeck(ctx));
  Object.assign(ctx, createServiceProject(ctx));
  Object.assign(ctx, createServiceLibrary(ctx));
  Object.assign(ctx, createServiceFootage(ctx));
  Object.assign(ctx, createServiceSoundtrack(ctx));
  Object.assign(ctx, createServiceLive(ctx));
  Object.assign(ctx, createServiceNext(ctx));

  // ---- entry point ------------------------------------------------------------------------
  const handlers = { status: ctx.status, edit: ctx.editVerb, check: ctx.check, look: ctx.lookAt, inspect: ctx.inspect, render: ctx.render, library: ctx.library, history: ctx.history, notes: ctx.notes, project: ctx.project };

  return { call, verbs: VERBS, prepareImported: ctx.prepareImported, prepareOpened: ctx.prepareOpened, appSeen, appSeenWithin, listeningTo: (projectId) => tries.listening(projectId), renderJobs: ctx.renderJobs, cancelProjectRenders: ctx.cancelProjectRenders, picks, lanes: ctx.lanes, librarySample: ctx.librarySample, libraryStill: ctx.libraryStill, libraryWarm: ctx.libraryWarm, soundtrackMeasuring: (projectId) => ctx.exploring.get(projectId) ?? Promise.resolve(), stops: ctx.stops, answerStop: ctx.stops.answerFromDashboard, reopenStop: ctx.stops.reopen, afterYourStop: ctx.afterYourStop, boardPage: ctx.boardPage, boardData: ctx.boardData, boardShot: ctx.boardShot, settleStop: ctx.stops.settle, currentProject: readCurrent, finalRefused: ctx.finalRefused };
}
