// Deck deals/matching/footage finishing, project verb, and approval management.
import { readFile } from "node:fs/promises";
import path from "node:path";
import { scanIdOf } from "../footage-finder/actions.mjs";
import { createDocument, parseDocument } from "../../engine/model.js";
import { fpsLabel, parseFps, projectFps, readFps } from "../../engine/frameRate.js";
import { dimensionsForFormat } from "../../engine/blocks/formats.js";
import { assignCodes, closest, createResolver } from "./refs.mjs";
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
import { plannedFrameCount } from "../export-batches.mjs";
import { mediaFrameState } from "../../engine/playback.js";
import { isRemapped } from "../../engine/mediaTime.js";
import { isFreesoundId, isOpenverseId } from "../sound-search.mjs";
import { isLibraryId } from "../sound-library.mjs";
import { importableId } from "../soundtrack.mjs";
import { importedText } from "./client.mjs";
import { matchReferences } from "./exposure-match.mjs";
import { deckTechniques, labelTechniques, placeMade } from "./made-match.mjs";
import { liftDark } from "./lift-dark.mjs";
import { deblockUpscaled } from "./upscale-blocks.mjs";
import { selectedScenes } from "./reach-exports.mjs";
import { numbersLine, refId } from "../inspire.mjs";
import { call as nextOf } from "./next-call.mjs";
import { AgentError, checkOutFolder, compact, plural, PROJECT_ID, soundError } from "./service-help.mjs";

