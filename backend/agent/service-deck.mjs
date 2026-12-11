// Deck dealing, exposure/made matching, lift/deblock helpers, footage finishing, and notes deck.
import { readFile } from "node:fs/promises";
import path from "node:path";
import { scanIdOf } from "../footage-finder/actions.mjs";
import { parseDocument } from "../../engine/model.js";
import { projectFps } from "../../engine/frameRate.js";
import { assignCodes, createResolver } from "./refs.mjs";
import { filePalette, savedSize, shotDetail, shotPalette } from "./shot-color.mjs";
import { translateAll } from "./translate.mjs";
import { refName, sec } from "./describe.mjs";
import { isSettled, pickOpen, TREATMENTS_WAIVER, videoFacts } from "./brief.mjs";
import { applySwap, dealDue, deckData, deckInputs, deckRequest, deckText, loadMoves, mediaKeys, newDeal, RECENT_PROJECTS, swapProblem } from "./deck.mjs";
import { madeNamesIn } from "../../engine/deck.js";
import { mainScene } from "../../engine/board.js";
import { checkReport } from "./checks.mjs";
import { videoScene } from "./quality.mjs";
import { PLAIN_TAGS } from "../../engine/techniques.js";
import { styleContext } from "../../engine/styleSpec.js";
import { isMusicLayer } from "../../engine/quality/rules/sound.js";
import { renderSceneFrames } from "../export.mjs";
import { mediaFrameState } from "../../engine/playback.js";
import { isRemapped } from "../../engine/mediaTime.js";
import { matchReferences } from "./exposure-match.mjs";
import { deckTechniques, labelTechniques, placeMade } from "./made-match.mjs";
import { liftDark } from "./lift-dark.mjs";
import { deblockUpscaled } from "./upscale-blocks.mjs";
import { AgentError } from "./service-help.mjs";

