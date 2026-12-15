// Live presence events, call gating (crew, hold, approvals, render locks), answer capping, and dashboard lanes.
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { randomUUID } from "node:crypto";
import { hideShareSecrets } from "../shares.mjs";
import { createResolver } from "./refs.mjs";
import { turnOver } from "./state.mjs";
import { editFocus } from "./dashboard.mjs";
import { callLabel, callTarget } from "./labels.mjs";
import { touchedLayers } from "./live.mjs";
import { estimateTextTokens } from "../meter.mjs";
import { speechPieces, speechWords } from "../../engine/speech.js";
import { RENDER } from "./crew-locks.mjs";
import { callText } from "./next-call.mjs";
import { AgentError, ANSWER_TOKEN_LIMIT, capCache, compact, NARROWER_CALL, pngTokens } from "./service-help.mjs";

export function createServiceLive(ctx) {
  const { agentDirectory, agentState, caller, deps, judge, now, savedAgent, store, transcripts } = ctx;
  async function approvalFor(kinds, projectId, verb, input, rev) {
    const meta = caller.getStore() ?? {};
    const changed = rev !== undefined && meta.approvedRev !== undefined && meta.approvedRev !== rev;
    const approved = new Set(changed ? [] : meta.approved ?? []);
    const covered = (entry) => {
      if (!approved.has(entry.kind)) return false;
      if (!entry.targets) return true;
      const seen = new Set(meta.approvedTargets?.[entry.kind] ?? []);
      return entry.targets.every((id) => seen.has(id));
    };
    const needed = kinds.filter((entry) => entry && !covered(entry));
    if (!deps.approvals || meta.reviewed || !needed.length) return null;
    // A final render asks: a judge round starts by itself (judge.mjs auto).
    if (needed.some((entry) => entry.kind === "final-render")) store.getProject(projectId).then((record) => judge.auto(record)).catch(() => {});
    const answer = await deps.approvals.request({ kinds: needed, projectId, verb, input, client: meta.client ?? null, agent: savedAgent(meta), rev });
    if (answer.status === "allowed") return null;
    if (answer.status === "denied")
      throw new AgentError("denied", `The person's approval rules deny ${answer.summary}.`, { kind: answer.kind, next: "Do not retry. Leave a note (notes add) if you need it." });
    const data = { status: "awaiting_approval", id: answer.id, summary: answer.summary,
      ...(answer.rev === undefined ? {} : { rev: answer.rev }), ...(answer.replaced ? { replaced: answer.replaced } : {}),
      next: `Ask the person in the chat now, in one line (what it is, and "allow it?"): they answer it in the kino app or in the chat (record a chat answer with notes {action:"answer", id:"${answer.id}", words:"<their words>", read_as:"approve"}). ${answer.rev === undefined ? "" : `Allowing it renders rev ${answer.rev}; after an edit it asks again. `}Keep working or end your turn; the answer arrives in your inbox. Do not poll: render {action:"wait", job:"${answer.id}"} blocks until they answer (up to 55 s). {action:"cancel", job:"${answer.id}"} withdraws it.` };
    // An allowed call that would now do more than its approval named, or render a newer
    // revision: the dashboard shows this text as that approval's result, and the agent reads it
    // in its inbox.
    const text = !meta.approved ? compact(data)
      : changed ? `Not run: the project changed since ${meta.approvedId} (rev ${meta.approvedRev}, now rev ${rev}), so it asks again as ${answer.id}: ${answer.summary}`
        : `Not run: it would now do more than the approval named, so it asks again as ${answer.id}: ${answer.summary}`;
    return ctx.done(projectId, { text, data });
  }

  // While you hold agent writes (H in the dashboard), these calls answer {held:true} instead;
  // while a stop waits for you, they answer {waiting} for that project (waitingFor).
  function isWrite(verb, input) {
    const action = input?.action;
    if (verb === "edit") return input?.dry_run !== true;
    // fix:true is fix:"auto" (check turns it into that after this ran).
    if (verb === "check") return input?.fix === "auto" || input?.fix === true;
    if (verb === "history") return ["revert", "restore"].includes(action);
    if (verb === "render") return (action ?? "start") === "start";
    // manage: everything but reading (list, status, wait, peaks, CSV template and review).
    if (verb === "project" && action === "manage") return !["list", "status", "wait", "peaks", "template", "review"].includes(input?.options?.action);
    if (verb === "project") return ["create", "duplicate", "archive", "share", "import"].includes(action);
    return false;
  }

  // project open and create set the open project themselves; archive, share and duplicate act on
  // another project without opening it.
  function opensProject(verb, input) {
    return isWrite(verb, input) && !(verb === "project" && ["archive", "share", "duplicate"].includes(input?.action));
  }

  async function heldReply(input) {
    const hold = deps.hold?.() ?? {};
    const data = { held: true, note: hold.note || "The person paused agent writes in the kino dashboard (hold).",
      next: "Nothing was changed. Reads (status, look, check, inspect, library, notes) still work; your inbox says when the hold is released." };
    const projectId = typeof input.project === "string" ? input.project : await ctx.readCurrent();
    const known = projectId ? await store.getProject(String(projectId)).catch(() => null) : null;
    if (!known || known.trashedAt) return { text: compact(data), data };
    deps.heldCall?.(known.document.id);
    return ctx.done(known.document.id, { text: compact(data), data });
  }

  // A write that touched a part another agent holds (crew-locks.mjs): nothing was saved.
  class LockWaits extends Error {
    constructor(projectId, wait) {
      super(`${wait.holder} holds ${wait.waiting}`);
      this.projectId = projectId;
      this.answer = { crew: "waiting", data: lockData(wait) };
    }
  }

  const lockData = (wait) => ({ crew: "waiting", ...wait,
    next: `Nothing was saved: ${wait.holder} is changing ${wait.parts.join(", ")}. Work on another part, or try again in a while (a part is free when its holder releases it or has made no call for 90 s). If ${wait.holder} is you from an earlier command, give your kino commands one name: KINO_AGENT_SESSION=<name> kino ...` });

  // The answer to a call the crew refused (crew.mjs gate, or a held part): nothing changed, and
  // the call counts in the turn. "stopped" and "denied" are errors the agent must not repeat.
  async function crewReply({ crew, data }, input, projectId = null) {
    const text = compact(data);
    const error = crew === "stopped" || crew === "denied" ? { isError: true } : {};
    const wanted = projectId ?? (typeof input.project === "string" ? input.project : await ctx.readCurrent());
    const known = wanted ? await store.getProject(String(wanted)).catch(() => null) : null;
    if (!known || known.trashedAt) return { text, data, ...error };
    return ctx.done(known.document.id, { text, data, ...error });
  }

  // Before an agent's call: the crew's limits (stopped, look only, budget, held), for agents
  // only (not the person, the dashboard or a call the person approved).
  async function crewGate(verb, input, meta) {
    const agent = meta.live?.agent;
    if (!deps.crew || !agent || meta.live.replay || meta.by === "you" || meta.reviewed || meta.approved) return null;
    const named = verb === "project" ? input.id ?? input.project : input.project;
    const projectId = typeof named === "string" ? named : await ctx.readCurrent();
    const poll = (verb === "render" && input.action === "wait") || (verb === "notes" && input.action === "ask");
    return deps.crew.gate({ agent, verb, write: isWrite(verb, input), projectId: projectId ?? null, poll });
  }

  // A render start holds "render" for the agent while it renders. Render starts still on their
  // way to a job (its gates can take seconds), by project: they count as running.
  const startingRenders = new Map();

  async function renderClaim(verb, input, meta) {
    const agent = meta.live?.agent;
    if (!deps.crew || verb !== "render" || !isWrite(verb, input) || !agent || meta.live.replay || meta.by === "you" || meta.reviewed || meta.approved) return null;
    const projectId = typeof input.project === "string" ? input.project : await ctx.readCurrent();
    if (!projectId) return null;
    // The hold lasts while a render runs: a finished one frees it (a first pass's next turn, a
    // new agent id, was refused by its own done render for 2 minutes and looped to retry).
    await ctx.loadRenderState();
    const running = startingRenders.get(String(projectId)) > 0
      || [...ctx.renders.values()].some((job) => job.projectId === String(projectId) && !["done", "failed", "canceled", "gone"].includes(ctx.renderData(job).status));
    if (!running) deps.crew.settle?.(String(projectId), RENDER.key);
    const wait = deps.crew.claim(agent, String(projectId), [RENDER]);
    if (wait) return { answer: { crew: "waiting", data: lockData(wait) } };
    startingRenders.set(String(projectId), (startingRenders.get(String(projectId)) ?? 0) + 1);
    return { starting: String(projectId) };
  }

  function renderStarted(projectId) {
    const left = (startingRenders.get(projectId) ?? 1) - 1;
    if (left > 0) startingRenders.set(projectId, left); else startingRenders.delete(projectId);
  }

  /**
   * Runs one verb. `meta.by` is "you" when a person (not the agent) acted, such as a revert
   * from the command line with --you; `meta.client` names the caller for the event log.
   */
  // An answer longer than this many tokens is saved to a file; the agent gets its first lines
  // and the path, so one call can never flood its context. A share link's URL (project share,
  // or the one render wait Q… that hands it over) is a secret given once: it stays in the
  // answer, in full, and the saved file leaves every share secret out.
  async function capAnswer(reply, verb, projectId, next = null) {
    if (estimateTextTokens(reply.text) <= ANSWER_TOKEN_LIMIT) return reply;
    const directory = path.join(agentDirectory, "out", encodeURIComponent(String(projectId ?? "_")));
    await mkdir(directory, { recursive: true, mode: 0o700 });
    const file = path.join(directory, `${verb}-${randomUUID().slice(0, 8)}.txt`);
    const saved = hideShareSecrets(reply.text);
    await writeFile(file, saved, { mode: 0o600 });
    const link = {};
    for (const key of ["url", "desktopUrl"]) if (typeof reply.data?.[key] === "string") link[key] = reply.data[key];
    const lines = saved.split("\n");
    const shown = [...lines.slice(0, 3).map((line) => line.slice(0, 300)), ...Object.entries(link).map(([key, value]) => `${key}: ${value}`)];
    const narrower = NARROWER_CALL[verb];
    const text = `${shown.join("\n")}\n… ${lines.length} lines, about ${estimateTextTokens(reply.text)} tokens: too long to send. The whole answer${link.url ? " (without the link's secret)" : ""} is in ${file}${narrower ? `\nA smaller answer: ${narrower}` : ""}${next?.why ? `\nwhy: ${next.why}` : ""}${next ? `\nnext: ${callText(next)}` : ""}`;
    return { ...reply, text, data: { file, lines: lines.length, ...link, ...(reply.isError ? { error: reply.data?.error } : {}) } };
  }

  // What the dashboard shows about a call besides its summary: tokens each way (kino's own MCP
  // traffic), the turn, the new revision, what was asked (cut short) and approval or hold state.
  // `refusedFor`: the stop that refused this write (status says waiting too, but was not refused).
  function callDetails(input, reply, finish, meta, refusedFor) {
    const imageTokens = (reply.images ?? []).reduce((sum, image) => sum + pngTokens(image.data), 0);
    const asked = input && typeof input === "object" ? compact(input) : "{}";
    return {
      tokens: estimateTextTokens(reply.text) + imageTokens,
      inTokens: estimateTextTokens(asked),
      input: asked.length > 600 ? `${asked.slice(0, 599)}…` : asked,
      ...(finish?.turn ?? reply.data?.turn ? { turn: finish?.turn ?? reply.data.turn } : {}),
      ...(Number.isSafeInteger(reply.data?.rev) ? { rev: reply.data.rev } : {}),
      ...(reply.data?.status === "awaiting_approval" ? { approval: reply.data.id } : {}),
      ...(reply.data?.held ? { held: true } : {}),
      ...(reply.data?.status === "waiting_for_you" ? { stop: reply.data.id } : {}),
      ...(refusedFor ? { waiting: refusedFor } : {}),
      // The crew refused it (crew.mjs): stopped, denied, budget, held, or waiting for a held part.
      ...(typeof reply.data?.crew === "string" ? { crew: reply.data.crew } : {}),
      ...(meta.approved ? { approved: true } : {}),
    };
  }

  // ---- the live view (milestone LIVE) ------------------------------------------------------
  // Every agent call is published twice as a presence (live.mjs): "start" before its handler
  // runs, with what its input names, and "done" after its call event, with what it read or
  // changed. Calls by the person (by:"you"), the dashboard's quiet reads and unknown verbs are not.
  // These never refuse a call, and they add no read of the project store (which reads every
  // project at once): "start" names layers from the project as the last call or save left it
  // (liveDocs), and "done" from the project the call's answer read. A failure only skips them.
  const liveDocs = new Map();

  const LIVE_DOCS_KEPT = 32;

  function rememberLive(projectId, document) {
    if (!deps.live || !projectId || !document) return;
    liveDocs.delete(String(projectId));
    liveDocs.set(String(projectId), document);
    capCache(liveDocs, LIVE_DOCS_KEPT);
  }

  async function liveDocument(wanted) {
    if (liveDocs.has(wanted)) return liveDocs.get(wanted);
    // The first call on a project since kino started reads it once.
    const record = await store.getProject(wanted).catch(() => null);
    if (!record || record.trashedAt) return null;
    rememberLive(record.document.id, record.document);
    return record.document;
  }

  // What a call's input names, before it runs: the scene, layers, time or range it asks about.
  function askedTarget(verb, input, document, codes, focus) {
    if (!document?.scenes?.length) return null;
    let resolver;
    try { resolver = createResolver(document, codes ?? undefined); } catch { return null; }
    const find = (ref, kind) => { try { return typeof ref === "string" && ref ? resolver.resolve(ref, kind) : null; } catch { return null; } };
    const sceneOfLayer = (id) => document.scenes.find((scene) => scene.layers.some((layer) => layer.id === id))?.id ?? null;
    const sceneId = find(input.scene, "scene") ?? (document.scenes.some((scene) => scene.id === focus) ? focus : document.scenes[0].id);
    const has = Number.isFinite;
    if (verb === "look") {
      const mode = input.mode ?? "sheet";
      const layerId = ["zoom", "source"].includes(mode) ? find(input.layer, "layer") : null;
      const duration = document.scenes.find((scene) => scene.id === sceneId)?.duration ?? 0;
      const range = mode === "sheet" && (has(input.from) || has(input.to)) ? [has(input.from) ? input.from : 0, has(input.to) ? input.to : duration] : null;
      return { sceneId: layerId ? sceneOfLayer(layerId) : sceneId, layerIds: layerId ? [layerId] : [], time: has(input.t) ? input.t : null, range };
    }
    if (verb === "inspect") {
      const layerIds = (Array.isArray(input.targets) ? input.targets : []).map((target) => find(String(target), "layer")).filter(Boolean);
      return { sceneId: sceneOfLayer(layerIds[0]) ?? sceneId, layerIds };
    }
    if (verb === "edit") {
      const ops = Array.isArray(input.ops) ? input.ops.slice(0, 50) : [];
      const layerIds = [...new Set(ops.flatMap((op) => [op?.layer, op?.layerId, ...(Array.isArray(op?.layers) ? op.layers : []), ...(Array.isArray(op?.layerIds) ? op.layerIds : [])])
        .map((ref) => find(ref, "layer")).filter(Boolean))];
      const named = ops.map((op) => find(op?.scene ?? op?.sceneId, "scene")).find(Boolean);
      return { sceneId: sceneOfLayer(layerIds[0]) ?? named ?? sceneId, layerIds };
    }
    if (verb === "status" || verb === "check") return { sceneId: verb === "check" && !input.scene ? null : sceneId };
    return null;
  }

  // An approved call that runs again when you click allow (meta.approved) is not the agent at work
  // now: it publishes no presence (no marker, no "went quiet"), but what it saves still marks
  // building ({type:"building"}).
  async function liveStart(verb, input, meta) {
    try {
      const asked = input && typeof input === "object" ? input : {};
      const replay = Boolean(meta.approved);
      const agent = replay ? meta.agent ?? null : deps.live.identify({ session: meta.session, kind: meta.client });
      const wanted = typeof asked.project === "string" ? asked.project : await ctx.readCurrent();
      const document = wanted ? await liveDocument(String(wanted)) : null;
      const state = document ? await agentState.read(document.id) : null;
      const codes = state?.codes ?? null;
      const projectId = document?.id ?? null;
      // The agent app's chat this call came from, for the dashboard's Continue (resume.mjs). Your own
      // calls and the kino command line leave it as it is, and so do the chats kino runs itself
      // (chat.mjs): kino continues those, not the agent app's own chat.
      if (projectId && !replay && meta.by !== "you" && meta.client !== "cli" && !deps.chat?.owns(meta.session)) deps.resume?.remember(projectId, meta.app ?? null, meta.session ?? null).catch(() => {});
      // This call starts a new turn (finishCall): the last turn's marks go before it is shown.
      const newTurn = Boolean(state && turnOver(state, now()));
      if (newTurn) deps.live.endTurn(projectId);
      const live = { agent, replay, projectId, verb, call: deps.live.nextCall(), label: callLabel(verb, asked, { document, codes }), write: isWrite(verb, asked), saves: [], where: null, covers: null, drew: null, said: meta.said ?? null };
      const target = askedTarget(verb, asked, document, codes, state?.focus);
      live.asked = target ? callTarget(document, codes, target) : null;
      if (!replay) deps.live.show(projectId, { agent, call: live.call, phase: "start", verb, label: live.label, write: live.write, target: live.asked, changed: null,
        building: deps.live.building(projectId, document), turn: newTurn ? null : deps.live.turn(projectId), isError: false, ms: null, ...(live.said ?? {}) });
      return live;
    } catch { return null; }
  }

  // `outcome`: held (you paused writes) or refused (a stop waits) when the write did not run.
  async function liveDone(live, { projectId, known, reply, finish, ms, outcome = null }) {
    const id = known && !known.trashedAt ? known.document.id : null;
    const document = id ? known.document : null;
    const state = id ? await agentState.read(id) : null;
    const codes = state?.codes ?? null;
    // An edit gives its turn in its answer; other calls in finishCall's.
    const turn = finish?.turn ?? reply.data?.turn ?? null;
    const turnWas = id ? deps.live.turn(id) : null;
    if (turn) deps.live.noteTurn(id, turn);
    let changed = null;
    if (id && live.saves.length) {
      const before = live.saves[0].before;
      const after = live.saves.at(-1).after;
      if (live.agent) deps.live.wrote(id, document, { agentId: live.agent.id, layers: touchedLayers(before, after), rev: live.saves.at(-1).rev });
      const focus = editFocus(before, after);
      if (focus) {
        const { sceneId, layerIds, range } = focus;
        changed = { sceneId, layerIds, range, text: callTarget(document, codes, { sceneId, layerIds, range }).text };
      }
    }
    if (id && live.verb === "look" && !reply.isError && live.covers && live.drew) deps.live.looked(id, live.covers, live.drew);
    // A call that ended the turn (the agent's own revert or restore: turnBreak) clears its marks
    // now, as the agent's next call would; the done presence below carries the empty list.
    const ended = Boolean(state?.turns.length && turnOver(state, now()) && deps.live.endTurn(id));
    if (live.replay) {
      if (id && (live.saves.length || ended || (turn && turn !== turnWas))) deps.live.showBuilding(id, document);
      return;
    }
    const target = live.where ? callTarget(document, codes, live.where)
      : changed ? callTarget(document, codes, changed) : live.asked;
    // `approval`: the call waits for your approval and has not run yet (approvalFor).
    const approval = reply.data?.status === "awaiting_approval" && typeof reply.data.id === "string" ? reply.data.id : null;
    deps.live.show(id ?? (projectId ? String(projectId) : null), { agent: live.agent, call: live.call, phase: "done", verb: live.verb, label: live.label, write: live.write,
      target, changed, building: deps.live.building(id, document), turn: turn ?? deps.live.turn(id), isError: Boolean(reply.isError), ms,
      ...(outcome?.held ? { held: true } : {}), ...(outcome?.refused ? { refused: outcome.refused } : {}), ...(approval ? { approval } : {}), ...(live.said ?? {}) });
  }

  // A call that threw after it was shown as started is still shown as done, failed: the marker
  // never waits for a call that is over.
  function liveFailed(live, ms) {
    if (live.replay) return;
    deps.live.show(live.projectId, { agent: live.agent, call: live.call, phase: "done", verb: live.verb, label: live.label, write: live.write,
      target: live.asked, changed: null, building: deps.live.building(live.projectId), turn: deps.live.turn(live.projectId), isError: true, ms });
  }

  // Your undo, restore or note ends the agent's turn: its building marks go at once, not on the
  // agent's next call.
  async function liveAfterYou(projectId, known) {
    if (!projectId || !known || known.trashedAt) return;
    const id = known.document.id;
    if (turnOver(await agentState.read(id), now()) && deps.live.endTurn(id)) deps.live.showBuilding(id, known.document);
  }

  // The same after your answer to a stop on the dashboard (POST stops: an answer, a reopen or
  // keep asking), which is not a call: it ends the agent's turn too (stops.mjs turnBreak).
  async function afterYourStop(projectId) {
    if (!deps.live) return;
    await liveAfterYou(projectId, await store.getProject(String(projectId)).catch(() => null)).catch(() => {});
  }

  // ---- the dashboard timeline's lanes -------------------------------------------------------
  // GET /api/dashboard/lanes: a scene's shots (where its footage cuts, as look sheet finds them)
  // and its spoken sentences from the voices' saved transcripts (never transcribing here), so the
  // timeline can draw a thumbnail per shot and a block per sentence.
  const SENTENCE_GAP = 0.8;

  async function voiceSentences(scene, document) {
    const sentences = [];
    const done = new Set();
    for (const layer of scene.layers) {
      if (!["audio", "video"].includes(layer.type) || !layer.src || layer.visible === false || done.has(layer)) continue;
      let pieces;
      try { pieces = speechPieces(scene, layer); } catch { continue; }
      for (const piece of pieces) done.add(piece);
      let file;
      try { file = ctx.mediaFileOf(pieces[0]); } catch { continue; }
      let transcript = null;
      try { transcript = transcripts.saved ? await transcripts.saved(file, document, pieces[0]) : null; } catch { transcript = null; }
      if (!transcript) continue;
      let words;
      try { words = speechWords(scene, pieces, transcript).filter((word) => !word.unclear); } catch { continue; }
      let open = null;
      words.forEach((word, index) => {
        open ??= { start: word.start, end: word.end, words: [], layerId: pieces[0].id, name: pieces[0].name };
        open.words.push(word.text);
        open.end = word.end;
        const next = words[index + 1];
        // A sentence ends at . ? ! or … (before closing quotes), or at a pause.
        if (!next || /[.?!…]["”')\]]*$/.test(word.text) || next.start - word.end >= SENTENCE_GAP) {
          sentences.push({ start: open.start, end: open.end, text: open.words.join(" ").replace(/\s+([,.?!…])/g, "$1"), layerId: open.layerId, name: open.name });
          open = null;
        }
      });
    }
    return sentences.sort((a, b) => a.start - b.start);
  }

  async function lanes(projectId, sceneId) {
    const record = await store.getProject(String(projectId));
    const scene = record.document.scenes.find((entry) => entry.id === sceneId);
    if (!scene) throw new AgentError("not_found", `There is no scene ${sceneId} in ${projectId}.`);
    // Saved shots only: opening a project must not start FFmpeg on its footage.
    const { shots } = await ctx.shotsOf(scene, { saved: true });
    return { rev: record.revision, sceneId, shots, voice: await voiceSentences(scene, record.document) };
  }

  return { afterYourStop, approvalFor, callDetails, capAnswer, crewGate, crewReply, heldReply, isWrite, lanes, liveAfterYou, liveDocs, liveDone, liveFailed, liveStart, LockWaits, opensProject, rememberLive, renderClaim, renderStarted };
}