export function createServiceDeckProject(ctx) {
  const { agentState, beatAnalysis, deps, manageExports, manageWorkspace, now, peopleCache, store } = ctx;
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

  // ---- project ----------------------------------------------------------------------------
  async function project(input) {
    const action = input.action ?? "list";
    if (action === "manage") {
      const options = input.options ?? {};
      const needsProject = ["comments", "shares", "csv", "exports"].includes(options.resource) || (options.resource === "pieces" && options.action === "save") || options.action === "move" || options.sourceAnimation || (options.resource === "document" && options.action === "export") || (options.resource === "media" && options.action === "credits");
      const record = needsProject ? await ctx.projectFor({ project: input.id ?? input.project }) : null;
      if (options.resource === "exports" && (options.action ?? "start") === "start") {
        checkOutFolder(options.out);
        if (options.quality === "final") await ctx.refuseFinalWhileStopsOpen(record);
      }
      // The same approvals (D3) as render, project share and archive.
      const approvals = await manageApprovals(options, record);
      const waiting = await ctx.approvalFor(approvals.kinds, approvals.projectId ?? record?.document.id ?? String(options.id ?? ""), "project", input, approvals.rev);
      if (waiting) return waiting;
      const reply = options.resource === "exports" ? await manageExports(options, record) : await manageWorkspace(options, record);
      return record ? ctx.done(record.document.id, reply) : reply;
    }
    if (action === "list") return ctx.listProjects();
    // record {options:{step, …}}: screen recordings on this Mac (backend/recorder/recorder.mjs).
    if (action === "record") {
      if (!deps.recorder) throw new AgentError("failed", "Screen recording is not set up in this kino service.");
      const options = input.options ?? {};
      let result;
      try { result = await deps.recorder.step(options, { project: input.project ?? await ctx.readCurrent() }); }
      catch (error) { throw new AgentError(error.code === "permission" ? "permission" : /^(step|mark needs|Nothing is|A recording is already|folder|area|codec|keys|No such window|The area)/.test(error.message) ? "bad_input" : "failed", error.message); }
      const { text, ...data } = result;
      return { text: text ?? compact(data), data };
    }
    if (action === "create") {
      const id = input.id == null ? undefined : String(input.id);
      if (id !== undefined && !PROJECT_ID.test(id)) throw new AgentError("bad_input", "id is lowercase letters, digits and dashes, at most 63 characters (such as orbit-launch).");
      // fps: the project's frame rate (frameRate.js); look, check and renders step at it. Before
      // it was kept, {fps:20} was dropped and every grid was 30 (recreate GAPS item 3).
      // frameRate is the word agents also guess for it (a 24 fps create came back at 30 without it).
      const askedRate = input.fps ?? input.frameRate;
      const needDefaults = input.width == null || input.height == null || askedRate == null;
      const defaults = needDefaults ? await ctx.projectCreateDefaults() : {};
      const defaultDims = (defaults.aspect || defaults.resolution)
        ? dimensionsForFormat(defaults.aspect ?? "16:9", defaults.resolution ?? "1080p")
        : { width: 1920, height: 1080 };
      const width = input.width ?? defaultDims.width, height = input.height ?? defaultDims.height, duration = input.duration ?? 5;
      const defaultFps = askedRate == null && defaults.fps != null ? parseFps(defaults.fps) : null;
      const fps = askedRate != null
        ? readFps(askedRate, (message) => new AgentError("bad_input", message))
        : (defaultFps && defaultFps !== 30 ? defaultFps : null);
      const document = createDocument({ ...(id ? { id } : {}), name: String(input.name ?? id ?? "New video").slice(0, 120), ...(fps ? { fps } : {}) });
      document.scenes[0] = { ...document.scenes[0], name: String(input.scene ?? "Scene 1").slice(0, 120), width, height, duration, background: input.background ?? "#ffffff" };
      let created;
      try { created = await deps.createProject(parseDocument(document)); }
      catch (error) {
        if (error?.code === "ERR_DUPLICATE_PROJECT") throw new AgentError("exists", `Project "${id}" already exists. project open {id} opens it.`);
        throw new AgentError("bad_input", error.message);
      }
      await ctx.setCurrent(created.document.id);
      const codes = await ctx.syncCodes(created.document.id, created.document);
      const scene = created.document.scenes[0];
      // Without a duration the 5 s is kino's, not the video's length: the brief's next step does
      // not count the video as short while the scene keeps it (brief.mjs questionLimit).
      const rate = projectFps(created.document);
      return ctx.done(created.document.id, { text: `created ${created.document.id} rev ${created.revision} and opened it · ${refName(scene.id, codes)} ${scene.width}×${scene.height} ${sec(scene.duration)}s ${fpsLabel(rate)} fps bg ${scene.background}`, data: { project: created.document.id, rev: created.revision, scene: refName(scene.id, codes), fps: rate } },
        { shared: true, change(draft) { draft.defaultLength = input.duration == null ? duration : null; } });
    }
    if (action === "open") {
      const record = await ctx.projectFor({ project: input.id ?? input.project });
      await ctx.setCurrent(record.document.id);
      // Its clips a full check would wait on are read in the background meanwhile (prepareOpened).
      ctx.prepareOpened(record.document.id).catch(() => {});
      return ctx.status({ project: record.document.id });
    }
    if (action === "duplicate") {
      const record = await ctx.projectFor({ project: input.id ?? input.project });
      // name (optional) is the copy's name; without it (or blank) the copy is "<old> [copy]".
      const copy = await deps.duplicateProject(record.document.id, typeof input.name === "string" && input.name.trim() ? input.name : undefined);
      return { text: `duplicated ${record.document.id} as ${copy.document.id} ('${copy.document.name}'); project open {id:"${copy.document.id}"} switches to it.`, data: { project: copy.document.id } };
    }
    if (action === "archive") {
      const record = await ctx.projectFor({ project: input.id ?? input.project }, { open: false });
      const waiting = await ctx.approvalFor([{ kind: "delete-project", summary: `archiving ${record.document.id} ('${record.document.name}')` }], record.document.id, "project", input);
      if (waiting) return waiting;
      await ctx.cancelProjectRenders(record.document.id);
      await deps.archiveProject(record.document.id);
      await ctx.clearCurrentIf(record.document.id);
      return { text: `${record.document.id} moved to Trash; restore it with project {action:"manage", options:{resource:"trash", action:"restore", id:"${record.document.id}"}}, or the person can on the dashboard's projects screen.`, data: { archived: record.document.id } };
    }
    if (action === "share") {
      // A file capability link (view, comment or edit) for the person to send. Needs approval (D3).
      const record = await ctx.projectFor({ project: input.id ?? input.project }, { open: false });
      const role = input.role ?? "view";
      if (!["view", "comment", "edit"].includes(role)) throw new AgentError("bad_input", "role is view, comment or edit.");
      if (!deps.createShare) throw new AgentError("failed", "Share links are not available here.");
      const waiting = await ctx.approvalFor([{ kind: "share-link", summary: `a ${role} link to ${record.document.id}` }], record.document.id, "project", input);
      if (waiting) return waiting;
      const link = await deps.createShare(record.document.id, { role, label: String(input.name ?? "made by an agent").slice(0, 100) });
      return ctx.done(record.document.id, { text: `${role} link to ${record.document.id}: ${link.url} (anyone with it can ${role === "view" ? "watch" : role}; revoke it with project {action:"manage", id:"${record.document.id}", options:{resource:"shares", action:"revoke", id:"${link.id}"}}, or the person can on the dashboard's shares screen)`, data: { url: link.url, role, grant: link.id } });
    }
    // The MCP tool and the kino command ask first ({name, size}) and upload only on {ok:true}:
    // an import over your size limit needs approval (D3), and hold pauses imports.
    if (action === "import" && input.size !== undefined) {
      const size = Number(input.size);
      if (!Number.isSafeInteger(size) || size < 0) throw new AgentError("bad_input", "size is the file's size in bytes.");
      const megabytes = deps.approvals?.limits?.().importMegabytes ?? Infinity;
      const projectId = input.project ?? await ctx.readCurrent();
      if (size > megabytes * 1024 * 1024 && projectId) {
        const record = await ctx.projectFor({ project: projectId }, { open: false });
        const waiting = await ctx.approvalFor([{ kind: "large-import", summary: `importing ${String(input.name ?? "a file").slice(0, 80)} (${Math.round(size / 1024 / 1024)} MB, over ${megabytes} MB)` }], record.document.id, "project",
          { action: "import", name: input.name, size, project: record.document.id });
        if (waiting) return waiting;
      }
      // The upload belongs to the open project (as the app's imports do), so look source lists it.
      // Its video's size goes with the answer: a layer the import suggests (a Rive file's) fills it.
      let owner = null, frame = null;
      if (projectId) try {
        const found = await ctx.projectFor({ project: projectId }, { open: false });
        owner = found.trashedAt ? null : found.document.id;
        const scene = found.document.scenes?.[0];
        if (owner && scene) frame = { width: scene.width, height: scene.height };
      } catch { /* no such project: a library file */ }
      return { text: "import ok", data: { ok: true, ...(owner ? { project: owner } : {}), ...(frame ? { frame } : {}) } };
    }
    // A YouTube sound effect from library {topic:"inspire", search, kind:"sounds"}, measured: its
    // short preview comes in with its credit. source or file names it.
    if (action === "import" && input.file === undefined && typeof input.source === "string") input = { ...input, file: input.source };
    // Found footage: F1 or F1.37 (with options {shots} or from/to), or clip:yt-<id> (footage-finder/take.mjs).
    if (action === "import" && typeof input.file === "string" && /^(?:clip:|F\d{1,3}(?:\.\d+)?$)/i.test(input.file.trim())) return ctx.footageImport(input);
    if (action === "import" && typeof input.file === "string" && /^yt:/i.test(input.file.trim()) && deps.inspire) {
      const id = refId(input.file.trim());
      let ref = id ? await deps.inspire.reference(id) : null;
      // Not measured yet: it goes to the front of the queue and the import waits for it (a sound
      // effect measures in a few seconds; a long video queue never holds it back).
      if (ref?.kind === "sound" && !ref.sound) ref = await deps.inspire.reference(id, { wait: 60_000 });
      if (ref?.kind === "sound") {
        if (!ref.sound) throw new AgentError("not_ready", `${id} is not measured yet (${numbersLine(ref)}). library {topic:"inspire", name:"${id}"} waits for it.`);
        let media;
        try { media = await deps.inspire.importSound(id); } catch (error) { throw new AgentError("failed", error.message); }
        if (media) return { text: `${importedText(media)}\ncredit kept with the file: ${media.credit.line}.`, data: { media } };
      }
    }
    // A soundtrack candidate: an Openverse or Internet Archive song keeps its license and credit; a YouTube
    // song comes in whole. The credit stays with the file as metadata (the final render lists sources).
    if (action === "import" && typeof input.file === "string" && /^(yt|openverse|archive):/i.test(input.file.trim())) {
      const record = await ctx.projectFor(input);
      let song;
      try { song = importableId(input.file, (await agentState.read(record.document.id)).soundtrack?.candidates ?? []); } catch (error) { throw soundError(error); }
      if (song && deps.soundtrack) {
        let media;
        try { media = await deps.soundtrack.importCandidate(song); } catch (error) { throw soundError(error); }
        // The song is measured once, now (its beat, in .beats): check knows it is music and never
        // transcribes it; detect_beats and fit_music read the same file.
        if (media?.id && deps.mediaRoot) await beatAnalysis.get(path.join(deps.mediaRoot, media.id)).catch(() => null);
        return { text: `${importedText(media)}\ncredit kept with the file: ${media.credit.line}.`, data: { media } };
      }
      if (/^yt:/i.test(input.file.trim())) {
        const ref = input.file.trim();
        throw Object.assign(new AgentError("reference_only", `${ref} is not one of this video's songs yet. As the song: library {topic:"soundtrack", song:"${ref}"}, then import it; as footage: library {topic:"footage", scan:"${ref}"}`), { nextCall: nextOf("library", { topic: "soundtrack", song: ref }) });
      }
      if (/^archive:/i.test(input.file.trim())) throw new AgentError("not_found", `${input.file.trim()} is not one of this video's songs: find it first (library {topic:"soundtrack", search}).`);
    }
    // A built-in library sound or track (sfx:<id>, music:<id>): downloaded once, kept with its credit.
    if (action === "import" && isLibraryId(input.file)) {
      if (!deps.soundLibrary) throw new AgentError("failed", "The sound library is not available here.");
      let media;
      try { media = await deps.soundLibrary.importItem(input.file); } catch (error) { throw soundError(error); }
      // A track is measured once, now (its beat), as a soundtrack import is.
      if (media?.id && deps.mediaRoot && input.file.trim().startsWith("music:")) await beatAnalysis.get(path.join(deps.mediaRoot, media.id)).catch(() => null);
      return { text: `${importedText(media)}\ncredit kept with the file: ${media.credit.line}.`, data: { media } };
    }
    // An Openverse sound (openverse:<id> from library sounds name:"openverse"): kino downloads it with its credit.
    if (action === "import" && (isOpenverseId(input.file) || isFreesoundId(input.file))) {
      if (!deps.soundSearch) throw new AgentError("failed", "Sound search is not available here.");
      let media;
      try { media = await deps.soundSearch.importSound(input.file); } catch (error) { throw soundError(error); }
      return { text: `${importedText(media)}\ncredit kept with the file: ${media.credit.line} (${media.credit.file}).`, data: { media } };
    }
    if (action === "import") throw new AgentError("bad_input", "Import reads a local file, so the MCP tool or the kino command does it: project {action:\"import\", file}.");
    // new, make and add are create.
    const create = ["new", "make", "add", "start", "init"].includes(String(action).toLowerCase())
      ? ' project {action:"create", id:"spring-launch", name:"Spring launch", width:1920, height:1080, duration:6} makes a new one.' : "";
    throw new AgentError("bad_input", `Unknown project action "${action}".${create}`, { didYouMean: closest(action, ["list", "create", "open", "duplicate", "archive", "import", "share", "manage"]) });
  }

  // Which manage actions the person approves first: a share link, deleting a file forever,
  // deleting a folder (its projects go to Trash), and a final export over their frame limit.
  // Returns { kinds, projectId?, rev? }; projectId is where the approval shows when no project is
  // named, and rev is the revision a final export draws.
  async function manageApprovals({ resource, action, ...options }, record) {
    if (resource === "shares" && action === "create") return { kinds: [{ kind: "share-link", summary: `a ${options.role ?? "view"} link to ${record.document.id}` }] };
    if (resource === "trash" && action === "delete") return { kinds: [{ kind: "delete-project", summary: `deleting ${options.id} forever` }] };
    if (resource === "folders" && action === "delete") {
      const folder = (await store.listFolders()).find((entry) => entry.id === options.id);
      const projects = await store.listProjects();
      const inside = folder ? projects.filter((entry) => entry.folderId === folder.id) : [];
      if (!inside.length) return { kinds: [] };
      const names = inside.slice(0, 5).map((entry) => `${entry.id} ('${entry.name}')`).join(", ");
      // The answer goes to the inbox of the project the agent has open, if it is still there. The
      // approval keeps the projects' ids: if more are in the folder when you allow it, it asks again.
      const open = await ctx.readCurrent();
      return { projectId: projects.some((entry) => entry.id === open) ? open : inside[0].id, kinds: [{ kind: "delete-project", targets: inside.map((entry) => entry.id),
        summary: `archiving ${plural(inside.length, "project")} by deleting folder '${folder.name}': ${names}${inside.length > 5 ? `, and ${inside.length - 5} more` : ""}` }] };
    }
    if (resource !== "exports" || (action ?? "start") !== "start" || options.quality !== "final") return { kinds: [] };
    const settings = options.options;
    if (!settings || typeof settings !== "object" || Array.isArray(settings)) return { kinds: [] };
    const frameLimit = deps.approvals?.limits?.().finalRenderFrames ?? Infinity;
    // The scenes the exporter will draw (the same choice: every scene named in sceneIds, a main
    // component too, or every scene but the components), with options.duration, fps (60 for
    // Lottie when left out) and playback.
    const scenes = selectedScenes(record.document, options.sceneIds).map((id) => record.document.scenes.find((scene) => scene.id === id));
    const frames = scenes.reduce((sum, scene) => sum + plannedFrameCount(scene, settings), 0);
    return { rev: record.revision, kinds: frames > frameLimit ? [{ kind: "final-render", summary: `a final ${settings.format ?? settings.profile ?? "export"} of ${plural(scenes.length, "scene")} at rev ${record.revision} (${frames} frames, over ${frameLimit})` }] : [] };
  }

  return { deckFor, finishFootage, footageDeck, nextDecks, notesDeck, project, recordDeckUse, runDeblock, runLift, runMatch, runOps };
}
