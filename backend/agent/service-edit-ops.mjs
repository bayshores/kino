// Operation execution pipeline, audio/beat/transcript helpers, and speech/cut listings.
import { readFile } from "node:fs/promises";
import path from "node:path";
import { applyOperations } from "../../engine/operations.js";
import { parseDocument } from "../../engine/model.js";
import { runIsolateVoice } from "./voice-operation.mjs";
import { runCutOut } from "./cutout-operation.mjs";
import { runMatchColor } from "./color-operation.mjs";
import { runPin, runTrack } from "./track-operation.mjs";
import { runStabilize } from "./stabilize-operation.mjs";
import { recordingFor } from "../recorder/recorder.mjs";
import { createResolver } from "./refs.mjs";
import { createdIds, plainLayer, referencedIds } from "./translate.mjs";
import { joinList, refName } from "./describe.mjs";
import { boardSpan, mainScene, pinnedDrop } from "../../engine/board.js";
import { videoScene } from "./quality.mjs";
import { songPieceOperations } from "../../engine/songMoves.js";
import { labelsByJob } from "../../engine/typeRoles.js";
import { CAPTION_LOOKS } from "../../engine/captionLooks.js";
import { measureLayerBrightness, readsBrightness } from "../export.mjs";
import { autoGlowRamp, GLOW_PERCENTILES } from "../../engine/effects/glow.js";
import { animationTreeEntries } from "../../engine/animationTree.js";
import { foundSong, isSoundEffect, steadyBeat } from "../audio-analysis.mjs";
import { makeTempFolder, removeTempFolder } from "../temp-folders.mjs";
import { spokenLine } from "../../engine/blocks/moves/footage.js";
import { existsSync } from "node:fs";
import { applyLinePeak, capLinePeak } from "../line-peak.mjs";
import { mediaIdFromSource } from "../../engine/replaceMedia.js";
import { lookupLyrics } from "../lyrics-lookup.mjs";
import { cutListText } from "./cut-list.mjs";
import { soundLevels } from "../../engine/quality/loudness.js";
import { projectNames } from "../speech/name-hint.mjs";
import { currentLag, matchEnvelopes, SYNC_FALLBACK, syncLayers } from "../../engine/clipSync.js";
import { checkSpeechLayer, cutSpeechIndices, fileWords, SOUND_LISTED, speechPieces, speechText, speechWords } from "../../engine/speech.js";
import { applyReachOperation, REACH_OPERATIONS } from "./reach-operations.mjs";
import { AgentError, SPEECH_BUDGET_ONE, SPEECH_TARGET } from "./service-help.mjs";

