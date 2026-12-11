// Checkpoints, storyboard stops, dashboard stop answers, board pages/shots, and brief/origin setup.
import path from "node:path";
import { uptime } from "node:os";
import { NEEDS_WAIVER } from "./needs.mjs";
import { isFoundClip } from "../footage-finder/actions.mjs";
import { FOOTAGE_WAIVER, footageLed, footageStepOn } from "../footage-finder/step.mjs";
import { isSubjectEdit } from "./subject-edit.mjs";
import { parseDocument } from "../../engine/model.js";
import { documentChanges } from "../../engine/documentChanges.js";
import { mediaAllowedIn } from "../media-use.mjs";
import { closest } from "./refs.mjs";
import { knownAgent } from "./live.mjs";
import { refName } from "./describe.mjs";
import { applyBrief, asksOf, aspectLabel, briefChanges, briefData, BriefError, briefText, hasBrief, notBuilt, plainWordsProblem, REFERENCES_WANTED, referenceSearches, savedText, songTitleOf, storedQuoteProblem, SUBJECT_SLOT, TREATMENTS_WAIVER, videoFacts } from "./brief.mjs";
import { answerStep, checkpointStep, dashboardAnswerStep, finalRefusal, openStops, reopenStep, reviseWaitingBoard, settleWaiting, StopError, stopRules, stopsSummary, waitingData, waitingStop, workPrint } from "./stops.mjs";
import { addRejected } from "./style.mjs";
import { pickedType } from "./treatments.mjs";
import { activeApproval, boardFacts, boardPrint, laterAnswer, reframeApproved, settleBoard } from "./board.mjs";
import { reframeBoard } from "../../engine/board.js";
import { boardLook, BoardLookError, boardShotImage, SHOT_WIDTHS, styleFrameFacts, styleFrameImage } from "./board-look.mjs";
import { boardData as boardScreenData } from "./board-data.mjs";
import { videoScene } from "./quality.mjs";
import { radioPhase } from "./radio.mjs";
import { barGrid } from "../../engine/fitMusic.js";
import { pickQuote } from "./tries.mjs";
import { pickedSketch } from "./sketches.mjs";
import { shapeOf } from "../../engine/footage/layout.js";
import { followOps, majorityShape, namedShape, sizeLikeFootage, sizeOfShape } from "../../engine/quality/rules/shape.js";
import { mediaIdFromSource } from "../../engine/replaceMedia.js";
import { originPhrase, originQuery } from "../inspire.mjs";
import { call as nextOf } from "./next-call.mjs";
import { AgentError, BRIEF_KEYS, capCache, compact, errorReply, ORIGIN_RETRY_MS, ORIGIN_WAIT_MS, plural, REFERENCE_WAIVER } from "./service-help.mjs";