export function createServiceDeck(ctx) {
  const { agentState, deps, now, peopleCache, store } = ctx;
  // ---- the deck (engine/deck.js, deck.mjs) ----------------------------------------------------
  // What a whole-video check found the video uses, kept with the deck: later projects' deals
  // steer away from it (novelty).
  async function recordDeckUse(projectId, techniques = {}) {
    const used = Object.keys(techniques).filter((tag) => techniques[tag] > 0 && !PLAIN_TAGS.includes(tag)).sort();
    const state = await agentState.read(projectId);
    if (!state.deck || JSON.stringify(state.deck.used ?? []) === JSON.stringify(used)) return;
    await agentState.update(projectId, (draft) => { if (draft.deck) draft.deck.used = used; });
  }

  // The project's deck, dealt (or dealt again) when it is due: once the brief is settled and the
  // treatment is picked (or the treatments are waived or skipped for a short video), or when
  // notes {action:"deck"} asks (`deal`). While the treatments or their pick are open there is no
  // deck, not even one saved before, so the 5 ideas are not the dealt cards. A project with no
  // settled brief (a change to an old video) has none. Returns { deck, basis } or null.
  async function deckFor(projectId, document, { deal = false, reroll = false } = {}) {
    const state = await agentState.read(projectId);
    if (!deal && !reroll && !state.deck && !isSettled(state.brief)) return null;
    const treatmentsWaived = (document.checkWaivers ?? []).some((waiver) => waiver.code === TREATMENTS_WAIVER && waiver.target === "*");
    if (!deal && !reroll && pickOpen(state.brief, { seconds: videoFacts(document).seconds, treatmentsWaived })) return null;
    const inputs = await deckInputs(state, document, await deckEvidence(document));
    const picked = pickedDeck(document);
    const adopt = picked && (picked.seed !== state.deck?.seed || picked.reroll !== state.deck?.reroll);
    // Labels or footage facts that arrive after the deal deal again by themselves while no card is used.
    const holds = document.scenes.flatMap((scene) => madeNamesIn(scene));
    // The deck variant the person picked stays, also one saved before lockedBy existed (locked:true).
    const chosen = Boolean(picked && !adopt && state.deck);
    if (!reroll && !adopt && (chosen || !dealDue(state.deck, inputs.basis, { holds }))) return { deck: state.deck, basis: inputs.basis };
    const recent = await recentDecksOf(projectId);
    let deck;
    await agentState.update(projectId, (draft) => {
      const nextReroll = reroll ? (draft.deck?.reroll ?? 0) + 1 : adopt ? picked.reroll : draft.deck?.reroll ?? 0;
      deck = newDeal({ projectId, reroll: nextReroll, inputs, recent, now: now() });
      // A picked deck variant locks its deal: the person chose it.
      if (adopt && !reroll) deck.lockedBy = "pick";
      draft.deck = deck;
    });
    return { deck, basis: inputs.basis };
  }

  // What the deal reads beyond the document (deck.mjs deckInputs): the footage facts kino saved
  // (files with a face in .people-v1, lines in saved transcripts; never a new decode or whisper)
  // and the project's labeled references. Each part that fails is left out.
  async function deckEvidence(document) {
    const scene = videoScene(document);
    const clips = (scene?.layers ?? []).filter((layer) => layer.type === "video" && layer.src && layer.enabled !== false);
    const srcs = [...new Set(clips.map((layer) => layer.src))];
    // The layer a made card's call names (cardCall slots): one at speed 1 first, as keep_line needs it.
    const layerOf = (src) => { const own = clips.filter((layer) => layer.src === src); return (own.find((layer) => !isRemapped(layer)) ?? own[0])?.name; };
    const slots = {};
    let faceClips = 0;
    let lines = 0;
    for (const src of srcs) {
      try {
        const saved = await peopleCache.saved(ctx.mediaFileOf({ src }));
        if ((saved?.samples ?? []).some((sample) => sample.faces?.length)) { faceClips += 1; slots.clip ??= layerOf(src); }
      } catch { /* not measured: no face counted */ }
      const heard = await ctx.savedLinesOf(src, document, Infinity);
      lines += heard.length;
      if (heard.length && !slots.line) { slots.lineClip = layerOf(src); slots.line = heard[0].text; }
    }
    // Better: a whole line a layer plays at speed 1, so keep_line {line} finds it as sent (probe on
    // run 6: the file's first line was not in the stretch its layer plays, and keep_line refused it).
    const played = scene && lines ? (await ctx.sceneLines(scene, document)).find((line) => !line.slowed && !line.text.endsWith("…")) : null;
    if (played) { slots.lineClip = clips.find((layer) => layer.id === played.layerId)?.name ?? played.layer; slots.line = played.text; }
    // A clip with a box the agent marked is a subject too (engine/deck.js materialOf).
    slots.clip ??= clips.find((layer) => layer.subjectBoxes?.src === layer.src && layer.subjectBoxes.boxes?.length)?.name;
    const song = scene?.layers.find((layer) => !srcs.includes(layer.src) && isMusicLayer(layer, scene));
    if (song) slots.song = song.name;
    for (const key of Object.keys(slots)) if (!slots[key]) delete slots[key];
    const refs = (await deps.inspire?.savedFingerprints?.(document.id, { labeled: true }).catch(() => [])) ?? [];
    return { facts: { faceClips, lines }, refs, slots };
  }

  // The last projects' decks the deal reads (deck.mjs newDeal). A deck dealt before decks saved
  // their media gets its project's media now, so a remake still sees its original as kin.
  async function recentDecksOf(projectId) {
    const recent = (await agentState.recentDecks?.(projectId, RECENT_PROJECTS)) ?? [];
    return Promise.all(recent.map(async (entry) => (entry.media ? entry
      : { ...entry, media: mediaKeys((await Promise.resolve().then(() => store.getProject(entry.projectId)).catch(() => null))?.document) })));
  }

  // The deal of a picked deck variant (variants {vary:"deck"}, pick_variant), or null.
  function pickedDeck(document) {
    return document.scenes.find((scene) => scene.variant?.picked && scene.variant.vary === "deck" && scene.variant.deck)?.variant.deck ?? null;
  }

  // The project's next `count` decks after its current one, for variants {vary:"deck"}.
  async function nextDecks(projectId, document, count) {
    const current = (await deckFor(projectId, document, { deal: true })).deck;
    const state = await agentState.read(projectId);
    const inputs = await deckInputs(state, document, await deckEvidence(document));
    const recent = await recentDecksOf(projectId);
    return Array.from({ length: count }, (_, index) => newDeal({ projectId, reroll: current.reroll + index + 1, inputs, recent, now: now() }));
  }

  // compose {footage}: the deck it cuts with and the brief's picked treatment. Without seed, the
  // project's deck (dealt from the footage when it has none); with seed, that deal (reroll = seed),
  // which becomes the project's deck. The deal is locked: the edit is built from it.
  async function footageDeck(document, { seed, material }) {
    const state = await agentState.read(document.id);
    const treatments = state.brief?.treatments;
    const pick = treatments?.picked ? treatments.list[treatments.picked.index] : null;
    if (seed === undefined && state.deck) return { deck: state.deck, pick };
    const inputs = await deckInputs(state, document);
    const recent = await recentDecksOf(document.id);
    const deck = { ...newDeal({ projectId: document.id, reroll: seed ?? 0, inputs: { ...inputs, material }, recent, now: now() }), lockedBy: "compose" };
    await agentState.update(document.id, (draft) => { draft.deck = deck; });
    return { deck, pick };
  }

  // match_references (the op, compose {footage} and check's auto fix): the saved references'
  // fingerprints, the scene's frames rendered as check renders them, and the grades as ops.
  // made (the op with made:true or a list, never compose's or check's): also the references' made techniques (made-match.mjs).
  async function runMatch(document, { sceneId = null, layerIds = null, remove = false, lower = false, made = false } = {}) {
    const fonts = await ctx.fontsFor(document);
    const refs = deps.inspire?.savedFingerprints ? await deps.inspire.savedFingerprints(document.id).catch(() => []) : [];
    // The document may be an edit in progress (earlier ops applied, nothing saved): its codes are
    // read, never saved, or the animations that edit deleted would lose their codes.
    const state = await agentState.read(document.id).catch(() => null);
    const codes = state ? (() => { try { return assignCodes(state.codes, document); } catch { return null; } })() : null;
    const render = deps.renderFrames ?? renderSceneFrames;
    const exposure = await matchReferences(document, { sceneId, layerIds, remove, lower, refs, fonts, runOps,
      render: (scene, times, { width }) => render(scene, times, { mediaRoot: deps.mediaRoot, fonts, width }),
      name: (id) => (codes ? refName(id, codes) : id) });
    if (made === false) return exposure;
    const labeled = (await deps.inspire?.savedFingerprints?.(document.id, { labeled: true }).catch(() => [])) ?? [];
    // Left out on the op: nothing made is placed; the receipt names what made:true would place.
    if (made === "offer") {
      const seen = labeled.filter((ref) => ref?.seen?.length);
      const scene = sceneId ? exposure.document.scenes.find((entry) => entry.id === sceneId) : mainScene(exposure.document);
      if (!scene) return exposure;
      const names = (seen.length ? labelTechniques(seen) : deckTechniques(state?.deck ?? null, scene)).map((entry) => entry.name);
      if (!names.length) return exposure;
      return { ...exposure, lines: [...exposure.lines, `made: ${seen.length ? "your references' labels name" : "your deck's unused cards are"} ${names.slice(0, 8).join(", ")} (none placed). match_references {made:true} places them on song cues and subject shots with each value printed; made:["${names[0]}"] places your pick.`] };
    }
    // Palettes the placement measures its colors from: the shot under it, else a reference's strip frame nearest the label.
    const layerById = (layerId) => exposure.document.scenes.flatMap((entry) => entry.layers).find((layer) => layer.id === layerId);
    const colorsAt = (layerId, time) => shotPalette(deps.mediaRoot, layerById(layerId), time);
    const refColors = async (refId, at) => {
      const kept = await deps.inspire?.stripsFor?.(refId);
      const near = (kept?.strips ?? []).reduce((best, strip) => (!best || Math.abs(strip.at - at) < Math.abs(best.at - at) ? strip : best), null);
      return near ? filePalette(path.join(kept.folder, near.file)) : null;
    };
    const subjectAt = (layerId, time) => savedSubjectAt(exposure.document, state, layerById(layerId), time);
    const detailAt = (layerId, time) => shotDetail(deps.mediaRoot, layerById(layerId), time);
    const placed = await placeMade(exposure.document, { sceneId, remove, refs: labeled, deck: state?.deck ?? null, names: Array.isArray(made) ? made : null,
      faces: await faceLayers(exposure.document, sceneId), fonts, runOps, colorsAt, refColors, subjectAt, detailAt });
    return { ...exposure, document: placed.document, lines: [...exposure.lines, ...placed.lines], made: placed.placed };
  }

  // Where a video layer's subject is at scene time `time`, from saved scans only (never a new scan):
  // the footage scan's figure of the shot the clip was taken from (by body or mask), else the people
  // scan's largest body, else its largest face, in the sample nearest that moment of the file (within
  // 1 s). {box: [x, y, w, h] fractions of the file's frame, by, source} or null.
  async function savedSubjectAt(document, state, layer, time) {
    if (layer?.type !== "video" || !layer.src) return null;
    let file;
    try { file = ctx.mediaFileOf({ src: layer.src }); } catch { return null; }
    const source = await savedSize(file);
    const footage = ((await deps.listMedia?.().catch(() => [])) ?? []).find((item) => (item.src ?? `/api/media/${item.id}`) === layer.src)?.footage;
    const candidate = footage && deps.footage?.readScan ? (state?.footage?.candidates ?? []).find((entry) => entry.id === footage.candidate) : null;
    const scan = candidate ? await deps.footage.readScan(scanIdOf(candidate)).catch(() => null) : null;
    const figure = scan?.shots?.find((shot) => shot.n === footage.shot)?.figure;
    if (Array.isArray(figure?.box)) return { box: figure.box, by: `the footage scan's figure (by ${figure.by ?? "body"}) of ${candidate.code ?? candidate.id} shot ${footage.shot}`, source };
    const saved = await peopleCache.saved(file).catch(() => null);
    let at = time;
    try { at = mediaFrameState(layer, time).sourceTime ?? time; } catch { /* scene time */ }
    const near = (saved?.samples ?? []).filter((sample) => Math.abs(sample.t - at) <= 1 && (sample.people?.length || sample.faces?.length))
      .sort((a, b) => Math.abs(a.t - at) - Math.abs(b.t - at))[0];
    const largest = (boxes) => boxes.reduce((best, box) => (!best || box[2] * box[3] > best[2] * best[3] ? box : best), null);
    const when = near ? Math.round(near.t * 100) / 100 : null;
    const body = largest((near?.people ?? []).map((entry) => entry.box).filter(Array.isArray));
    if (body) return { box: body, by: `the people scan's body at ${when} s of the file`, source };
    const face = largest(near?.faces ?? []);
    return face ? { box: face, by: `the people scan's face at ${when} s of the file`, source } : null;
  }

  // The video layers whose file has a face kino found (saved people scans only; never a new scan).
  async function faceLayers(document, sceneId) {
    const scene = sceneId ? document.scenes.find((entry) => entry.id === sceneId) : mainScene(document);
    const found = [];
    for (const layer of (scene?.layers ?? []).filter((entry) => entry.type === "video" && entry.src)) {
      try {
        const saved = await peopleCache.saved(ctx.mediaFileOf({ src: layer.src }));
        if ((saved?.samples ?? []).some((sample) => sample.faces?.length)) found.push(layer.id);
      } catch { /* not measured: no face counted */ }
    }
    return found;
  }

  // lift_dark and deblock_upscaled: the scene's frames rendered as check renders them, the effects as ops.
  async function renderParts(document) {
    const fonts = await ctx.fontsFor(document);
    const codes = await ctx.syncCodes(document.id, document).catch(() => null);
    const render = deps.renderFrames ?? renderSceneFrames;
    // A video's pixel size, from the measurements saved beside its file at import (null when unknown).
    const sourceSize = async (layerId) => {
      const layer = document.scenes.flatMap((scene) => scene.layers).find((entry) => entry.id === layerId);
      try { const info = JSON.parse(await readFile(`${ctx.mediaFileOf(layer)}.json`, "utf8")); return { width: info.width, height: info.height }; } catch { return null; }
    };
    return { fonts, runOps, sourceSize,
      render: (scene, times, { width }) => render(scene, times, { mediaRoot: deps.mediaRoot, fonts, width }),
      name: (id) => (codes ? refName(id, codes) : id) };
  }

  async function runLift(document, { sceneId = null, layerIds = [], target = null, grain = null, remove = false, reduced = null } = {}) {
    return liftDark(document, { sceneId, layerIds, target, grain, remove, reduced, ...(await renderParts(document)) });
  }

  async function runDeblock(document, { sceneId = null, layerIds = [], ratio, remove = false } = {}) {
    return deblockUpscaled(document, { sceneId, layerIds, remove, ...(ratio ? { ratio } : {}), ...(await renderParts(document)) });
  }

  // Ops applied to a document as one edit would apply them, without saving (compose {footage}).
  async function runOps(document, ops) {
    const resolver = createResolver(document, null);
    const translation = translateAll(ops, resolver, document);
    const problems = translation.problems.map(ctx.translationProblem);
    const after = await ctx.applyAll(document, translation.operations, ops, { resolver, notes: [], reports: new Map() }, problems, translation.blocked);
    if (problems.length) {
      const staying = problems.find((entry) => entry.details?.staying !== undefined)?.details.staying;
      throw Object.assign(new Error(problems.slice(0, 3).map((entry) => entry.message).join("; ")), staying !== undefined ? { staying } : {});
    }
    return after;
  }

  // compose {footage}, before its edit is saved: check fixes what it can in the new scene (up to
  // three rounds, each fix proven safe, pixels included), the fixes' layers count as the edit's
  // own (composing again replaces them), and the receipt says what is left and the call to make
  // next. Returns {document, finished}.
  // match: true runs match_references on the scene first (compose's default; said in the receipt
  // when 2 or more references are measured), false (compose match:false) keeps the footage's own
  // exposure, so its auto fixes leave reference_range alone too.
  async function finishFootage(document, sceneId, codes, shown = 8, { match } = {}) {
    let matched = null;
    if (match === true) {
      try {
        const run = await runMatch(document, { sceneId });
        if (!run.skipped) { document = run.document; matched = run.lines[0]; }
      } catch (error) { matched = `match_references: not run (${String(error.message).slice(0, 120)})`; }
    }
    let fonts = await ctx.fontsFor(document);
    const options = { codes, sceneId, pixels: true, rules: null, outputFps: projectFps(document) };
    let result = await ctx.findingsFor(document, { ...options, fonts });
    const fixable = match === false ? result.findings.filter((finding) => finding.fix?.op !== "match_references") : result.findings;
    const outcome = await ctx.autoFix(document, fixable, { ...options, fonts });
    let next = document;
    if (outcome.ops.length) {
      const before = new Set(document.scenes.find((scene) => scene.id === sceneId).layers.map((layer) => layer.id));
      next = await ctx.simulateOps(document, outcome.ops, codes);
      const scene = next.scenes.find((item) => item.id === sceneId);
      if (scene.footage) scene.footage.made = [...new Set([...(scene.footage.made ?? []), ...scene.layers.filter((layer) => !before.has(layer.id) && !layer.parentId).map((layer) => layer.id)])];
      next = parseDocument(next);
      fonts = await ctx.fontsFor(next);
      result = await ctx.findingsFor(next, { ...options, fonts });
    }
    const report = checkReport(result.findings);
    const left = report.findings.slice(0, shown).map((finding) => `${finding.severity === "error" ? "E" : "W"} ${finding.rule} ${finding.ref}${finding.at != null ? ` @${sec(finding.at)}` : ""}: ${String(finding.message).slice(0, 140)}`);
    return {
      document: next,
      finished: {
        ...(matched ? { matched } : {}),
        errors: report.errors, warnings: report.warnings, fixed: outcome.fixed.length, ...(outcome.fixed.length ? { fixedLines: outcome.fixed.slice(0, 6) } : {}),
        ...(left.length ? { left } : {}),
        next: report.errors ? 'check (fix the errors it lists), then look {mode:"review"}' : 'look {mode:"review"}',
      },
    };
  }

  // notes {action:"deck"}: read the hand, deal again (reroll) or swap a card.
  async function notesDeck(projectId, document, input) {
    const request = deckRequest(input);
    if (request.problem) throw new AgentError("bad_input", request.problem);
    const dealt = await deckFor(projectId, document, { deal: true, reroll: request.reroll });
    const moves = await loadMoves();
    if (request.swap === undefined)
      return ctx.done(projectId, { text: deckText(dealt.deck, { moves, said: request.reroll ? `dealt again (deal ${dealt.deck.reroll + 1}).` : "" }), data: deckData(dealt.deck) });
    let answer;
    const finished = await ctx.done(projectId, {}, { change(draft) {
      const deck = draft.deck;
      const problem = swapProblem(deck, request.swap, { moves: moves.map((move) => move.name), avoids: styleContext(draft.brief?.style)?.avoids ?? [] });
      if (problem) throw new AgentError(problem.includes("used its") ? "swap_limit" : "bad_input", problem);
      draft.deck = applySwap(deck, request.swap, { moves, at: new Date(now()).toISOString() });
      answer = { text: deckText(draft.deck, { moves, said: `swapped ${request.swap.out} for ${request.swap.in}.` }), data: deckData(draft.deck) };
    } });
    return { ...finished, ...answer };
  }

  return { deckFor, finishFootage, footageDeck, nextDecks, notesDeck, recordDeckUse, runDeblock, runLift, runMatch, runOps };
}