export function createServiceEditOps(ctx) {
  const { agentState, audioPeaks, beatAnalysis, blocks, deps, loadFonts, loudnessCurves, operationContext, songShapes, store, syncCurves, transcripts } = ctx;
  // ---- edit -------------------------------------------------------------------------------
  // Applies the agent's operations to `document`. set_font runs on its own (it may download a
  // font), and so does detect_beats (it analyses the sound first); runs of engine operations go
  // to applyOperations together. When the engine refuses a run, its operations are tried one at
  // a time: each refused one goes into `problems` and is left out, and so is every later
  // operation that uses what a refused one makes (those go into `blocked`, as op number → the
  // refused op's number). Null operations (refused before this) are left out.
  // A video layer that plays a screen recording kino made keeps its pointer, clicks and keys
  // (layer.recording, from <media id>.recording.json), so the screen-recording move can use them.
  async function attachRecordings(entries) {
    if (!deps.mediaRoot) return;
    for (const { operation } of entries) {
      const properties = (operation.type === "add_layer" && operation.layerType === "video") || operation.type === "update_layer" ? operation.properties : null;
      if (typeof properties?.src !== "string") continue;
      const id = mediaIdFromSource(properties.src);
      const recording = id ? await recordingFor(deps.mediaRoot, id) : null;
      if (recording) properties.recording = recording;
      else if (operation.type === "update_layer") properties.recording = null;
    }
  }

  async function applyAll(document, operations, raw, fontsCache, problems = [], blocked = new Map()) {
    let next = document;
    const failedIds = new Map();
    // An add_layer with inline animations is a list of ops that share its number.
    const usable = operations.flatMap((operation, index) => [operation].flat().map((part) => ({ operation: part, index }))).filter((entry) => entry.operation);
    await attachRecordings(usable);
    // A cut_out still being made (CUTOUT_RUNNING) is put off, not refused: the edit's other ops apply, and
    // the receipt's `deferred` names the cut_out and the ops that use what it makes, with the call to
    // send when it is done. Only an edit with nothing else to apply (or with another problem) is refused.
    const waiting = [];
    const waitingIds = new Map();
    const dependsOnFailure = ({ operation, index }) => {
      const pending = referencedIds(operation).find((id) => waitingIds.has(id));
      if (pending !== undefined) {
        waitingIds.get(pending).with.add(index);
        for (const id of createdIds(operation)) waitingIds.set(id, waitingIds.get(pending));
        return true;
      }
      const cause = referencedIds(operation).find((id) => failedIds.has(id));
      if (cause === undefined) return false;
      blocked.set(index, failedIds.get(cause));
      for (const id of createdIds(operation)) failedIds.set(id, failedIds.get(cause));
      return true;
    };
    const refuse = ({ operation, index }, error) => {
      // One problem per op number: the stand-in of an op refused while translating adds none.
      if (!problems.some((problem) => problem.details?.op === index)) problems.push(error);
      for (const id of createdIds(operation)) failedIds.set(id, index);
    };
    // Deleting a group deletes its layers. A delete_layer later in the same edit for one of them
    // (a rebuild that deletes every name status listed, the group's layers under it) is skipped
    // with a note instead of refused with "Layer plate was not found".
    const deleted = new Map();
    const wentWith = new Map();
    const alreadyDeleted = ({ operation, index }) => {
      for (const id of createdIds(operation)) deleted.delete(id);
      if (operation.type !== "delete_layer") return false;
      const by = deleted.get(operation.layerId);
      if (by) {
        const key = `${by.layerId}\u0000${by.index}`;
        if (!wentWith.has(key)) wentWith.set(key, { ...by, names: [], song: false });
        const entry = wentWith.get(key);
        if (by.song && operation.layerId !== by.layerId) entry.song = true;
        if (!entry.names.includes(operation.layerId)) entry.names.push(operation.layerId);
        return true;
      }
      const layers = next.scenes.flatMap((scene) => scene.layers);
      const ids = new Set([operation.layerId]);
      for (let grew = true; grew;) {
        grew = false;
        for (const layer of layers) if (ids.has(layer.parentId) && !ids.has(layer.id)) { ids.add(layer.id); grew = true; }
      }
      // Deleting a song also deletes its pieces and the layers its moves made (songPieceOperations).
      const parts = songPieceOperations(next, operation).slice(1).map((copy) => copy.layerId);
      for (const id of parts) ids.add(id);
      for (const id of ids) if (!deleted.has(id)) deleted.set(id, { layerId: operation.layerId, index, song: parts.includes(id) });
      return false;
    };
    // Single source of truth for operations that run outside batched applyOperations:
    // the batching loop below uses specialHandlerFor() directly so the list can never drift.
    const SPECIAL_BY_TYPE = {
      set_font: {
        keepAgentError: true,
        run: (doc, entry) => ctx.applySetFont(doc, entry.operation, entry.index, fontsCache),
      },
      sync_clips: { run: (doc, entry) => runSyncClips(doc, entry.operation, fontsCache) },
      fit_music: {
        async run(doc, entry) {
          const boardBefore = doc.board?.shots?.length ? boardSpan(doc, doc.board) : null;
          const fitted = await runFitMusic(doc, entry.operation, fontsCache);
          // A fit after a board gets the same offer as board {music}: the cues that move the payoff shots onto the drop.
          const reportOf = fontsCache.reports?.get(entry.operation);
          if (boardBefore && reportOf) {
            const scene = fitted.scenes.find((item) => item.layers.some((layer) => layer.id === entry.operation.layerId));
            payoffOffer(fontsCache, "fit_music", [reportOf], entry.operation, fitted, boardBefore, scene?.id ?? entry.operation.sceneId, entry.operation.layerId);
          }
          return fitted;
        },
      },
      // place_sounds finds the actions, imports the sounds and measures them and the song first.
      place_sounds: { keepAgentError: true, run: (doc, entry) => ctx.runPlaceSounds(doc, entry.operation, fontsCache) },
      detect_beats: { run: (doc, entry) => runDetectBeats(doc, entry.operation, fontsCache) },
      // isolate_voice splits the layer's sound first (voice-operation.mjs), on the document as
      // the operations before it left it.
      isolate_voice: {
        run: (doc, entry) => runIsolateVoice(doc, entry.operation, { mediaRoot: deps.mediaRoot, voiceMedia: deps.voiceMedia, operationContext, reports: fontsCache.reports, madeMedia: fontsCache.madeMedia, pictureMoves: fontsCache.pictureMoves }),
      },
      // match_color reads small frames of the footage and its reference first (color-operation.mjs).
      match_color: {
        run: (doc, entry) => runMatchColor(doc, entry.operation, { mediaRoot: deps.mediaRoot, operationContext, reports: fontsCache.reports }),
      },
      // track follows an object through the layer's file first, and pin copies a track onto a
      // layer (track-operation.mjs).
      track: {
        run: (doc, entry) => runTrack(doc, entry.operation, { mediaRoot: deps.mediaRoot, cacheDir: deps.cutoutMedia?.trackCacheDir ?? path.join(deps.mediaRoot ?? ".", "..", "cutout", "tracks"), reports: fontsCache.reports }),
      },
      pin: { run: (doc, entry) => runPin(doc, entry.operation, { reports: fontsCache.reports }) },
      // stabilize makes a steadied copy of the layer's file first (stabilize-operation.mjs).
      stabilize: {
        run: (doc, entry) => runStabilize(doc, entry.operation, { mediaRoot: deps.mediaRoot, cutoutMedia: deps.cutoutMedia, operationContext, reports: fontsCache.reports }),
      },
      // cut_out finds the layer's subject first (cutout-operation.mjs), the same way. Cut-outs are
      // made one at a time, so all of an edit's cut_outs share one wait (from the first of them):
      // each waiting its own would answer after the tool-call limit the wait keeps under.
      cut_out: {
        run(doc, entry) {
          fontsCache.cutoutDeadline ??= performance.now() + (deps.cutoutMedia?.waitSeconds ?? 50) * 1000;
          return runCutOut(doc, entry.operation, { mediaRoot: deps.mediaRoot, cutoutMedia: deps.cutoutMedia, operationContext, reports: fontsCache.reports, deadline: fontsCache.cutoutDeadline, graceSeconds: deps.cutoutMedia?.graceSeconds });
        },
        onError(entry, error) {
          if (error?.cutoutError === "CUTOUT_RUNNING" && !entry.operation.optional && !entry.operation.forMove) {
            const wait = { entry, error, with: new Set() };
            waiting.push(wait);
            for (const id of createdIds(entry.operation)) waitingIds.set(id, wait);
            return true;
          }
          return false;
        },
      },
    };
    const REACH_HANDLER = {
      async run(doc, entry) {
        const fonts = fontsCache.fonts ??= await ctx.fontsFor(doc);
        const context = await operationContext(doc, [entry.operation]);
        const result = await applyReachOperation(doc, entry.operation, { store, fonts, agentState, context, mediaRoot: deps.mediaRoot, pieces: deps.pieces });
        (fontsCache.warnings ??= []).push(...(result.warnings ?? []));
        if (result.summary) (fontsCache.summaries ??= []).push(result.summary);
        return parseDocument(result.document);
      },
    };
    const BLOCK_HANDLER = {
      keepAgentError: true,
      async run(doc, entry) {
        await voiceLine(doc, entry.operation);
        let updated = await blocks.apply(doc, entry.operation, fontsCache);
        if (entry.operation.formatName && entry.operation.formatMusic) updated = await fitFormatMusic(updated, entry.operation, fontsCache);
        // A snap puts the cuts on the song's beats as it plays now: fitting the song after it would move them off.
        if (entry.operation.type === "board" && entry.operation.snap === undefined && entry.operation.end === undefined) updated = await fitBoardMusic(updated, fontsCache, entry.operation);
        return updated;
      },
    };
    const TRANSCRIPT_HANDLER = { run: (doc, entry) => runWithTranscript(doc, entry.operation, fontsCache) };
    const specialHandlerFor = (operation) => {
      // A reach op the block runner times (duplicate_layers {at}) goes there, so its cues resolve.
      if (REACH_OPERATIONS.includes(operation.type) && !blocks.handles(operation)) return REACH_HANDLER;
      if (operation.type === "set_font") return SPECIAL_BY_TYPE.set_font;
      if (blocks.handles(operation)) return BLOCK_HANDLER;
      if (needsTranscript(operation)) return TRANSCRIPT_HANDLER;
      return SPECIAL_BY_TYPE[operation.type] ?? null;
    };

    let position = 0;
    while (position < usable.length) {
      const first = usable[position];
      const special = specialHandlerFor(first.operation);
      if (special) {
        if (!dependsOnFailure(first)) {
          try { next = await special.run(next, first); }
          catch (error) {
            if (!special.onError?.(first, error)) {
              const failure = special.keepAgentError && error instanceof AgentError
                ? error
                : ctx.operationFailed(first.index, raw[first.index], first.operation.type, error);
              refuse(first, failure);
            }
          }
        }
        position += 1;
        continue;
      }
      let end = position;
      while (end < usable.length && !specialHandlerFor(usable[end].operation)) end += 1;
      const run = usable.slice(position, end).filter((entry) => !dependsOnFailure(entry) && !alreadyDeleted(entry));
      position = end;
      if (!run.length) continue;
      const context = await operationContext(next, run.map((entry) => entry.operation));
      // add_captions, detect_beats, add_sequence and duck_audio report what they made (audioCaptionOperations.js).
      if (fontsCache.reports) context.reports = fontsCache.reports;
      try {
        next = parseDocument(applyOperations(next, run.map((entry) => entry.operation), context));
      } catch (error) {
        let probe = next;
        let failed = false;
        for (const entry of run) {
          if (dependsOnFailure(entry)) continue;
          try { probe = parseDocument(applyOperations(probe, [entry.operation], context)); }
          catch (single) {
            failed = true;
            refuse(entry, ctx.operationFailed(entry.index, raw[entry.index], entry.operation.type, single));
            // A refused add_layer: a plain layer with its ID stands in, so the ops that use it
            // are still tried and their problems listed too (nothing is saved).
            const standIn = plainLayer(entry.operation);
            if (standIn) {
              try {
                probe = parseDocument(applyOperations(probe, [standIn], context));
                for (const id of createdIds(standIn)) failedIds.delete(id);
              } catch { /* the ops that use it are not tried */ }
            }
          }
        }
        // Each works alone but not all together.
        if (!failed) { problems.push(ctx.operationFailed(null, null, null, error)); return next; }
        next = probe;
      }
    }
    for (const { layerId, index, names, song } of wentWith.values()) {
      const others = names.filter((name) => name !== layerId);
      if (others.length) (fontsCache.notes ??= []).push(`${joinList(others, { limit: 8, kept: 6 })} went with ${layerId} (op ${index}): deleting ${song ? "a song deletes its pieces and move layers" : "a group deletes its layers"}, so ${others.length === 1 ? "that delete was" : "those deletes were"} skipped.`);
      if (others.length < names.length) (fontsCache.notes ??= []).push(`${layerId} was already deleted by op ${index}; the second delete was skipped.`);
    }
    if (waiting.length) {
      const put = new Set(waiting.flatMap((wait) => [wait.entry.index, ...wait.with]));
      if (problems.length || !usable.some((entry) => !put.has(entry.index))) {
        // Nothing else to apply, or another problem: refused as before, with every problem listed.
        for (const wait of waiting) {
          refuse(wait.entry, ctx.operationFailed(wait.entry.index, raw[wait.entry.index], "cut_out", wait.error));
          for (const index of wait.with) blocked.set(index, wait.entry.index);
        }
      } else (fontsCache.deferred ??= []).push(...waiting.map((wait) => ({ ops: [wait.entry.index, ...[...wait.with].sort((a, b) => a - b)], error: wait.error })));
    }
    return next;
  }

  // detect_beats needs the layer's sound analysed first (FFmpeg decodes it; beatDetection.js
  // finds the beats). It runs on its own, on `document` as the operations before it left it, so
  // a sound set earlier in the same edit is the one analysed. The result goes into the operation
  // as `analysis`, replacing anything the caller sent. A sound that cannot be analysed refuses
  // the operation like any other problem.
  async function runDetectBeats(document, operation, work) {
    delete operation.analysis;
    const layer = document.scenes.flatMap((scene) => scene.layers).find((item) => item.id === operation.layerId);
    // Without a layer or a sound, the engine names the problem.
    if (layer?.src) {
      const id = mediaIdFromSource(layer.src);
      const file = id && deps.mediaRoot ? path.join(deps.mediaRoot, id) : null;
      if (!file || !existsSync(file)) throw new Error("the layer's sound is not in kino's media library; import the file with project {action:\"import\", file} and use its src.");
      operation.analysis = await beatAnalysis.get(file);
    }
    const context = await operationContext(document, [operation]);
    if (work.reports) context.reports = work.reports;
    return parseDocument(applyOperations(document, [operation], context));
  }

  // fit_music measures the song first (the beat analysis and its sections, each kept beside the
  // file) and puts both in the operation. Without payoff or turn, the spine's payoff (and turn)
  // beat starts give them (notes brief style.spine).
  // format {slots:{music}}: the song is fit to the video (fit_music) with its drop on the hero (or
  // the quote, or the headline). A song fit_music cannot shape (no steady beat or no drop) stays
  // as laid, and the receipt's notes say why.
  async function fitFormatMusic(document, operation, work) {
    const sceneId = operation.sceneId ?? operation.newSceneId;
    const scene = document.scenes.find((item) => item.id === sceneId);
    const music = scene?.layers.find((item) => item.id === `${sceneId}-music`);
    if (!music) return document;
    const names = new Set(operation.formatCues.map((cue) => cue.name));
    const payoffCue = ["hero", "quote", "headline"].find((name) => names.has(name));
    const payoff = (document.cues ?? []).find((cue) => cue.name === payoffCue)?.time;
    const fit = { type: "fit_music", sceneId, layerId: music.id, ...(payoff > 0 ? { payoff } : {}) };
    try {
      const reports = new Map();
      const fitted = await runFitMusic(document, fit, { ...work, reports });
      // The ending fit_music chose (a phrase end that moved the scene end, or the last hit ringing out).
      const ending = [...reports.values()].find((report) => report?.ending)?.ending;
      (work.notes ??= []).push(`format music: one stretch of the song (fit_music)${payoff > 0 ? `, its drop on ${payoffCue} at ${payoff} s` : ""}${ending ? `; ending: ${ending}` : ""}`);
      return fitted;
    }
    catch (error) {
      (work.notes ??= []).push(`format music: kept as laid, not fit to the beat (${String(error.message).replace(/^fit_music:\s*/, "")})`);
      return document;
    }
  }

  // board {music}: a song laid by hand (no fit_music yet) is placed with its beats: fit_music's
  // stretch, its drop on the spine's payoff (else defaultPayoff), the rhythm from its beats. Run 8
  // typed the song's offset and the rhythm by hand and never called fit_music. A song it cannot
  // shape (no steady beat, no drop), or a fit that would move the board's span, stays as laid:
  // the board is never refused for it.
  async function fitBoardMusic(document, work, operation = {}) {
    const id = document.board?.music;
    const scene = mainScene(document);
    const music = id && id !== "none" ? scene?.layers.find((item) => item.id === id) : null;
    if (!music?.src || music.type !== "audio" || music.fitMusic || scene.layers.some((item) => item.fitMusic === music.id)) return document;
    if ((document.cues ?? []).some((cue) => cue.fitted && String(cue.name).startsWith("song-"))) return document;
    const before = boardSpan(document, document.board);
    const was = music.mediaOffset ?? 0;
    try {
      const reports = new Map();
      const fit = { type: "fit_music", sceneId: scene.id, layerId: music.id };
      const fitted = await runFitMusic(document, fit, { ...work, reports });
      const after = boardSpan(fitted, fitted.board);
      // The end may move with the video's end (fit_music took a phrase end of the song).
      if (Math.abs(after.start - before.start) > 0.05 || Math.abs(after.end - before.end - (after.length - before.length)) > 0.05) {
        (work.notes ??= []).push(`board music: kept as laid (fit_music would move it to ${after.start}-${after.end} s, off the board's ${before.start}-${before.end} s)`);
        return document;
      }
      const head = mainScene(fitted).layers.find((item) => item.id === music.id);
      const ending = [...reports.values()].find((report) => report?.ending)?.ending;
      (work.notes ??= []).push(`board music: placed with fit_music (song from ${head?.mediaOffset ?? 0} s, was ${was} s; cues song-*${fitted.rhythm ? `, rhythm ${fitted.rhythm.bpm} bpm from ${fitted.rhythm.offset} s` : ""}); update_layer mediaOffset puts it back${ending ? `; ending: ${ending}` : ""}`);
      payoffOffer(work, "board music", [...reports.values()], fit, fitted, before, scene.id, music.id);
      return fitted;
    }
    catch (error) {
      // A bed with no drop or no steady beat (a voice-over bed, a tone): the board answers as before,
      // with a note only on the call that names the music (run 8: the song stayed as laid, unsaid).
      const why = /no drop/.test(error?.message) ? "no drop" : /steady beat/.test(error?.message) ? "no steady beat" : null;
      if (operation.music !== undefined && why) (work.notes ??= []).push(`board music: kept as laid (the song has ${why} measured; update_layer mediaOffset places it)`);
      return document;
    }
  }

  // The fit's note when the spine's payoff leaves the drop under 4 bars (its receipt is not shown
  // here). kino does not move approved shots by itself (lead decision): the note gives the one edit
  // that moves the payoff shots to the drop: the board with its shots re-cued (before the spine's
  // payoff squeezed into the time before the new drop, from it on stretched over the rest), and
  // fit_music with that payoff. Given for board {music} and for a fit_music sent on its own after a board.
  function payoffOffer(work, label, reports, fit, fitted, before, sceneId, musicId) {
    const short = reports.flatMap((report) => report?.notes ?? []).find((note) => note.startsWith("the drop plays "));
    const gives = Number(/payoff ([\d.]+) s gives/.exec(short ?? "")?.[1]);
    if (!short || !(gives > 0) || typeof fit.payoff !== "number") return;
    const cues = payoffShotCues(fitted.board?.shots ?? [], fit.payoff, gives, before);
    (work.notes ??= []).push(`${label}: ${short}. The board's shots stay as approved; to move the payoff shots to the drop, send one edit: board with each shot as it is but these cues (${cues}), then {op:"fit_music", sceneId:"${sceneId}", layerId:"${musicId}", payoff:${gives}}`);
  }

  // The board's shot cues with the payoff moved from `from` to `to` (scene seconds): each cut before
  // `from` scaled into start..to, each cut from it on mapped from from..end onto to..end, so the shots
  // stay in order with no gap. "1 0-1.2, 2 1.2-4.3, ..." (shot number, start-end).
  function payoffShotCues(shots, from, to, { start, end }) {
    const map = (time, [a, b], [c, d]) => c + ((time - a) * (d - c)) / Math.max(1e-6, b - a);
    const move = (time) => Math.round((time < from ? map(time, [start, from], [start, to]) : map(time, [from, end], [to, end])) * 100) / 100;
    return shots.map((shot, index) => `${index + 1} ${move(shot.cue)}-${move(shot.cue + shot.dur)}`).join(", ");
  }

  async function runFitMusic(document, operation, work) {
    delete operation.analysis;
    delete operation.shape;
    const layer = document.scenes.flatMap((scene) => scene.layers).find((item) => item.id === operation.layerId);
    if (layer?.src) {
      const file = mediaFileOf(layer);
      operation.analysis = await beatAnalysis.get(file);
      operation.shape = await songShapes.get(file, operation.analysis);
      // The file's length from importing it when shorter: FFmpeg 6 also decodes an AAC file's end
      // padding (up to 1024 samples, 23 ms at 44.1 kHz), which would put the song's ending late.
      const length = (await ctx.mediaRecord(layer.src))?.duration;
      if (length > 0 && !(operation.shape.seconds <= length)) operation.shape = { ...operation.shape, seconds: length };
    }
    // A board shot with drop:true pins the drop: its cue is the payoff (before the spine's).
    delete operation.pinned;
    const pin = operation.payoff === undefined && mainScene(document)?.layers.some((item) => item.id === operation.layerId) ? pinnedDrop(document.board) : null;
    if (pin) Object.assign(operation, { payoff: pin.shot.cue, pinned: `shot ${pin.number} (drop:true)` });
    const spine = (await agentState.read(document.id).catch(() => null))?.brief?.style?.spine;
    const beatOf = (role) => (Array.isArray(spine) ? spine.find((beat) => beat?.role === role)?.from : undefined);
    if (operation.payoff === undefined && typeof beatOf("payoff") === "number") operation.payoff = beatOf("payoff");
    // The spine's turn only before the payoff: a pinned drop earlier than the spine's turn is not refused for it.
    if (operation.turn === undefined && typeof beatOf("turn") === "number" && !(pin && beatOf("turn") >= operation.payoff)) operation.turn = beatOf("turn");
    const context = await operationContext(document, [operation]);
    if (work.reports) context.reports = work.reports;
    return parseDocument(applyOperations(document, [operation], context));
  }

  // sync_clips compares the two clips' sound first (backend/clip-sync.mjs, engine/clipSync.js), unless
  // `at` names the same moment in each. Like detect_beats it runs on its own, with the match put
  // in as `match` (replacing anything the caller sent). search: only offsets within that many
  // seconds of how the clips line up now.
  async function runSyncClips(document, operation, work) {
    delete operation.match;
    if (operation.at === undefined) {
      const { layer, to } = syncLayers(document, operation);
      const curves = [];
      for (const item of [layer, to]) {
        try { curves.push(await syncCurves.get(mediaFileOf(item))); }
        catch (error) {
          if (!/no sound/i.test(error.message)) throw error;
          throw new Error(`sync_clips: "${item.name}" has no sound track, so the clips cannot be matched by sound. ${SYNC_FALLBACK}`);
        }
      }
      const search = operation.search === undefined ? {} : { search: operation.search, around: currentLag(layer, to) };
      operation.match = matchEnvelopes(curves[0], curves[1], search);
    }
    const context = await operationContext(document, [operation]);
    if (work.reports) context.reports = work.reports;
    return parseDocument(applyOperations(document, [operation], context));
  }

  // cut_speech and add_captions {speech} need the voice's transcript: made on this computer the
  // first time (backend/speech/transcribe.mjs) and kept beside the file. Like detect_beats, the
  // operation runs on its own, on the document as the operations before it left it, with the
  // transcript put in as `transcript` (replacing anything the caller sent).
  function needsTranscript(operation) {
    return operation?.type === "cut_speech" || operation?.type === "duck_audio" || operation?.type === "place_broll" || operation?.type === "keep_line" || (operation?.type === "add_captions" && operation.speechId !== undefined);
  }

  // move voice-type {speech, line}: the line's words and times from the voice's transcript
  // (made on first use, as for add_captions {speech}); the move keeps them as its words.
  async function voiceLine(document, operation) {
    if (operation?.type !== "move" || operation.name !== "voice-type" || operation.speech === undefined) return;
    // With your text layer, the line is its text unless line says otherwise.
    const own = operation.line === undefined && typeof operation.layer === "string"
      ? document.scenes.flatMap((item) => item.layers).find((item) => item.id === operation.layer && item.type === "text") : null;
    if (own) operation.line = own.text;
    if (operation.line === undefined) throw new Error("voice-type speech needs line: the words to set, as said (or layer, your text layer holding them).");
    const scene = document.scenes.find((item) => item.layers.some((layer) => layer.id === operation.speech));
    const layer = scene?.layers.find((item) => item.id === operation.speech);
    if (!layer?.src) throw new Error("voice-type speech is the audio or video layer with the voice.");
    const transcript = await transcripts.get(mediaFileOf(layer), document, layer);
    operation.words = spokenLine(scene, layer, transcript, operation.line);
    delete operation.speech;
    delete operation.line;
  }

  // The media library file a layer plays, or a refusal that says to import it.
  function mediaFileOf(layer) {
    const id = mediaIdFromSource(layer.src);
    const file = id && deps.mediaRoot ? path.join(deps.mediaRoot, id) : null;
    if (!file || !existsSync(file)) throw new Error("the layer's sound is not in kino's media library; import the file with project {action:\"import\", file} and use its src.");
    return file;
  }

  // A song (a file kino found a steady beat in: a tempo it is sure of) is music, not speech.
  async function isMusicFile(file) {
    if (await isSoundEffect(file)) return false;
    try {
      const beats = JSON.parse(await readFile(`${file}.beats`, "utf8"));
      return steadyBeat(beats) || await foundSong(file, beats);
    } catch { return false; }
  }

  async function runWithTranscript(document, operation, work) {
    delete operation.transcript;
    delete operation.lyrics;
    // add_captions that names no face, in a look drawn in a bundled stand-in sans (Inter, Montserrat)
    // or no look: a saved reference's measured subtitle lettering, else the brief's caption face (the
    // style bible's, else its kind of edit's). A family the agent names, and a look with its own face
    // (editorial's serif), stay as they are.
    if (operation.type === "add_captions" && operation.fontFamily === undefined
      && ["inter", "montserrat"].includes(String(CAPTION_LOOKS[operation.look]?.fontFamily ?? "Inter").toLowerCase())) {
      const label = labelsByJob((await ctx.measuredTypeLabels(document.id).catch(() => null))?.measured ?? []).subtitle;
      const pick = label ? { family: label.family, weight: label.weight, from: `label ${label.ref} @${label.labelAt ?? label.at} (${label.family} ${label.weight})` }
        : (await ctx.briefPicks(document, (await agentState.read(document.id).catch(() => null))?.brief, (await loadFonts()).faces ?? [])).subtitle;
      if (pick) {
        Object.assign(operation, { fontFamily: pick.family, ...(operation.fontWeight === undefined && pick.weight ? { fontWeight: pick.weight } : {}) });
        if (Array.isArray(work?.notes)) work.notes.push(`add_captions face from ${pick.from}; fontFamily changes it`);
      }
    }
    if (operation.type === "duck_audio") {
      operation.speech = await savedSpeechOf(document, operation.under);
      // The music's level sets the depth (without `to`); each under layer's says when it is loud.
      operation.levels = await levelsOf(document, operation.to === undefined ? [operation.layerId, ...(operation.under ?? [])] : (operation.under ?? []));
    }
    const layerId = operation.type === "cut_speech" || operation.type === "keep_line" ? operation.layerId : operation.type === "add_captions" || operation.type === "place_broll" ? operation.speechId : null;
    const layers = document.scenes.flatMap((scene) => scene.layers);
    // keep_line levels the line against the music around it and ends the release on a beat: the
    // measured loudness of the scene's sound layers and the beats of its audio layers.
    if (operation.type === "keep_line") {
      delete operation.levels;
      delete operation.beats;
      // Only the layers it can use: the line's clip (and its cut pieces, same file), the named duck
      // layer and the audio layers; a scene of 15 muted footage clips is not measured clip by clip.
      const owner = layers.find((item) => item.id === layerId);
      const sound = (document.scenes.find((scene) => scene.layers.some((item) => item.id === layerId))?.layers ?? [])
        .filter((item) => item.src && (item.type === "audio" || (item.type === "video" && (item.id === operation.duckId || item.src === owner?.src))));
      operation.levels = await levelsOf(document, sound.map((item) => item.id));
      operation.beats = {};
      for (const item of sound.filter((entry) => entry.type === "audio")) {
        try { operation.beats[item.id] = JSON.parse(await readFile(`${mediaFileOf(item)}.beats`, "utf8")); } catch { /* no beats: the old release */ }
      }
      // keep_line {sound}: the clip's classified sounds in file seconds, every label listed (SOUND_LISTED).
      delete operation.events;
      delete operation.eventsWhy;
      if (operation.sound !== undefined && owner?.src) {
        const found = await ctx.clipSounds(mediaFileOf(owner), { sure: SOUND_LISTED });
        if (found.events) operation.events = found.events;
        else operation.eventsWhy = found.why;
      }
    }
    const layer = layers.find((item) => item.id === layerId);
    // place_broll starts each clip on one of its file's shots (backend/shot-detection.mjs).
    if (operation.type === "place_broll") {
      operation.shots = {};
      for (const id of operation.layerIds ?? []) {
        const clip = layers.find((item) => item.id === id);
        if (clip?.type === "video" && clip.src) operation.shots[id] = (await ctx.fileShots(clip.src)).shots;
      }
    }
    // Without a layer or a sound, the engine names the problem.
    // keep_line {from, to} needs the words only for its subtitle: not when it has its own text (or none),
    // and a clip whisper cannot read (speech in another language) still keeps its stretch.
    const wordsOptional = operation.type === "keep_line" && operation.line === undefined;
    if (layer?.src && (layer.type === "audio" || layer.type === "video") && !(wordsOptional && (operation.text !== undefined || operation.subtitle === false || operation.sound !== undefined))) {
      const file = mediaFileOf(layer);
      // keep_line finds the line in the transcript the agent was shown (linesToName, look source),
      // also one heard before the brief's names changed, instead of hearing the clip again.
      // add_captions {replace}: the words of a song are the ones kino already kept beside the file (the first
      // pass heard them): any saved transcript counts, and only a file with none is heard, once.
      // add_captions {replace}: a found song's synced lyrics (LRCLIB, kept beside the file) are its words,
      // whole lines with their start times; whisper on the mixed song is the fallback (offline, no lyrics).
      if (operation.type === "add_captions" && operation.replace !== undefined) {
        const lyrics = await (deps.lyricsLookup ?? lookupLyrics)(file).catch(() => null);
        if (lyrics) operation.lyrics = lyrics;
      }
      const shown = !operation.lyrics && (operation.type === "keep_line" || (operation.type === "add_captions" && operation.replace !== undefined)) && transcripts.saved ? await transcripts.saved(file, document, layer, { any: true }).catch(() => null) : null;
      if (!operation.lyrics) try { operation.transcript = shown ?? await transcripts.get(file, document, layer); } catch (error) { if (!wordsOptional) throw error; }
    }
    const context = await operationContext(document, [operation]);
    if (work.reports) context.reports = work.reports;
    const next = parseDocument(applyOperations(document, [operation], context));
    if (operation.type === "keep_line") await capKeptLinePeak(next, operation, work.reports?.get(operation));
    return next;
  }

  // A line keep_line leveled (voiceLevel) is measured in the scene's mix (line-peak.mjs): it comes
  // down when its lift sends the mix over the limiter there, and the receipt's ways prints the peak.
  async function capKeptLinePeak(document, operation, report) {
    const scene = document.scenes.find((item) => item.id === operation.sceneId);
    const layer = scene?.layers.find((item) => item.id === operation.layerId);
    if (!deps.mediaRoot || !report || !layer || !Array.isArray(report.scene)) return;
    let pieces;
    try { pieces = speechPieces(scene, layer); } catch { pieces = [layer]; }
    const ids = pieces.filter((piece) => Number.isFinite(piece.voiceLevel)).map((piece) => piece.id);
    if (!ids.length) return;
    let directory = null;
    try {
      directory = await makeTempFolder("kino-mix-");
      const peak = await capLinePeak(scene, { layerIds: ids, start: report.scene[0], end: report.scene[1], mediaRoot: deps.mediaRoot, directory, gainStage: report.way === "gain" });
      if (peak) applyLinePeak(report, peak);
    } catch { /* not measured: the receipt keeps the loudness stand-in */ }
    finally { if (directory) await removeTempFolder(directory); }
  }

  // A glow this edit added or changed on a video or image, said once in the receipt with the
  // layer's own brightness (export.mjs measureLayerBrightness): threshold "auto" says the threshold
  // the render measures; a number at or above the layer's 99th luma percentile says so, since
  // under 1% of the picture then glows. Members of an animation group count. At most 4 layers are
  // measured per edit; a picture that cannot be read says nothing.
  async function glowThresholdNotes(document, touched, nameOf) {
    const ids = new Set(touched);
    const notes = [];
    const [start, top] = GLOW_PERCENTILES.map((share) => Math.round(share * 100));
    for (const scene of document.scenes ?? []) for (const layer of scene.layers ?? []) {
      if (notes.length >= 4 || (layer.type !== "video" && layer.type !== "image")) continue;
      const glows = animationTreeEntries(layer.animations, { enabledOnly: true, groups: false })
        .filter(({ animation, parents }) => (ids.has(animation.id) || parents.some((id) => ids.has(id))) &&
          animation.effect === "glow" && animation.to?.mode !== "behind" && (readsBrightness(animation) || Number.isFinite(animation.to?.threshold)))
        .map(({ animation }) => animation);
      if (!glows.length) continue;
      const measured = await measureLayerBrightness(scene, layer, { mediaRoot: deps.mediaRoot }).catch(() => null);
      if (!autoGlowRamp(measured)) continue;
      const names = (list) => list.map((animation) => nameOf(animation.id)).join(", ");
      const auto = glows.filter(readsBrightness);
      const ramp = auto.length && autoGlowRamp(measured, Number.isFinite(auto[0].to?.softness) ? auto[0].to.softness : undefined);
      if (ramp) notes.push(`glow ${names(auto)} on ${nameOf(layer.id)}: threshold auto measured ${ramp[0].toFixed(2)} (the layer's ${start}th luma percentile), full glow from ${(ramp[0] + ramp[1]).toFixed(2)}; a number sets it by hand.`);
      const above = glows.filter((animation) => !readsBrightness(animation) && animation.to.threshold >= measured[1]);
      if (above.length) notes.push(`glow ${names(above)} on ${nameOf(layer.id)}: threshold ${above[0].to.threshold} is at or above the layer's ${top}th luma percentile (${measured[1].toFixed(2)}), so under 1% of it glows; threshold "auto" starts at its ${start}th (${autoGlowRamp(measured)[0].toFixed(2)}).`);
    }
    return notes;
  }

  // duck_audio sets its depth from the measured loudness of the music and the voices
  // ({layerId: curve}, backend/loudness-curve.mjs); a file measured once is kept beside it.
  async function levelsOf(document, ids) {
    const levels = {};
    const layers = document.scenes.flatMap((scene) => scene.layers);
    for (const id of new Set(ids)) {
      const layer = layers.find((item) => item.id === id);
      if (!layer?.src || (layer.type !== "audio" && layer.type !== "video")) continue;
      try { levels[id] = await loudnessCurves.get(mediaFileOf(layer)); } catch { /* not measured: the default depth */ }
    }
    return levels;
  }

  // duck_audio dips under a voice's words: the saved transcript of each under layer that has one
  // ({layerId: transcript}); nothing is transcribed here, and a song has no words to follow.
  async function savedSpeechOf(document, under) {
    const speech = {};
    const layers = document.scenes.flatMap((scene) => scene.layers);
    for (const id of Array.isArray(under) ? under : []) {
      const layer = layers.find((item) => item.id === id);
      if (!layer?.src || (layer.type !== "audio" && layer.type !== "video")) continue;
      try {
        const file = mediaFileOf(layer);
        if (await isMusicFile(file)) continue;
        const transcript = await transcripts.saved?.(file, document, layer);
        if (Array.isArray(transcript?.words)) speech[id] = transcript;
      } catch { /* no saved transcript: the dip follows the clip */ }
    }
    return speech;
  }

  // inspect {targets:["cuts"]}: the cuts of the video (its longest shown scene) with the words
  // around each from the saved transcripts and the loudness from the saved peaks. Nothing is
  // transcribed here: a check with pixels transcribes the heard sound.
  async function cutListFor(document, codes, from) {
    const scene = videoScene(document);
    if (!scene) throw new AgentError("bad_input", "cuts: the project has no scene.");
    const heard = new Map();
    const savedOf = async (cache, file, layer) => { try { return (await cache.saved?.(file, document, layer)) ?? null; } catch { return null; } };
    for (const layer of scene.layers) {
      if ((layer.type !== "video" && layer.type !== "audio") || !layer.src || layer.enabled === false) continue;
      if (!(Number(layer.volume ?? 1) > 0 || (layer.animations ?? []).some((animation) => animation?.to && "volume" in animation.to))) continue;
      const file = mediaFileOf(layer);
      const music = await isMusicFile(file);
      const transcript = music ? null : await savedOf(transcripts, file, layer);
      heard.set(layer.id, {
        words: transcript?.words ?? null, sound: soundLevels(await savedOf(audioPeaks, file)),
        missing: music ? "music" : "not transcribed yet (check {pixels:true} transcribes it)",
      });
    }
    return cutListText(scene, heard, { name: (id) => refName(id, codes), from });
  }

  // inspect {targets:["speech:<layer>"]} (or "speech:<layer>[from=30]"): the words the voice
  // says, with transcript indices, scene times and the slips (engine/speech.js speechText).
  async function speechList(document, codes, target, budget = SPEECH_BUDGET_ONE) {
    const [, ref, whole, from] = SPEECH_TARGET.exec(String(target).trim());
    const resolver = createResolver(document, codes);
    const layerId = resolver.resolve(ref, "layer");
    const scene = document.scenes.find((item) => item.layers.some((layer) => layer.id === layerId));
    const layer = scene.layers.find((item) => item.id === layerId);
    const pieces = checkSpeechLayer(scene, layer, "speech");
    const started = performance.now();
    const transcript = await transcripts.get(mediaFileOf(pieces[0]), document, pieces[0]);
    const how = transcript.cached ? "saved transcript" : `transcribed in ${Math.round((performance.now() - started) / 100) / 10} s`;
    // A cut voice reads the transcript its cuts were made on; say so when the brief names others.
    const wanted = projectNames((await agentState.read(document.id).catch(() => null))?.brief ?? null);
    const pinned = pieces[0].cutWords?.length && wanted.join("\n") !== (transcript.names ?? []).join("\n") ? wanted : null;
    // The first piece lists the whole voice; another piece of a cut voice lists only its own words.
    // [file]: every word of the file in file seconds, however long the scene is.
    const words = whole ? fileWords(transcript, pieces[0]) : speechWords(scene, pieces, transcript).filter((word) => layer === pieces[0] || word.piece === layer);
    const text = speechText({
      layerName: layer.name, words, transcript, from: from === undefined ? null : Number(from), how, file: Boolean(whole),
      voice: pieces[0].name, pieces: pieces.map((piece) => piece.name), cut: cutSpeechIndices(pieces, transcript), pinned, budget,
    });
    return { text, words: words.length };
  }

  return { applyAll, cutListFor, glowThresholdNotes, isMusicFile, levelsOf, mediaFileOf, runWithTranscript, speechList };
}