export function createServiceStops(ctx) {
  const { agentState, appSeenWithin, beatAnalysis, byYou, deps, footageActions, footageStepShown, look, now, songShapes, store } = ctx;
  // ---- stops (stops.mjs, direction plan §6) -------------------------------------------------
  // The person's stop rules: ask or allow, and the skip-under lengths, from their settings.
  const stopRulesNow = () => stopRules(deps.approvals?.rules?.(), deps.approvals?.limits?.());

  // too_fast measures the time since an ask on the computer's steady clock, saved with the round
  // as {at, boot}: the wall clock can jump by seconds (on the Windows PC, WSL 2 steps it back half
  // a second every few seconds and spikes 8 s ahead), which would refuse a real answer or let a
  // quick one through. The steady clock counts from boot, so it holds across a kino restart;
  // after a reboot (boot moved) the round's askedAt is used. Tests with their own clock use it,
  // or their own steady clock (deps.steadyNow) to show a wall clock jump changes nothing.
  const steadyNow = deps.steadyNow ?? deps.now ?? (() => Number(process.hrtime.bigint() / 1_000_000n));

  const bootedAt = deps.steadyNow || deps.now ? 0 : Date.now() - uptime() * 1000;

  const sameBoot = (boot) => Math.abs(boot - bootedAt) < 120_000;

  const roundOf = (draft, id) => draft.stops?.find((round) => round.id.toLowerCase() === String(id ?? "").trim().toLowerCase());

  // The stop a write would go past: { projectId, round } when the call's project has a stop
  // waiting for the person's answer, else null. The call's project is the one it names (project
  // calls name it with id), or the open one. project create names a new project, so it never waits.
  async function waitingFor(verb, input) {
    if (verb === "project" && input.action === "create") return null;
    const named = verb === "project" ? input.id ?? input.project : input.project;
    const projectId = named == null ? await ctx.readCurrent() : String(named);
    if (!projectId) return null;
    const known = await store.getProject(projectId).catch(() => null);
    if (!known || known.trashedAt) return null;
    const round = await liveStop(known);
    return round ? { projectId: known.document.id, round } : null;
  }

  // The stop waiting on this project (`record` from the store), or null. A waiting stop that no
  // longer stands is closed and saved first (settleWaiting: the person undid or changed the work
  // it showed, the video has no such stop now, or their settings allow it), so the agent is not
  // told to wait for an answer kino would refuse.
  async function liveStop(record) {
    const projectId = record.document.id;
    if (!waitingStop(await agentState.read(projectId))) return null;
    const facts = { video: await videoFactsFor(record.document), rules: stopRulesNow(), rev: record.revision, work: workPrint(record.document), now: now(), board: boardFacts(record.document) };
    const still = await agentState.update(projectId, (draft) => { settleWaiting(draft, facts); return structuredClone(waitingStop(draft)); });
    if (!still) ctx.wakeStopWaiters(projectId);
    return still;
  }

  // videoFacts, where footage also counts clips uploaded to the project but not placed yet, so
  // the storyboard stop asks before the build. Every stop site uses it, so a board round asked on
  // imported clips is not closed elsewhere as "no such stop now". The library is read only while
  // nothing is built and no video layer is placed: a built video counts only placed clips.
  // The size of each distinct video file the video places, from its library record. A screen
  // recording is shaped by the screen, not by how it was filmed, so it is left out as shape_guess does.
  async function footageSizesOf(document) {
    const ids = new Set();
    for (const scene of document.scenes) {
      if (scene.isComponent) continue;
      for (const layer of scene.layers) {
        const id = layer.type === "video" && layer.src && layer.enabled !== false ? mediaIdFromSource(layer.src) : null;
        if (id) ids.add(id);
      }
    }
    const media = (await deps.listMedia?.().catch(() => [])) ?? [];
    // No video layer placed yet: the project's own video files stand in, so the stops that ask
    // before the cut already know the footage's shape.
    const wanted = ids.size ? (item) => ids.has(item.id)
      : (item) => mediaAllowedIn(item, document.id) && String(item.mime ?? "").startsWith("video/");
    return media.filter((item) => wanted(item) && !item.recording && item.width > 0 && item.height > 0).map((item) => ({ width: item.width, height: item.height }));
  }

  async function videoFactsFor(document) {
    // shapeFollowed: kino gave the scene its footage's shape at the first import (shapeAtImport), so the stops ask about it.
    const followed = (await agentState.read(document.id).catch(() => null))?.shapeFollowed ? { shapeFollowed: true } : {};
    const facts = { ...videoFacts(document), ...followed };
    if (facts.footage || !notBuilt(document)) return facts;
    return { ...videoFacts(document, (await deps.listMedia?.().catch(() => [])) ?? []), ...followed };
  }

  // The song this video is about, in the person's words or the song's own title: the song the
  // agent marked as named by the person (library soundtrack song; its title when that was a
  // link or an id), else the longest audio of 20 s or more in this project that is one of its
  // soundtrack candidates (so never a sound effect or an ambience). "" when there is none.
  async function songTitleFor(projectId) {
    const candidates = (await agentState.read(projectId)).soundtrack?.candidates ?? [];
    const media = (await deps.listMedia?.().catch(() => [])) ?? [];
    return songTitleOf(candidates, media.filter((item) => mediaAllowedIn(item, projectId) && String(item.mime ?? "").startsWith("audio/")));
  }

  // The measured song this video is about, for the drafted spine (brief.mjs draftSpine puts the
  // payoff on its drop): the song songTitleFor picks, with its grid and sections read from the
  // .beats and .song files beside it. Never a new measure (directionFacts runs on most calls).
  // null when there is none, it is not measured yet, or it has no steady beat or no drop.
  async function songFactsFor(projectId) {
    try {
      const candidates = (await agentState.read(projectId)).soundtrack?.candidates ?? [];
      const media = ((await deps.listMedia?.().catch(() => [])) ?? []).filter((item) => mediaAllowedIn(item, projectId) && String(item.mime ?? "").startsWith("audio/"));
      const songs = media.filter((item) => item.duration >= 20 && candidates.some((entry) => entry.id === item.credit?.id)).sort((a, b) => b.duration - a.duration);
      const named = candidates.find((entry) => entry.picked && entry.named);
      const item = songs.find((entry) => named && entry.credit?.id === named.id) ?? songs[0];
      if (!item?.id || !deps.mediaRoot) return null;
      const file = path.join(deps.mediaRoot, item.id);
      const analysis = await beatAnalysis.saved?.(file);
      const shape = await songShapes.saved?.(file);
      if (!analysis || !shape || !shape.sections.some((part) => part.kind === "drop")) return null;
      const grid = barGrid(analysis, shape.sections);
      return grid ? { sections: shape.sections, seconds: shape.seconds ?? analysis.duration, whole: shape.whole !== false, bar: grid.bar, beat: grid.beat, downbeat: grid.downbeat } : null;
    } catch { return null; }
  }

  // The song-free twin of a search the agent sent from the step's filled words: the filled twin,
  // or, when the step left a slot for the subject, the agent's own words before the song's title.
  function songFreeTwin(filled, typed) {
    if (!filled?.withoutSong) return "";
    const sent = String(typed).replace(/\s+/g, " ").trim();
    if (!filled.search.includes(SUBJECT_SLOT)) return filled.search.toLowerCase() === sent.toLowerCase() ? filled.withoutSong : "";
    const tail = filled.search.slice(filled.search.indexOf(SUBJECT_SLOT) + SUBJECT_SLOT.length);
    const subject = sent.toLowerCase().endsWith(tail.toLowerCase()) ? sent.slice(0, sent.length - tail.length).trim() : "";
    return subject ? `${subject} edit` : "";
  }

  // The first inspire search for this video's own words: the step's filled search while the brief
  // names something, else the placeholder the refusals and gates have always shown.
  async function findSearchFor(projectId) {
    const brief = (await agentState.read(projectId)).brief;
    return (hasBrief(brief) ? referenceSearches(brief, await songTitleFor(projectId))?.search : null) ?? "<an edit like yours>";
  }

  // What the person said outside the brief's asks: their words when they answered a stop and the
  // notes they typed, both recorded by kino (a note an agent adds is not theirs).
  // A sketch they picked on the dashboard counts too (its pick quote, tries.mjs pickQuote).
  const saidElsewhere = (state) => [...(state?.stops ?? []).map((round) => round?.answer?.words), ...(state?.notes ?? []).filter((note) => note?.typed === true).map((note) => note.text),
    ...(state?.tries ?? []).filter((round) => round?.treatmentSaved).map((round) => pickQuote(round, round.options.find((option) => option.letter === round.pick)))]
    .filter((words) => typeof words === "string" && words.trim());

  // videoFacts plus what the direction step needs about references: how many the project saved
  // (left out when kino has no inspire, so the step is skipped) and whether the check is waived;
  // and about the material: needs {checked} when the video has footage or speech (left out
  // otherwise, or when waived, so the step is skipped).
  async function directionFacts(document) {
    const references = deps.inspire ? await savedReferences(document.id) : undefined;
    const waivers = document.checkWaivers ?? [];
    const referenceWaived = waivers.some((waiver) => waiver.code === REFERENCE_WAIVER && waiver.target === "*");
    const treatmentsWaived = waivers.some((waiver) => waiver.code === TREATMENTS_WAIVER && waiver.target === "*");
    // The order step (brief.mjs orderStep) also wants the saved ids and whether one was studied.
    const saved = references ? await savedIds(document.id) : [];
    const studied = references !== undefined ? ((await agentState.read(document.id)).studied ?? []) : undefined;
    const facts = { ...(await videoFactsFor(document)), references, referenceWaived, treatmentsWaived, saved, studied };
    // The first moment still to label for each saved reference (inspire seenStatus): the order step labels what was studied.
    if (references !== undefined && saved.length && deps.inspire?.seenStatus) {
      const status = await deps.inspire.seenStatus(document.id).catch(() => ({}));
      facts.seenOpen = Object.fromEntries(Object.entries(status).filter(([, entry]) => entry.open != null).map(([id, entry]) => [id, entry.open]));
      // The counts for the label step: how many moments each reference has, how many are labeled, which are left.
      facts.seenCount = Object.fromEntries(Object.entries(status).map(([id, entry]) => [id, { of: entry.moments?.length ?? 0, labeled: entry.labeled ?? 0, left: entry.left ?? [] }]));
    }
    // The brief's playback compares the frame with the shape of the footage placed (shapeLine).
    const footageSizes = await footageSizesOf(document);
    if (footageSizes.length) facts.footageSizes = footageSizes;
    // The first search is filled from what the person named, while references are still wanted.
    if (references !== undefined && references < REFERENCES_WANTED && !referenceWaived) facts.songTitle = await songTitleFor(document.id);
    // The signature step offers the product's own picture: read the library only while it is next.
    const brief = (await agentState.read(document.id)).brief;
    if (brief?.treatments?.picked && !brief.style?.signatures?.length) facts.picture = await productPicture(document.id);
    // The pick: someone at the app picks from sketches of the project's own clips (sketch-step.mjs).
    if (!brief?.treatments?.picked) {
      facts.appSeen = appSeenWithin();
      if (facts.appSeen && deps.soundtrack && ctx.songSearchOn()) facts.songFinder = true;
      if (facts.appSeen) facts.files = ((await deps.listMedia?.().catch(() => [])) ?? [])
        .filter((item) => mediaAllowedIn(item, document.id) && /^(video|image)\//.test(item.mime ?? "") && typeof item.name === "string").map((item) => item.name);
    }
    // The song is a step of its own before the plan when nothing chose one (nextMove).
    if (deps.soundtrack && ctx.songSearchOn() && brief?.treatments?.picked && notBuilt(document)) facts.songNeeded = await songNeeded(document);
    // Sound first (radio.mjs): a song is in the project, nothing is cut yet and someone is at the app.
    if (brief?.treatments?.picked && !facts.songNeeded && notBuilt(document) && appSeenWithin() && ctx.radioSongOf(document)) facts.radio = radioPhase(await agentState.read(document.id));
    // A measured song puts the drafted payoff on its drop (draftSpine); read only while the spine is next.
    if (brief?.treatments?.picked) {
      const song = await songFactsFor(document.id);
      if (song) facts.song = song;
    }
    // A footage-led brief with no clip in the project (the person's or found): the footage step
    // (footage-finder/step.mjs). Any clip or picture of theirs makes it silent: their media leads,
    // and when the picked who is not in their clips the needs step below is the path (with search
    // on, its drafted item offers finding that footage). It ends once something is built, a plan
    // is set or it is waived. On only while the library
    // offers the footage topic (LIBRARY_TOPICS, which the tool schema checks).
    if (footageActions && footageStepShown && !facts.footage && footageLed(brief)) {
      const state = await agentState.read(document.id);
      const step = { built: !notBuilt(document), planned: Boolean(state.plan?.steps?.length), waived: waivers.some((waiver) => waiver.code === FOOTAGE_WAIVER && waiver.target === "*") };
      if (!step.built && !step.planned && !step.waived) step.personMedia = ((await deps.listMedia?.().catch(() => [])) ?? []).some((item) => item?.projectId === document.id && /^image\//.test(item.mime ?? "") && !isFoundClip(item));
      if (footageStepOn(brief, step)) facts.findFootage = true;
    }
    if (waivers.some((waiver) => waiver.code === NEEDS_WAIVER)) return facts;
    const storied = facts.footage || (await someAsync(document.scenes.filter((scene) => !scene.isComponent), (scene) => ctx.hasFootageOrSpeech(scene, document)));
    if (!storied) return facts;
    const checked = Boolean((await agentState.read(document.id)).needs?.checked);
    return { ...facts, needs: { checked, ...(ctx.footageSearchOn() ? { search: true } : {}) } };
  }

  // No song chosen yet: no audio layer, no song-long audio in the project and no song in the sketch
  // they picked. true: nothing found yet (find songs). "pick": candidates are found (a named song
  // is one) and none is in the project (list them ranked, import the best fit: song-step.mjs).
  async function songNeeded(document) {
    if (document.scenes.some((scene) => !scene.isComponent && scene.layers.some((layer) => layer.type === "audio"))) return false;
    const state = await agentState.read(document.id);
    if (pickedSketch(state)?.song) return false;
    const media = (await deps.listMedia?.().catch(() => [])) ?? [];
    if (media.some((item) => mediaAllowedIn(item, document.id) && String(item.mime ?? "").startsWith("audio/") && item.duration >= 20)) return false;
    return state.soundtrack?.candidates?.length ? "pick" : true;
  }

  // The project's own picture for a signature: its largest screenshot or image (not a logo or
  // icon), else its longest clip, by the library's name; null with neither.
  async function productPicture(projectId) {
    const media = ((await deps.listMedia?.().catch(() => [])) ?? []).filter((item) => mediaAllowedIn(item, projectId) && typeof item.name === "string");
    const images = media.filter((item) => /^image\//.test(item.mime ?? "") && !/svg/.test(item.mime) && !/logo|icon|\b(word)?mark\b/i.test(item.name));
    const size = (item) => (item.width ?? 0) * (item.height ?? 0);
    const image = images.sort((a, b) => size(b) - size(a))[0];
    const clip = media.filter((item) => /^video\//.test(item.mime ?? "")).sort((a, b) => (b.duration ?? 0) - (a.duration ?? 0))[0];
    return (image ?? clip)?.name ?? null;
  }

  async function someAsync(list, test) {
    for (const item of list) if (await test(item)) return true;
    return false;
  }

  async function savedReferences(projectId) {
    if (deps.inspire.savedCount) return deps.inspire.savedCount(projectId).catch(() => 0);
    return (await deps.inspire.projectView?.(projectId).catch(() => null))?.saved?.length ?? 0;
  }

  // The saved references' measured loudness, [{id, lufs}] ([] without any): render loudness "auto".
  async function referenceLoudness(projectId) {
    return (await deps.inspire?.savedLoudness?.(projectId).catch(() => [])) ?? [];
  }

  async function savedIds(projectId) {
    if (deps.inspire?.savedIds) return deps.inspire.savedIds(projectId).catch(() => []);
    return (await deps.inspire?.projectView?.(projectId).catch(() => null))?.saved ?? [];
  }

  // The references a type_seen waiver may name (translate.mjs): the brief's style lines' refs and the
  // saved Inspire references. Read only for an edit that waives it.
  // An ask_unmet waiver's reason must name the origin word (state.origin: {words, top}); a search
  // that was skipped has no words, so the waiver says there is nothing to waive.
  async function waiverReferences(resolver, document, ops) {
    const list = Array.isArray(ops) ? ops : [ops];
    resolver.sourceLooks = (await agentState.read(document.id).catch(() => null))?.sourceLooks ?? {};
    if (list.some((op) => op?.code === "ask_unmet")) {
      const origin = (await agentState.read(document.id).catch(() => null))?.origin;
      if (origin?.words?.length) resolver.origin = origin;
    }
    // A reference_kinds waiver quotes the person: checked against their stored asks and replies.
    if (list.some((op) => op?.code === "reference_kinds")) {
      const state = await agentState.read(document.id).catch(() => null);
      const brief = state?.brief;
      resolver.storedQuoteProblem = (quote) => storedQuoteProblem(brief, quote, saidElsewhere(state));
      resolver.plainQuoteProblem = (quote) => plainWordsProblem(brief, quote);
    }
    // default_font and type_seen name a reference moment labeled type: the saved references' labels.
    if (deps.inspire?.savedFingerprints && list.some((op) => op?.code === "type_seen" || op?.code === "default_font"))
      resolver.seenRefs = await deps.inspire.savedFingerprints(document.id, { labeled: true }).catch(() => []);
    if (!list.some((op) => op?.code === "type_seen")) return resolver;
    const lines = (await agentState.read(document.id).catch(() => null))?.brief?.style?.lines ?? [];
    resolver.references = [...lines.map((line) => line?.ref).filter((ref) => typeof ref === "string"), ...(await savedIds(document.id))];
    return resolver;
  }

  // A final render waits for the video's open stops (stops.mjs openStops, direction plan B2c),
  // on every path: render, project exports, the dashboard's own render keys and the older
  // export-batches route. A waiting stop that no longer stands is closed first (liveStop).
  // Answers { message, next, stops } or null; drafts are never refused.
  async function finalStopsOpen(record) {
    await liveStop(record);
    await settleBoardNow(record);
    const open = openStops(await agentState.read(record.document.id), await videoFactsFor(record.document), stopRulesNow());
    return open.length ? finalRefusal(open, { byYou: byYou() }) : null;
  }

  async function refuseFinalWhileStopsOpen(record) {
    const refused = await finalStopsOpen(record);
    if (!refused) return;
    const first = refused.stops[0];
    const state = first?.status === "waiting" ? await agentState.read(record.document.id) : null;
    const round = state ? waitingStop(state) : null;
    const nextCall = round ? nextOf("notes", { action: "answer", id: round.id, rev: round.rev, words: "<their reply, word for word>", read_as: "approve" }) : nextOf("notes", { action: "checkpoint", id: first.kind });
    throw Object.assign(new AgentError("stops_open", refused.message, { stops: refused.stops, next: refused.next }), { nextCall });
  }

  // For the export-batches route (index.mjs): the refusal's words, or null.
  async function finalRefused(projectId) {
    const known = await store.getProject(String(projectId)).catch(() => null);
    const refused = known && !known.trashedAt ? await finalStopsOpen(known) : null;
    return refused ? `${refused.message} ${refused.next}` : null;
  }

  // ---- the approved storyboard (board.mjs) --------------------------------------------------
  // After a save (an edit, revert or restore) that changed the board, left it no longer covering
  // the video or the music (a longer video, a moved music layer), or changed the music layer's
  // file (boardPrint): the board is compared with the approved copy, which lapses the approval
  // or logs the small changes. Returns the answer's `board` field, or null when nothing changed
  // or no approval stands.
  async function settleBoardAfter(projectId, before, updated) {
    const facts = { ...boardFacts(updated.document), rev: updated.revision, now: now() };
    if (boardPrint(before) === boardPrint(updated.document)) return null;
    return agentState.update(projectId, (draft) => boardAnswer(settleBoard(draft, facts), updated.document));
  }

  // Before status reads the stops: a board changed some other way (the dashboard's undo) is
  // compared too. Only an approval that still stands, lapsed by a gap alone, or past a later
  // stop's answer (laterAnswer: its lapse ends) is checked, so status writes nothing else.
  async function settleBoardNow(record) {
    const projectId = record.document.id;
    const state = await agentState.read(projectId);
    const approval = activeApproval(state);
    if (!approval || (approval.lapsed && !approval.lapsed.gap && !laterAnswer(state, approval))) return;
    const facts = { ...boardFacts(record.document), rev: record.revision, now: now() };
    await agentState.update(projectId, (draft) => { settleBoard(draft, facts); });
  }

  // The edit answer's board field: the approval this change lapsed, or the revision lines it logged.
  function boardAnswer(settled, document) {
    if (!settled) return null;
    const rev = document.board?.rev ?? null;
    const approval = settled.approval.stop;
    const few = (lines) => (lines.length > 8 ? [...lines.slice(0, 8), `… and ${lines.length - 8} more`] : lines);
    if (settled.lapsed) return { rev, approval, lapsed: few(settled.lapsed),
      next: `${approval} approved the board as it was; ${settled.earlier ? "that approval has lapsed" : "this change lapses that approval"}: ask again (notes checkpoint {id:"board"}); kino lists only the changed shots.` };
    if (settled.stands) return { rev, approval, revisions: few(settled.revisions), next: `the board covers the ${settled.approval.copy.music === "none" ? "video" : "music"} again within kino's tolerances: ${approval} stands; no need to ask again.` };
    return { rev, approval, revisions: few(settled.revisions) };
  }

  // The waiting board round after a revised board saved (stops.mjs reviseWaitingBoard): its ask
  // written again from the new board, with the facts a board checkpoint uses. The waiting answer.
  async function reviseBoardStop(projectId, saved) {
    const document = saved.document;
    const video = { ...(await directionFacts(document)), waivers: await ctx.waiversInUse(document) };
    const talking = videoScene(document);
    if (talking) video.clipLines = (await ctx.sceneLines(talking, document, await ctx.syncCodes(projectId, document))).map(({ layer, text, from, heard }) => ({ layer, text, from, heard }));
    const facts = boardFacts(document);
    const soundFiles = await ctx.soundFilesFor(document);
    // The style frame of the new board (the old one may show a shot that changed or left).
    const styled = await styleFrameFor(projectId, document);
    const steady = { at: steadyNow(), boot: bootedAt };
    const answer = await agentState.update(projectId, (draft) => {
      const revised = reviseWaitingBoard(draft, { facts, rev: saved.revision, work: workPrint(document), now: now(), soundFiles, soundSearch: ctx.soundSearchOn(), video, styleFrame: styled?.facts ?? null });
      // The person reads the new ask: an answer under 5 s after it is too fast again.
      if (revised) waitingStop(draft).steady = steady;
      return revised;
    });
    if (!answer?.data?.styleFrame || !styled) return answer;
    return { ...answer, styleFile: await look.save(projectId, "style", styled.png), stylePng: styled.png };
  }

  // Closes this project's waiting stop when it no longer stands (liveStop), after your write or a
  // change to your stop settings. Returns the new stops summary when it closed one, else null.
  async function settleStopUnlocked(projectId) {
    if (!waitingStop(await agentState.read(projectId))) return null;
    const known = await store.getProject(projectId).catch(() => null);
    if (!known || known.trashedAt || await liveStop(known)) return null;
    return stopsSummary(await agentState.read(projectId));
  }

  function settleStop(projectId) {
    return ctx.oneAtATime(projectId, () => settleStopUnlocked(projectId));
  }

  // The person answers a waiting stop on the dashboard, or reopens an answer (POST
  // /api/dashboard/stops, stops.mjs dashboardAnswerStep and reopenStep). These are not agent
  // calls: no turn, no call event; the agent hears them in its inbox. They run after the agent's
  // saves on this project (oneAtATime), on the project as it is then, and answer the dashboard's
  // stops summary or throw the StopError. A refusal still keeps what settling the waiting stop
  // changed (it lapsed because the work moved on), as notesStop does.
  async function answerStop(projectId, input = {}) {
    return ctx.oneAtATime(projectId, async () => {
      const steady = steadyNow();
      const record = await store.getProject(projectId);
      // board: an approved storyboard freezes the board it showed (stops.mjs, board.mjs).
      const step = { input, video: await videoFactsFor(record.document), rules: stopRulesNow(), rev: record.revision, work: workPrint(record.document), now: now(), board: boardFacts(record.document) };
      return dashboardStopUpdate(projectId, (draft) => {
        const asked = roundOf(draft, input.id)?.steady;
        return dashboardAnswerStep(draft, { ...step, waited: asked && sameBoot(asked.boot) ? steady - asked.at : null });
      });
    });
  }

  function reopenStop(projectId, input = {}) {
    return ctx.oneAtATime(projectId, () => dashboardStopUpdate(projectId, (draft) => reopenStep(draft, { input, now: now() })));
  }

  // One page of the storyboard as the agent's look {mode:"board", page} draws it (board-look.mjs),
  // for the dashboard's stop card (GET /api/dashboard/board): the board of revision `rev` (the one
  // the stop showed), or of the newest. Returns { png, pages } or throws AgentError (not_found,
  // bad_input). Not an agent call: no turn, no call event, nothing saved.
  async function boardPage(projectId, { rev = null, page = 1 } = {}) {
    const record = await store.getProject(projectId);
    if (!record) throw new AgentError("not_found", "This project could not be found.");
    const document = rev === null || rev === record.revision ? record.document : await store.getProjectRevision(projectId, rev);
    if (!document) throw new AgentError("not_found", `rev ${rev} is no longer kept.`);
    try {
      const { image, extra } = await boardLook({ page }, { document, look, fontsFor: ctx.fontsFor, mediaRecord: ctx.mediaRecord, soundFiles: await ctx.soundFilesFor(document), soundSearch: ctx.soundSearchOn() });
      return { png: image.png, pages: extra.pages };
    } catch (error) {
      if (error instanceof BoardLookError) throw new AgentError(error.code, error.message);
      throw error;
    }
  }

  // The storyboard a board stop showed, as data for the dashboard's board screen (GET
  // /api/dashboard/board-data, board-data.mjs): by `stop` (its C id: the board of the revision
  // it showed), by `rev` (the newest board stop asked at it, or none), or else the newest board
  // stop, or the board now when none was asked. Returns the data or throws AgentError
  // (not_found). Not an agent call: no turn, no call event, nothing saved.
  async function boardData(projectId, { stop = null, rev = null } = {}) {
    const record = await store.getProject(projectId);
    if (!record) throw new AgentError("not_found", "This project could not be found.");
    const state = await agentState.read(projectId);
    const boards = (state.stops ?? []).filter((entry) => entry.kind === "board");
    let round = null;
    if (stop !== null) {
      round = boards.find((entry) => entry.id.toLowerCase() === String(stop).trim().toLowerCase()) ?? null;
      if (!round) throw new AgentError("not_found", `${String(stop).trim()} is not a storyboard stop of this project.`);
    } else if (rev !== null) round = boards.findLast((entry) => entry.rev === rev) ?? null;
    else round = boards.at(-1) ?? null;
    const shownRev = round?.rev ?? rev ?? record.revision;
    const document = shownRev === record.revision ? record.document : await store.getProjectRevision(projectId, shownRev);
    if (!document) throw new AgentError("not_found", `rev ${shownRev} is no longer kept.`);
    const records = new Map();
    // Each shot's file and its options' files (an option may use another clip).
    const sources = (document.board?.shots ?? []).flatMap((shot) => [shot.media, ...(shot.alts ?? []).map((alt) => alt.media)]);
    for (const src of sources) if (typeof src === "string" && src !== "none" && !records.has(src)) records.set(src, await ctx.mediaRecord(src));
    const data = boardScreenData(document, { state, round, rev: shownRev, project: projectId, records, soundFiles: await ctx.soundFilesFor(document), soundSearch: ctx.soundSearchOn() });
    if (!data) throw new AgentError("not_found", `No storyboard in rev ${shownRev}.`);
    return data;
  }

  // One shot of the board of revision `rev` as a picture, for the board screen (GET
  // /api/dashboard/board-shot, board-look.mjs boardShotImage): { png } or AgentError
  // (not_found, bad_input). Not an agent call.
  async function boardShot(projectId, { rev, shot, part, width }) {
    const record = await store.getProject(projectId);
    if (!record) throw new AgentError("not_found", "This project could not be found.");
    const document = rev === record.revision ? record.document : await store.getProjectRevision(projectId, rev);
    if (!document) throw new AgentError("not_found", `rev ${rev} is no longer kept.`);
    try {
      // part "style": the style frame the board ask of this revision carried (board-look.mjs styleFrameImage).
      if (part === "style") {
        if (!SHOT_WIDTHS.includes(width)) throw new BoardLookError("bad_input", `w is ${SHOT_WIDTHS.slice(0, -1).join(", ")} or ${SHOT_WIDTHS.at(-1)}.`);
        const facts = ((await agentState.read(projectId)).stops ?? []).findLast((round) => round.kind === "board" && round.rev === rev && round.styleFrame)?.styleFrame;
        if (!facts) throw new BoardLookError("not_found", `The board ask at rev ${rev} carried no style frame.`);
        return await styleFrameImage(facts, { document, look, fontsFor: ctx.fontsFor, mediaRecord: ctx.mediaRecord, width });
      }
      return await boardShotImage({ shot, part, width }, { document, rev, look, fontsFor: ctx.fontsFor, mediaRecord: ctx.mediaRecord });
    }
    catch (error) {
      if (error instanceof BoardLookError) throw new AgentError(error.code, error.message);
      throw error;
    }
  }

  // Runs a dashboard stop step in one saved update. Its StopError is thrown after the save, so
  // what the step changed before it stays.
  async function dashboardStopUpdate(projectId, step) {
    const { stops, refused } = await agentState.update(projectId, (draft) => {
      try { return { stops: step(draft) }; } catch (error) {
        if (error instanceof StopError) return { refused: error };
        throw error;
      }
    });
    ctx.wakeStopWaiters(projectId);
    if (refused) throw refused;
    return stops;
  }

  // A write that reached its save after a stop was asked (saveDocument): call() answers it as a
  // write refused while the stop waits.
  class StopWaits extends Error {
    constructor(waiting) {
      super(waitingData(waiting.round).next);
      this.waiting = waiting;
    }
  }

  // While a board round waits, an edit of board ops only (no dry run) is a revised storyboard: it
  // saves, and the round shows it (saveDocument, reviseBoardStop). Every other write stays held.
  // A refused board resent with edit {retry, fix} counts too (its ops are the refused edit's).
  function revisesBoard(verb, input, { projectId, round } = {}) {
    if (verb !== "edit" || round?.kind !== "board" || input.dry_run === true) return false;
    let ops;
    try { ops = ctx.editOperations(input, projectId); } catch { return false; }
    const list = Array.isArray(ops) ? ops : [ops];
    return list.length > 0 && list.every((op) => (op?.op ?? op?.type) === "board");
  }

  // The edit's receipt with the refreshed ask of the waiting board round: stop {status, id, rev,
  // ask, board, next}, and the round's answer call as the next call (send the new ask, end the turn).
  // The new board's style frame goes with it as one image, as the checkpoint's ask carries it.
  function withRevisedAsk(reply, waited, input = {}) {
    const stop = { ...waited.data, revised: true, ...(waited.styleFile ? { image: waited.styleFile } : {}) };
    const images = waited.styleFile ? [...(reply.images ?? []), { path: waited.styleFile, mime: "image/png", data: input.inline === false ? undefined : waited.stylePng.toString("base64") }] : null;
    // A receipt's text is its data (call() writes it); any other reply carries the ask as text.
    const text = reply.receipt ? reply.text : `${reply.text}\n${waited.text}${waited.styleFile ? `\nimage ${waited.styleFile}` : ""}`;
    return { ...reply, text, data: { ...(reply.data ?? {}), stop }, nextCall: waited.nextCall, ...(images ? { images } : {}) };
  }

  // A refused write while a stop waits: nothing changes, and the call counts in the turn.
  function waitingReply({ projectId, round }) {
    const data = waitingData(round);
    return ctx.done(projectId, { text: compact(data), data });
  }

  // notes {action:"checkpoint", id:<kind>} asks a stop; notes {action:"answer", id, rev, words,
  // read_as} records the person's chat reply to one (stops.mjs). The agent does both: the person
  // answers in the chat or on the dashboard's stop card (answerStop). An approval (Q…) the person
  // answers in the chat is recorded the same way (answerApproval). Each stop is decided inside
  // the queued update that counts the call in the
  // turn, so two agents asking at once get one round, and after the agent saves still running on
  // this project (oneAtATime), on the project as it is then. A refusal keeps what the step changed
  // before it (a stop that lapsed because the project moved on), so the agent's writes work again.
  // notes {action:"answer", id:"Q1", words, read_as} with an approval's id: the person said yes
  // or no in the chat, so it counts as their answer on the dashboard (an allowed render starts).
  // Their words are kept with it, for the dashboard and history.
  async function answerApproval(projectId, approval, input) {
    const words = String(input.words ?? "").trim();
    if (!words) throw new AgentError("bad_input", `answer needs words: what the person said about ${approval.id}, word for word.`);
    const read = String(input.read_as ?? "").trim().toLowerCase();
    const decision = ["approve", "approve with notes", "allow", "yes"].includes(read) ? "allow" : ["deny", "redo", "no"].includes(read) ? "deny" : null;
    if (!decision) throw new AgentError("bad_input", `read_as for ${approval.id} is approve or deny: what the person's words mean.`);
    if (approval.projectId && approval.projectId !== projectId)
      throw new AgentError("bad_input", `${approval.id} is for project ${approval.projectId}, not ${projectId}.`);
    if (!deps.approvals?.answer) throw new AgentError("not_available", "This kino answers approvals in the app only.");
    let answered;
    try { answered = await deps.approvals.answer(approval.id, { decision, words, via: "chat", note: read === "approve with notes" ? words : "" }); }
    catch (error) { throw new AgentError(error.status === 409 ? "answered" : "bad_input", error.message); }
    const job = answered.result?.job;
    const what = answered.status === "allowed" ? `${answered.id} allowed in the chat: ${answered.result?.text ?? answered.summary}` : `${answered.id} denied in the chat: ${answered.summary}`;
    const next = answered.status !== "allowed" ? "Do not send it again; ask the person what they want instead."
      : job ? `render {action:"wait", job:"${job}"} returns the file.` : "Go on.";
    return ctx.done(projectId, { text: `${what}\nnext: ${next}`, data: { approval: answered.id, status: answered.status, ...(job ? { job } : {}), next } });
  }

  async function notesStop(projectId, input, meta) {
    const checkpoint = input.action === "checkpoint";
    if (meta.by === "you")
      throw new AgentError("bad_input", checkpoint ? "Stops are asked by the agent; the person answers them." : "The person answers a stop on the dashboard (B2b) or in the chat, where you record it.");
    if (!checkpoint) {
      const id = String(input.id ?? "").trim();
      if (!id) throw new AgentError("bad_input", "answer needs id: the stop the person answered (C1, from its waiting_for_you answer).");
      const approval = /^Q\d+$/i.test(id) ? await deps.approvals?.get?.(id.toUpperCase()) : null;
      if (approval) return answerApproval(projectId, approval, input);
    }
    const reply = await stopTurn(projectId, input, meta, checkpoint);
    if (!reply.shapeFollow) return reply;
    // The person's answer settled the shape: kino gives the scene that shape itself, in one revision
    // (after the stop line ends, since the edit saves through it), then says what is left.
    const { shapeFollow, ...answer } = reply;
    const line = await followShape(projectId, shapeFollow.shape).catch((error) => `shape: kino could not change the scene (${String(error?.message ?? error).split("\n")[0].slice(0, 160)}); next: the check's shape_guess fix.`);
    const record = await store.getProject(projectId);
    const gates = answer.data?.passed && ctx.hasLayers(record.document) && !openStops(await agentState.read(projectId), await directionFacts(record.document), stopRulesNow()).length
      ? await ctx.finalGates(record).then(ctx.toFinalLine, () => "") : "";
    return { ...answer, text: [answer.text, line, gates].filter(Boolean).join("\n") };
  }

  // The FIFO part of notesStop: a checkpoint or answer recorded under the project's stop line.
  async function stopTurn(projectId, input, meta, checkpoint) {
    try { return await stopTurnLine(projectId, input, meta, checkpoint); } finally { ctx.wakeStopWaiters(projectId); }
  }

  async function stopTurnLine(projectId, input, meta, checkpoint) {
    return ctx.oneAtATime(projectId, async () => {
      const steady = steadyNow();
      const record = await store.getProject(projectId);
      // The document's waivers in use go in the facts so a stop's ask says how many findings were waived.
      const video = { ...(await directionFacts(record.document)), waivers: checkpoint ? await ctx.waiversInUse(record.document) : record.document.checkWaivers ?? [], ...(checkpoint && input.id === "sound" ? { credits: await ctx.soundCredits(record.document), music: await ctx.musicIn(record.document), effectsLine: await ctx.effectsLineOf(record.document) } : { credits: [] }) };
      const rules = stopRulesNow();
      const board = boardFacts(record.document);
      // Each shot's file name: move_needed offers a screen recording UI moves (engine/movePicks.js).
      if (checkpoint && board.board) board.mediaNames = await ctx.shotFileNames(board.board);
      // The lines the video's clips say, from saved transcripts, for the board ask's one "none is heard" line (board-text.mjs unheardLinesLine).
      if (checkpoint && String(input.id ?? "").trim().toLowerCase() === "board") {
        const talking = videoScene(record.document);
        if (talking) video.clipLines = (await ctx.sceneLines(talking, record.document, await ctx.syncCodes(projectId, record.document))).map(({ layer, text, from, heard }) => ({ layer, text, from, heard }));
      }
      const soundFiles = checkpoint ? await ctx.soundFilesFor(record.document) : false;
      const critique = checkpoint && String(input.id ?? "").trim().toLowerCase() === "critique" ? await ctx.critiqueToAsk(record) : null;
      const step = { rev: record.revision, work: workPrint(record.document), now: now(), client: meta.client ?? null, board };
      // A storyboard ask carries one style frame of the picked type direction (null: no footage, no picked type).
      const styled = checkpoint && String(input.id ?? "").trim().toLowerCase() === "board" ? await styleFrameFor(projectId, record.document) : null;
      let answer, refused;
      const finished = await ctx.done(projectId, {}, { change(draft) {
        try {
          // The approved storyboard is compared with the board now before the stops decide.
          settleBoard(draft, { ...board, rev: step.rev, now: step.now });
          if (checkpoint) {
            // The crops the check of this revision counted (draft.checked.cropLine), shown in the ask.
            if (draft.checked?.rev === step.rev && draft.checked.cropLine) video.cropLine = draft.checked.cropLine;
            // What the person's ask points to (the origin word) and which shot shows it: the video
            // scene's line from the check of this revision, which knows own footage and waivers.
            if (draft.checked?.rev === step.rev && draft.checked.askLine) video.askLine = draft.checked.askLine;
            answer = checkpointStep(draft, { ...step, kind: input.id, video, rules, all: input.all === true, words: input.words, soundFiles, soundSearch: ctx.soundSearchOn(), songSearch: ctx.songSearchOn(), fresh: input.fresh, critique, styleFrame: styled?.facts ?? null });
            const asked = answer.data.status === "waiting_for_you" ? roundOf(draft, answer.data.id) : null;
            if (asked && !asked.steady) asked.steady = { at: steady, boot: bootedAt };
            // Which agent asked it, for the dashboard (live.mjs); older rounds, and rounds asked by
            // an agent without a session (matched by its client), have no agentId.
            if (asked && knownAgent(meta.live?.agent) && !meta.live.replay && !asked.agentId) {
              asked.agentId = meta.live.agent.id;
              asked.agentBoot = deps.live.boot ?? null;
            }
          } else {
            const asked = roundOf(draft, input.id)?.steady;
            // Text the person turned down in this reply joins the never list (rejected_text gates
            // it); checked on a scratch brief first so a bad list refuses the whole answer.
            if (input.rejected != null) {
              try { addRejected({}, input.rejected); } catch (error) { throw new StopError("bad_input", error.message); }
            }
            answer = answerStep(draft, { ...step, input, video, rules, waited: asked && sameBoot(asked.boot) ? steady - asked.at : null });
            // The never list keeps the newest 12: say which older texts left it.
            const dropped = input.rejected != null ? addRejected(draft, input.rejected) : [];
            if (dropped.length && answer?.data) answer.data.rejectedDropped = `style.rejected keeps the newest 12; dropped: ${dropped.map((text) => `"${text}"`).join(", ")}`;
          }
        } catch (error) {
          if (!(error instanceof StopError)) throw error;
          refused = new AgentError(error.code, error.message, error.details);
        }
      } });
      // The last stop answered on a built video: every gate left before the final render, at once.
      if (!checkpoint && !refused && answer?.data?.passed && !answer.shapeFollow && ctx.hasLayers(record.document)) {
        const after = await agentState.read(projectId);
        const line = openStops(after, video, rules).length ? "" : await ctx.finalGates(await store.getProject(projectId)).then(ctx.toFinalLine, () => "");
        if (line) answer = { ...answer, text: `${answer.text}\n${line}` };
      }
      // The style frame goes with the ask as one image (saved beside the look images).
      if (styled && !refused && answer?.data?.status === "waiting_for_you" && answer.data.styleFrame) {
        const file = await look.save(projectId, "style", styled.png);
        answer = { ...answer, text: `${answer.text}\nimage ${file}`, images: [{ path: file, mime: "image/png", data: input.inline === false ? undefined : styled.png.toString("base64") }] };
      }
      return { ...finished, ...(refused ? errorReply(refused) : answer) };
    });
  }

  /**
   * The scene takes `named` (a shape the person named) or, with null, the shape most of its footage
   * has (shape.js majorityShape), plus frame_shot on every footage layer, as one edit. Returns the
   * receipt line, or "" when the scene already has that shape.
   */
  async function followShape(projectId, named) {
    const record = await store.getProject(projectId);
    const scene = videoScene(record.document);
    if (!scene) return "";
    const footage = majorityShape(await footageSizesOf(record.document));
    const target = named ?? footage?.shape;
    if (!target || shapeOf(scene.width, scene.height) === target) return "";
    // Back to the shape kino moved away from at the import: its own size again.
    const before = (await agentState.read(projectId)).shapeFollowed?.from;
    const size = !named || named === footage?.shape ? sizeLikeFootage(scene, footage.example)
      : before && shapeOf(before[0], before[1]) === named ? { width: before[0], height: before[1] } : sizeOfShape(scene, named);
    const codes = await ctx.syncCodes(projectId, record.document);
    // Layers by id or code: two clips may share a name, and frame_shot must reach each one.
    const refOf = (layer) => refName(layer.id, codes);
    const ops = followOps(scene, size, record.document.scenes.length > 1 ? { sceneId: refName(scene.id, codes), refOf } : { refOf });
    const receipt = await ctx.edit({ project: projectId, ops });
    const name = refName(scene.id, codes);
    const shots = ops[1]?.layers.length ?? 0;
    const what = `${name} ${aspectLabel(size.width, size.height)} (${size.width}x${size.height})${named ? "" : " like the footage"}`;
    // A board saved before (footage arrived after it, or the person named a shape at a stop): its crops take the new shape too.
    const board = await reframeBoardTo(projectId, size).catch(() => "");
    return `shape: ${named ? `they named ${named}: kino made` : "no shape named: kino made"} ${what}${shots ? ` and re-framed ${shots} shot${shots === 1 ? "" : "s"} (frame_shot)` : ""}, rev ${receipt.data?.rev ?? "?"}. Undo: history.${board ? `\n${board}` : ""}`;
  }

  /**
   * After kino gave the scene `size` (followShape): each board crop becomes the widest window of
   * the new shape around its old center, kept inside its file (engine/board.js reframeBoard), in
   * one save. An approved board keeps its approval: its copy takes the same crops and the change
   * is logged as one revision line (board.mjs reframeApproved). Returns the answer's line, or "".
   */
  async function reframeBoardTo(projectId, size) {
    const record = await store.getProject(projectId);
    const board = record.document.board;
    if (!board?.shots?.length) return "";
    const media = (await deps.listMedia?.().catch(() => [])) ?? [];
    const files = new Map(media.map((item) => [item.src ?? `/api/media/${item.id}`, item]));
    const sizeOf = (src) => { const item = files.get(src); return item?.width > 0 && item?.height > 0 ? { width: item.width, height: item.height } : null; };
    const frame = { width: size.width, height: size.height };
    const done = reframeBoard(board, frame, sizeOf);
    if (!done) return "";
    const after = parseDocument({ ...structuredClone(record.document), board: { ...done.board, rev: board.rev + 1 } });
    const saved = await ctx.saveDocument(projectId, record.document, after, record.revision, { actor: "agent", resultMetadata: { changes: documentChanges(record.document, after) } });
    const label = aspectLabel(size.width, size.height);
    const facts = { ...boardFacts(saved.document), rev: saved.revision, now: now() };
    const logged = await agentState.update(projectId, (draft) => {
      const line = reframeApproved(draft, { frame, sizeOf, label, rev: saved.revision, now: facts.now });
      settleBoard(draft, facts);
      return line;
    });
    return `board: ${plural(done.shots.length, "shot")} (${done.shots.join(", ")}) re-framed to ${label}, each the widest window around its old crop's center (board r${board.rev + 1}, rev ${saved.revision})${logged ? "; the approval stands, logged as a revision" : ""}. look {mode:"board"} shows it.`;
  }

  /**
   * An edit with a board op, while the scene's shape is a guess (plays_on is not the person's
   * words naming a shape) and most of the footage has another shape: the scene takes the
   * footage's shape first (followShape: update_scene plus frame_shot on every footage layer), so
   * the person never approves a storyboard kino then reshapes, and the board's crops are checked
   * against the frame the video plays in. This also reaches clips the person imported themselves
   * (shapeAtImport sees only found clips). Returns { from, to, line } (the revisions before and
   * after, and the line the edit's answer carries), { line } alone when the reshape was refused,
   * or null when nothing needed to change.
   */
  async function shapeBeforeBoard(input) {
    if (input?.dry_run === true) return null;
    // Most edits hold no board op: they skip the project read (a retry's ops are known only by project).
    const sent = Array.isArray(input?.ops) ? input.ops : [input?.ops];
    if (input?.retry === undefined && !sent.some((op) => (op?.op ?? op?.type) === "board")) return null;
    const record = await ctx.projectFor(input);
    const projectId = record.document.id;
    let ops;
    try { ops = ctx.editOperations(input, projectId); } catch { return null; }
    if (!(Array.isArray(ops) ? ops : [ops]).some((op) => (op?.op ?? op?.type) === "board")) return null;
    const state = await agentState.read(projectId);
    const plays = state.brief?.fields?.plays_on;
    if (plays?.by === "you" && (plays.named === undefined ? namedShape(plays.quote) : plays.named)) return null;
    const scene = videoScene(record.document);
    const footage = scene ? majorityShape(await footageSizesOf(record.document)) : null;
    if (!footage || footage.shape === shapeOf(scene.width, scene.height)) return null;
    let followed;
    try { followed = await followShape(projectId, null); } catch (error) {
      // Said, not skipped: the board is then checked against the guess, so the agent fixes the shape before the person sees it.
      const reason = String(error?.message ?? error).split("\n")[0].slice(0, 160);
      return { line: `shape: kino could not make the scene ${aspectLabel(footage.example.width, footage.example.height)} like your footage before the storyboard (${reason}); the board was checked against the guessed ${aspectLabel(scene.width, scene.height)}. Fix the shape first (check: shape_guess), or save the person's words naming a shape as plays_on.` };
    }
    if (!followed) return null;
    const after = await store.getProject(projectId);
    const framed = videoScene(after.document);
    // The board stop then says the shape is the footage's and asks once (brief.mjs shapeAsk).
    if (!state.shapeFollowed)
      await agentState.update(projectId, (draft) => { draft.shapeFollowed = { from: [scene.width, scene.height], to: [framed.width, framed.height], at: new Date(now()).toISOString() }; });
    const name = refName(scene.id, await ctx.syncCodes(projectId, after.document));
    return { from: record.revision, to: after.revision,
      line: `shape: ${name} is now ${aspectLabel(framed.width, framed.height)} (${framed.width}x${framed.height}) like your footage (${footage.count} of ${footage.of}), before the storyboard is saved: its crops are checked against this frame. The person can name another shape or a place at the storyboard stop (kino then gives the scene that shape and re-frames the board); only their words naming ${aspectLabel(scene.width, scene.height)} as plays_on keep it (an undo alone is redone at the next board edit).` };
  }

  /**
   * The first footage of a video whose scene has no video layer yet: unless the person named the
   * scene's shape (plays_on by "you"), the scene takes the shape most of the project's clips have,
   * once, and the import's receipt says so. "" when nothing changed.
   */
  async function shapeAtImport(projectId) {
    const record = await store.getProject(projectId);
    const scene = videoScene(record.document);
    // Only before the build: text or graphics laid out for the old frame are not moved under the agent.
    if (!scene || scene.layers.some((layer) => layer.type === "video") || !notBuilt(record.document)) return "";
    const state = await agentState.read(projectId);
    if (state.shapeFollowed) return "";
    const plays = state.brief?.fields?.plays_on;
    if (plays?.by === "you" && (plays.named === undefined ? namedShape(plays.quote) : plays.named)) return "";
    const footage = majorityShape(await footageSizesOf(record.document));
    const own = shapeOf(scene.width, scene.height);
    if (!footage || footage.shape === own) return "";
    const size = sizeLikeFootage(scene, footage.example);
    const codes = await ctx.syncCodes(projectId, record.document);
    const name = refName(scene.id, codes);
    await ctx.edit({ project: projectId, ops: followOps(scene, size, record.document.scenes.length > 1 ? { sceneId: name } : {}) });
    await agentState.update(projectId, (draft) => { draft.shapeFollowed = { from: [scene.width, scene.height], to: [size.width, size.height], at: new Date(now()).toISOString() }; });
    return `shape: ${name} is now ${aspectLabel(size.width, size.height)} (${size.width}x${size.height}) like your footage (${footage.count} of ${footage.of}); it stays ${aspectLabel(scene.width, scene.height)} only if the person names it (the storyboard stop asks).`;
  }

  // The storyboard ask's style frame (board-look.mjs): { facts, png } of the picked type direction
  // (style.type, else the picked treatment's) over the first footage shot, or null: no board, no
  // footage, no picked type, no face or words to show, or the still did not render.
  async function styleFrameFor(projectId, document) {
    if (!document.board?.shots?.length) return null;
    const { brief } = await agentState.read(projectId);
    const type = brief?.style?.type ?? pickedType(brief?.treatments);
    if (!type) return null;
    const records = new Map();
    for (const shot of document.board.shots) if (typeof shot.media === "string" && shot.media !== "none" && !records.has(shot.media)) records.set(shot.media, await ctx.mediaRecord(shot.media));
    const facts = styleFrameFacts({ board: document.board, type, records, fonts: brief?.style?.fonts ?? null, message: brief?.fields?.message?.text ?? null });
    if (!facts) return null;
    try { return { facts, png: (await styleFrameImage(facts, { document, look, fontsFor: ctx.fontsFor, mediaRecord: ctx.mediaRecord })).png }; } catch { return null; }
  }

  // notes {action:"brief"}: with no fields, log or no_playback it reads the brief; otherwise
  // it saves the lines and replies the agent recorded in the chat (brief.mjs). Any other key is
  // refused, so a typo ("field") is never read as a read that saved nothing. The brief comes
  // from the chat only (D9): the dashboard and kino --you may read it, never save it. The save
  // is checked inside the same queued update that counts the call in the turn, so two agents
  // saving at once each see the other's lines, and a refused save keeps nothing. `video`
  // (videoFacts) lets the next step follow the video's length and layers.
  async function notesBrief(projectId, input, meta, video, document) {
    const unknown = Object.keys(input).filter((key) => input[key] !== undefined && !BRIEF_KEYS.includes(key));
    if (unknown.length)
      throw new AgentError("bad_input", `brief takes fields, log and no_playback, not ${unknown.join(", ")}; nothing was saved.`, { didYouMean: closest(unknown[0], BRIEF_KEYS.slice(2)) });
    if (input.fields == null && input.log == null && input.no_playback == null) {
      // A settled brief reads back with its deck.
      await ctx.deckFor(projectId, document);
      const state = await agentState.read(projectId);
      return ctx.done(projectId, { text: briefText(state, video), data: briefData(state, video) });
    }
    if (meta.by === "you")
      throw new AgentError("chat_only", "The brief comes from the person's chat with their agent; the dashboard shows it read only. Tell your agent what to change.");
    let answer;
    try {
      const finished = await ctx.done(projectId, {}, { change(draft) {
        // A quote may come from what they said when they answered a stop (notes answer words) or
        // in a note they typed, both recorded by kino in an earlier call (a note an agent adds is not theirs).
        const said = saidElsewhere(draft);
        const changes = briefChanges(draft.brief, input, { said, origin: draft.origin ?? null, subject: isSubjectEdit(draft, video) });
        applyBrief(draft, changes, { now: now(), client: meta.client ?? null });
        answer = { text: savedText(draft, changes, video), data: briefData(draft, video) };
      } });
      // The save waits for the search up to ORIGIN_WAIT_MS; a slower one finishes and stores itself later.
      await Promise.race([findOrigin(projectId), new Promise((resolve) => setTimeout(resolve, ORIGIN_WAIT_MS).unref())]);
      return { ...finished, ...answer };
    } catch (error) {
      if (error instanceof BriefError) throw new AgentError(error.code, error.message, error.details);
      throw error;
    }
  }

  // The brief's about line (who or what the video is about, quoted from the person) was saved or
  // changed: a search of that quote, and of the quote with the words beside it in the person's message
  // (originPhrase), keeps what the subject is known for in state.origin ({query, phrase, words, top}).
  // Nothing else of the person's message is sent. Offline, without
  // yt-dlp or on an error it keeps {query, skipped}; the save and its answer never change.
  // The last try per project (when, and for which quote): after a restart the first save tries again.
  const originTried = new Map();

  async function findOrigin(projectId) {
    try {
      const state = await agentState.read(projectId);
      const about = state.brief?.fields?.about;
      const query = originQuery(about?.quote ?? about?.text);
      if (!query) return;
      const ask = asksOf(state.brief).map((entry) => entry.text);
      // The quote and the words beside it in the person's message (an ask saved later searches again).
      const phrase = originPhrase(about?.quote ?? about?.text, ask);
      if (state.origin?.query === query && (state.origin.phrase ?? "") === phrase) {
        const last = originTried.get(projectId);
        const retry = state.origin.skipped && !(last?.query === query && last.phrase === phrase && now() - last.at < ORIGIN_RETRY_MS);
        if (!retry) return;
      }
      originTried.set(projectId, { query, phrase, at: now() });
      capCache(originTried, 256);
      const origin = deps.inspire ? await deps.inspire.origin(about, { ask }) : { query, skipped: "kino cannot search YouTube here" };
      // Skipped when the line changed while the search ran: the next save searches the new one.
      await agentState.update(projectId, (draft) => {
        const line = draft.brief?.fields?.about;
        if (originQuery(line?.quote ?? line?.text) === query && originPhrase(line?.quote ?? line?.text, asksOf(draft.brief).map((entry) => entry.text)) === phrase) draft.origin = origin;
      });
    } catch { /* the origin is advice: a failure here must not lose the brief save */ }
  }

  return { answerStop, boardData, boardPage, boardShot, directionFacts, finalRefused, findSearchFor, liveStop, notesBrief, notesStop, productPicture, referenceLoudness, refuseFinalWhileStopsOpen, reopenStop, reviseBoardStop, revisesBoard, saidElsewhere, savedIds, settleBoardAfter, settleBoardNow, settleStop, settleStopUnlocked, shapeAtImport, shapeBeforeBoard, songFreeTwin, songNeeded, songTitleFor, stopRulesNow, StopWaits, videoFactsFor, waitingFor, waitingReply, waiverReferences, withRevisedAsk };
}
