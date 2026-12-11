// The dashboard's HTTP routes, under /api/dashboard/ (owner only; backend/index.mjs checks that
// before calling `handle`). Write routes require the review key held by an open dashboard window
// (header x-kino-review). Stage rendering lives in dashboard-stage.mjs; live audio mixes in
// dashboard-mix.mjs.
import path from "node:path";
import { documentChanges } from "../engine/documentChanges.js";
import { projectFps } from "../engine/frameRate.js";
import { refName } from "./agent/describe.mjs";
import { PALETTE } from "./agent/live.mjs";
import { assignCodes } from "./agent/refs.mjs";
import { briefSummary } from "./agent/brief.mjs";
import { judgeView } from "./agent/judge.mjs";
import { triesView } from "./agent/tries.mjs";
import { reactionMarks } from "./agent/reactions.mjs";
import { keepAsking, StopError, stopRules, stopsSummary } from "./agent/stops.mjs";
import { openNeeds } from "./agent/needs.mjs";
import { libraryCatalog } from "./agent/library-catalog.mjs";
import { createDashboardMix } from "./dashboard-mix.mjs";
import { createDashboardStage } from "./dashboard-stage.mjs";
import { httpError, requestAbort } from "./http-utils.mjs";
import { restartNeeded } from "./launch-files.mjs";
import { listVideoEncoders } from "./mp4-encoders.mjs";
import { createPosters } from "./posters.mjs";
import { workerCap } from "./raster-workers.mjs";
import { lowPriorityRender } from "./render-activity.mjs";
import { autoGraphics, listGraphics, savedGraphics } from "./render-devices.mjs";
import { SONG_KEY } from "./soundtrack.mjs";

const PROJECT_ID = /^[A-Za-z0-9_-]{1,128}$/;
const NODE_ID = /^[A-Za-z0-9._:-]{1,128}$/;
const SEEN_FILE = /^[a-z]+-[a-f0-9]{12}\.png$/;
const YOUTUBE_ID = /^[A-Za-z0-9_-]{11}$/;
const HEARTBEAT_MS = 20_000;
const SSE_MAX_BUFFERED_BYTES = 2 * 1024 * 1024;
const REVIEW_HEADER = "x-kino-review";
const STOP_REFUSALS = { bad_input: 400, nothing_to_undo: 400, not_found: 404 };
const AGENTS_LISTED = 50;

const RENDER_MIME_BY_FORMAT = {
  mp4: "video/mp4", webm: "video/webm", mov: "video/quicktime", gif: "image/gif",
  png: "image/png", apng: "image/apng", "png-sequence": "application/zip", lottie: "application/json",
};

/** True for a same-origin browser request from the app window (Node clients send no Sec-Fetch-Site). */
export const fromAppWindow = (req) => req.headers["sec-fetch-site"] === "same-origin";

async function mapServiceError(work) {
  try { return await work(); }
  catch (error) {
    if (Number.isInteger(error?.status) && error.code) throw httpError(error.status, error.message);
    throw error;
  }
}

export function createDashboardRoutes(deps) {
  const { store, agentService, agentState, dashboard, look, frameCache, loadFonts, fontCatalog, json, body, sendFile, attachmentName, dataDirectory, mediaRoot } = deps;
  const now = deps.now ?? Date.now;
  const live = deps.live ?? null;
  const crew = deps.crew ?? null;
  const launcher = deps.launcher ?? null;
  const renderCache = deps.renderCache ?? null;
  const renderCacheUsage = async () => (renderCache ? renderCache.usage() : null);
  const findGraphics = deps.listGraphics ?? listGraphics;
  const findVideoEncoders = deps.listVideoEncoders ?? listVideoEncoders;
  const environment = deps.env ?? process.env;
  const graphicsFiles = deps.files ? { files: deps.files } : {};
  const posters = deps.posters ?? (dataDirectory && deps.agentDirectory
    ? createPosters({ directory: path.join(dataDirectory, "cache", "posters"), agentDirectory: deps.agentDirectory, renderJobs: () => agentService.renderJobs() }) : null);
  const agents = new Map();
  let activeAppStreams = 0;

  dashboard.onEvent((event) => {
    if (event.type !== "call" || event.event?.by === "you" || event.event?.approved) return;
    const kind = event.event?.client || "agent";
    const { id, name, color } = event.event?.agent ?? { id: `legacy-${kind}`, name: "agent", color: PALETTE[0] };
    agents.delete(id);
    agents.set(id, { id, name, color, kind: event.event?.agent?.kind ?? kind, lastAt: event.at, lastVerb: event.event.verb, projectId: event.projectId, isError: Boolean(event.event.isError) });
    if (agents.size > AGENTS_LISTED) agents.delete(agents.keys().next().value);
  });

  function requireReview(req) {
    if (!dashboard.validReviewKey(req.headers[REVIEW_HEADER])) throw httpError(403, "Only an open dashboard window can do this (it needs the window's review key).");
  }

  async function projectRecord(id) {
    if (typeof id !== "string" || !PROJECT_ID.test(id)) throw httpError(400, "Choose a project.");
    const record = await store.getProject(id);
    if (!record) throw httpError(404, "This project could not be found.");
    return record;
  }

  const stage = createDashboardStage({
    store, agentService, dashboard, look, loadFonts, fontCatalog, mediaRoot, sendFile,
    previewCache: deps.previewCache, previewEnabled: deps.previewEnabled, renderSettings: deps.renderSettings,
    projectRecord, NODE_ID,
  });
  const { preview } = stage;
  const audioMix = createDashboardMix({
    mediaRoot, projectRecord, revisionDocument: stage.revisionDocument, preparedScene: stage.preparedScene,
    preview, mixTimeoutMs: deps.mixTimeoutMs, NODE_ID,
  });

  async function agentSlice(projectId) {
    const state = await agentState.read(projectId);
    return {
      plan: state.plan, notes: state.notes.slice(-100), turns: state.turns.slice(-60), codes: state.codes?.byId ?? {},
      brief: briefSummary(state), stops: stopsSummary(state), stopped: state.stopped ?? [],
      judge: judgeView(state), tries: triesView(state, agentService.listeningTo?.(projectId)), needs: openNeeds(state.needs),
      marks: reactionMarks(state),
      soundtrack: state.soundtrack ? { story: state.soundtrack.story, candidates: state.soundtrack.candidates.map(({ url, filetype, ...entry }) => entry) } : null,
    };
  }

  async function stops(input) {
    await projectRecord(input?.project);
    const projectId = input.project;
    if (!["answer", "reopen", "keep_asking"].includes(input.action)) throw httpError(400, "action is answer, reopen or keep_asking.");
    let summary;
    try {
      if (input.action === "answer") summary = await agentService.answerStop(projectId, input);
      else if (input.action === "reopen") summary = await agentService.reopenStop(projectId, input);
      else summary = await agentState.update(projectId, (state) => keepAsking(state));
    } catch (error) {
      if (!(error instanceof StopError)) throw error;
      if (error.details?.stops) dashboard.publish({ type: "stops", projectId, stops: error.details.stops });
      throw httpError(STOP_REFUSALS[error.code] ?? 409, error.message);
    }
    dashboard.publish({ type: "stops", projectId, stops: summary });
    await agentService.afterYourStop?.(projectId);
    return { stops: summary };
  }

  async function settleStops() {
    for (const project of await store.listProjects()) {
      const summary = await agentService.settleStop(project.id);
      if (summary) dashboard.publish({ type: "stops", projectId: project.id, stops: summary });
    }
  }

  async function waitingStops(projects, ids) {
    const known = [...new Set(ids)].filter((id) => id && projects.some((project) => project.id === id));
    const found = await Promise.all(known.map(async (id) => [id, stopsSummary(await agentState.read(id)).waiting]));
    return Object.fromEntries(found.filter(([, waiting]) => waiting));
  }

  async function snapshot(projectId) {
    const projects = await store.listProjects();
    const current = await agentService.currentProject();
    const chosen = [projectId, current, projects[0]?.id].find((id) => id && projects.some((project) => project.id === id)) ?? null;
    const record = chosen ? await store.getProject(chosen) : null;
    return {
      boot: dashboard.boot, seq: dashboard.seq(), now: new Date(now()).toISOString(), projects, current, projectId: chosen,
      record: record ? { revision: record.revision, document: record.document, updatedAt: record.updatedAt } : null,
      comments: record?.comments ?? [],
      agent: chosen ? await agentSlice(chosen) : null,
      waitingStops: await waitingStops(projects, [chosen, current, ...[...agents.values()].map((agent) => agent.projectId)]),
      events: chosen ? await agentState.events(chosen, { limit: 200 }) : [],
      approvals: dashboard.approvals(), hold: dashboard.hold(), settings: dashboard.settings(),
      renders: await agentService.renderJobs(), agents: [...agents.values()],
      presence: { latest: chosen && live ? live.latest(chosen) : [], building: chosen && live ? live.building(chosen, record?.document) : [] },
      pointing: chosen ? dashboard.pointing(chosen) : null,
      inspire: chosen && deps.inspire ? await deps.inspire.projectView(chosen) : null,
      storage: { dataDirectory }, restart: restartNeeded(),
      crew: crew ? crew.view() : null,
      picks: agentService.picks ? await agentService.picks.view() : null,
      recording: deps.recorder?.active() ?? null,
      resume: chosen ? (await deps.chat?.resumeView(chosen)) ?? (deps.resume ? await deps.resume.view(chosen) : null) : null,
      chat: deps.chat && chosen ? await deps.chat.view(chosen) : null,
      chatNew: deps.chat ? await deps.chat.view(null) : null,
    };
  }

  function crewCall(work) {
    if (!crew) throw httpError(404, "This kino has no crew.");
    return mapServiceError(work);
  }

  async function crewRoute(req, res, route, method) {
    const parts = route.split("/");
    if (route === "crew/start" && method === "POST") {
      const input = (await body(req, 16 * 1024)) ?? {};
      if (input.project != null) await projectRecord(input.project);
      const member = await crewCall(() => crew.start({ kind: input.kind, task: input.task, may: input.may, projectId: input.project ?? null, budget: input.budget, by: { type: "you" } }));
      return json(res, 200, { member });
    }
    if (route === "crew/rules" && method === "PUT") {
      const change = await body(req, 16 * 1024);
      return json(res, 200, { rules: await crewCall(() => crew.updateRules(change)) });
    }
    if (route === "crew/release" && method === "POST") {
      const input = (await body(req, 4 * 1024)) ?? {};
      return json(res, 200, await crewCall(() => crew.free(String(input.project ?? ""), String(input.part ?? ""))));
    }
    if (route === "crew/timers" && method === "POST") {
      const input = (await body(req, 16 * 1024)) ?? {};
      if (input.project != null) await projectRecord(input.project);
      const schedule = input.daily !== undefined ? { daily: input.daily } : { everyHours: input.everyHours };
      return json(res, 200, { member: await crewCall(() => crew.addTimer({ kind: input.kind, task: input.task, may: input.may, projectId: input.project ?? null, schedule, budget: input.budget, name: input.name })) });
    }
    if (parts[1] === "timers" && parts.length === 4 && parts[3] === "remove" && method === "POST")
      return json(res, 200, await crewCall(() => crew.removeTimer(parts[2])));
    if (parts.length === 3 && parts[2] === "hold" && method === "POST") {
      const input = (await body(req, 4 * 1024)) ?? {};
      return json(res, 200, { member: await crewCall(() => crew.setHold(parts[1], input.on !== false)) });
    }
    if (parts.length === 3 && parts[2] === "stop" && method === "POST")
      return json(res, 200, { member: await crewCall(() => crew.stop(parts[1])) });
    throw httpError(404, "This dashboard endpoint could not be found.");
  }

  function stream(req, res, url) {
    res.writeHead(200, {
      "Content-Type": "text/event-stream; charset=utf-8",
      "Cache-Control": "no-store",
      "X-Content-Type-Options": "nosniff",
      "X-Accel-Buffering": "no",
      Connection: "keep-alive",
    });
    let closed = false;
    let stop = () => {};
    let heartbeat = null;
    const app = fromAppWindow(req);
    const cleanup = () => {
      if (closed) return;
      closed = true;
      stop();
      clearInterval(heartbeat);
      if (app) {
        activeAppStreams = Math.max(0, activeAppStreams - 1);
        agentService.appSeen?.(-1);
        if (activeAppStreams === 0) preview?.clearView();
      }
    };
    const writeChunk = (chunk) => {
      if (closed || res.writableEnded || res.destroyed) { cleanup(); return; }
      if (res.writableLength > SSE_MAX_BUFFERED_BYTES) { cleanup(); res.destroy(); return; }
      res.write(chunk);
    };
    const send = (event) => writeChunk(`id: ${event.seq ?? ""}\ndata: ${JSON.stringify(event)}\n\n`);
    if (app) {
      activeAppStreams += 1;
      agentService.appSeen?.(1);
    }
    const since = url.searchParams.has("since") ? Number(url.searchParams.get("since")) : null;
    if (since === null) send({ type: "hello", boot: dashboard.boot, seq: dashboard.seq() });
    else {
      const missed = dashboard.replay(since, url.searchParams.get("boot"));
      if (missed === null) send({ type: "resync", boot: dashboard.boot, seq: dashboard.seq() });
      else {
        for (const event of missed) send(event);
        send({ type: "replayed", count: missed.length, boot: dashboard.boot, seq: dashboard.seq() });
      }
    }
    if (!closed) {
      stop = dashboard.onEvent(send);
      heartbeat = setInterval(() => {
        writeChunk("event: ping\ndata: {}\n\n");
        if (!closed && app) agentService.appSeen?.();
      }, deps.heartbeatMs ?? HEARTBEAT_MS);
      heartbeat.unref?.();
    }
    req.on("close", cleanup);
    res.on("close", cleanup);
  }

  async function turnReview(url) {
    const projectId = url.searchParams.get("project");
    const record = await projectRecord(projectId);
    const state = await agentState.read(projectId);
    const turn = state.turns.find((entry) => entry.id === url.searchParams.get("turn"));
    if (!turn) throw httpError(404, "No such turn.");
    const before = turn.edits[0]?.before ?? null;
    const after = turn.edits.at(-1)?.after ?? null;
    let changes = null;
    if (before && after) {
      const [old, next] = await Promise.all([store.getProjectRevision(projectId, before), store.getProjectRevision(projectId, after)]);
      if (old && next) {
        const raw = documentChanges(old, next);
        const name = (id) => refName(id, state.codes);
        const scenes = next.scenes.filter((scene) => scene.layers.some((layer) => raw.changed.includes(layer.id) || raw.created.includes(layer.id))).map((scene) => scene.id);
        changes = { created: raw.created.map(name), changed: raw.changed.map(name), removed: raw.removed.map(name), scenes: scenes.length ? scenes : [next.scenes[0]?.id].filter(Boolean), keptBefore: true };
      } else changes = { keptBefore: false };
    }
    const events = (await agentState.events(projectId, { limit: 500 })).filter((event) => event.turn === turn.id);
    return { turn, before, after, current: record.revision, changes, calls: events };
  }

  const undoQueues = new Map();
  function serializeUndo(projectId, fn) {
    const key = String(projectId);
    const run = (undoQueues.get(key) ?? Promise.resolve()).then(fn);
    const done = run.catch(() => {});
    undoQueues.set(key, done);
    done.then(() => { if (undoQueues.get(key) === done) undoQueues.delete(key); });
    return run;
  }

  async function undo(input) {
    const projectId = input?.project;
    await projectRecord(projectId);
    return serializeUndo(projectId, async () => {
      await projectRecord(projectId);
      const state = await agentState.read(projectId);
      const index = state.turns.findIndex((entry) => entry.id === input?.turn);
      if (index < 0) throw httpError(404, "No such turn.");
      const targets = state.turns.slice(index).filter((entry) => entry.edits.length && !entry.reverted).reverse();
      if (!targets.length) throw httpError(400, `${input.turn} has nothing left to revert.`);
      const reverted = [];
      for (const turn of targets) {
        const reply = await agentService.call("history", { project: projectId, action: "revert", turn: turn.id }, { by: "you", client: "dashboard", reviewed: true, keepCurrent: true });
        if (reply.isError) return { reverted, failed: { turn: turn.id, reason: reply.data?.reason ?? reply.text } };
        reverted.push({ turn: turn.id, rev: reply.data?.rev });
      }
      return { reverted };
    });
  }

  async function renderDevices(refresh) {
    const [graphics, videoEncoders] = await Promise.all([
      findGraphics({ refresh }),
      findVideoEncoders({ refresh }).catch(() => []),
    ]);
    const cards = graphics.cards ?? [];
    const auto = autoGraphics({ platform: graphics.platform, env: environment, cards, ...graphicsFiles });
    const setting = dashboard.settings().compute.graphics;
    const set = (name) => (typeof environment[name] === "string" && environment[name] !== "" ? `${name}=${environment[name].slice(0, 80)}` : null);
    const cardVariables = ["GALLIUM_DRIVER", "MESA_D3D12_DEFAULT_ADAPTER_NAME", "DRI_PRIME", "__NV_PRIME_RENDER_OFFLOAD", "__GLX_VENDOR_LIBRARY_NAME", "__EGL_VENDOR_LIBRARY_FILENAMES"]
      .map(set).filter(Boolean);
    return {
      graphics: { ...graphics, auto, saved: savedGraphics(setting, graphics) },
      videoEncoders,
      autoVideoEncoder: videoEncoders.find((entry) => entry.available)?.id ?? null,
      overrides: {
        graphics: environment.KINO_RASTER_GPU === "off" ? set("KINO_RASTER_GPU") : null,
        card: cardVariables,
        framesAtOnce: workerCap(environment) === null ? null : set("KINO_RASTER_WORKERS"),
      },
      lastRender: deps.lastRender?.() ?? null,
    };
  }

  async function answerApproval(id, input) {
    const approval = await dashboard.answer(id, input, (entry) =>
      entry.kind === "crew-budget" ? crewCall(() => crew.extend(entry.input?.agent))
        : agentService.call(entry.verb, entry.input, {
          client: entry.client, ...(entry.agent ? { agent: entry.agent } : {}), approved: entry.kinds ?? [entry.kind], approvedTargets: entry.targets ?? {},
          approvedId: entry.id, ...(entry.rev === undefined ? {} : { approvedRev: entry.rev }),
        }));
    if (approval.kind === "crew-budget" && approval.status === "denied") {
      const stopped = dashboard.approval(approval.id)?.input?.agent;
      if (stopped) await crewCall(() => crew.stop(stopped, { reason: "stopped by you at its budget" })).catch(() => {});
    }
    return approval;
  }

  async function sendPoster(req, res, load, missingMessage) {
    const gone = requestAbort(res);
    try {
      let file;
      try { file = posters ? await load(gone.signal) : null; }
      catch (error) { if (gone.signal.aborted) return; throw error; }
      if (gone.signal.aborted || res.destroyed) return;
      if (!file) throw httpError(404, missingMessage);
      return sendFile(req, res, file, "image/jpeg", true);
    } finally {
      gone.dispose();
    }
  }

  async function sendInspireAsset(req, res, parts) {
    if (parts[3] === "strip" && parts.length === 6) {
      const kept = YOUTUBE_ID.test(parts[4]) && /^\d{2}\.jpg$/.test(parts[5]) && deps.inspire ? await deps.inspire.stripsFor(`yt:${parts[4]}`) : null;
      if (!kept?.strips.some((strip) => strip.file === parts[5])) throw httpError(404, "No such frame strip for that reference.");
      return sendFile(req, res, path.join(kept.folder, parts[5]), "image/jpeg", true);
    }
    if (parts.length !== 5) return false;
    if (parts[3] === "thumb") {
      const file = YOUTUBE_ID.test(parts[4]) && deps.inspire ? await deps.inspire.thumbFile(`yt:${parts[4]}`) : null;
      if (!file) throw httpError(404, "No thumbnail for that reference.");
      return sendFile(req, res, file, "image/jpeg", true);
    }
    if (parts[3] === "sound") {
      const file = YOUTUBE_ID.test(parts[4]) && deps.inspire?.soundFile ? await deps.inspire.soundFile(`yt:${parts[4]}`) : null;
      if (!file) throw httpError(404, "No sound preview for that reference.");
      return sendFile(req, res, file, "audio/mp4", true);
    }
    if (parts[3] === "clip") {
      const file = YOUTUBE_ID.test(parts[4]) && deps.inspire?.clipFile ? await deps.inspire.clipFile(`yt:${parts[4]}`) : null;
      if (!file) throw httpError(404, "No copy of that reference is kept.");
      return sendFile(req, res, file, file.endsWith(".webm") ? "video/webm" : "video/mp4", true);
    }
    if (parts[3] === "song") {
      const file = SONG_KEY.test(parts[4]) && deps.soundtrack?.songFile ? deps.soundtrack.songFile(parts[4]) : null;
      if (!file) throw httpError(404, "No preview for that song: measure it again.");
      return sendFile(req, res, file, "audio/mp4", true);
    }
    return false;
  }

  async function handle(req, res, url, parts) {
    const method = req.method;
    const route = parts.slice(2).join("/");
    if (route === "snapshot" && method === "GET") {
      if (fromAppWindow(req)) agentService.appSeen?.();
      return json(res, 200, await snapshot(url.searchParams.get("project")));
    }
    if (route === "stream" && method === "GET") return stream(req, res, url);
    if (route === "frame" && ["GET", "HEAD"].includes(method)) return stage.frame(req, res, url);
    if (route === "frame-keys" && method === "GET") return json(res, 200, await stage.frameKeys(url));
    if (route === "mix" && ["GET", "HEAD"].includes(method)) return audioMix.mix(req, res, url);
    if (route === "preview" && method === "GET") {
      if (!preview) return json(res, 501, { error: "no_preview_cache" });
      return json(res, 200, await stage.previewList(url));
    }
    if (parts[2] === "preview" && parts.length === 4 && ["GET", "HEAD"].includes(method)) return stage.previewFile(req, res, parts[3]);
    if (route === "board" && ["GET", "HEAD"].includes(method)) return stage.boardPage(req, res, url);
    if (route === "board-data" && ["GET", "HEAD"].includes(method)) return stage.boardData(req, res, url);
    if (route === "board-shot" && ["GET", "HEAD"].includes(method)) return stage.boardShot(req, res, url);
    if (route === "library" && method === "GET") { agentService.libraryWarm?.(); return json(res, 200, libraryCatalog()); }
    if (route === "library-sample" && method === "GET") {
      const sample = await agentService.librarySample(url.searchParams.get("kind") ?? "", url.searchParams.get("name") ?? "");
      return json(res, 200, sample ?? { document: null });
    }
    if (route === "library-still" && method === "GET") {
      const png = await agentService.libraryStill(url.searchParams.get("kind") ?? "", url.searchParams.get("name") ?? "");
      if (!png) throw httpError(404, "This entry has no sample.");
      res.writeHead(200, { "Content-Type": "image/png", "Content-Length": png.length, "Cache-Control": "private, max-age=3600", "X-Content-Type-Options": "nosniff" });
      return res.end(png);
    }
    if (parts[2] === "seen" && parts.length === 5 && ["GET", "HEAD"].includes(method)) {
      const [, , , projectId, name] = parts;
      if (!PROJECT_ID.test(projectId) || !SEEN_FILE.test(name)) throw httpError(400, "That is not an image kino returned to the agent.");
      return sendFile(req, res, path.join(deps.agentDirectory, "out", encodeURIComponent(projectId), name), "image/png", true);
    }
    if (route === "turn" && method === "GET") return json(res, 200, await turnReview(url));
    if (parts[2] === "judge" && parts.length === 5 && ["GET", "HEAD"].includes(method)) {
      if (!PROJECT_ID.test(parts[3]) || !/^J\d+-\d{2}-[12]\.jpg$/.test(parts[4])) throw httpError(400, "That is not a judge picture.");
      return sendFile(req, res, path.join(deps.agentDirectory, "judge", encodeURIComponent(parts[3]), parts[4]), "image/jpeg", true);
    }
    if (parts[2] === "try" && parts.length === 5 && ["GET", "HEAD"].includes(method)) {
      if (!PROJECT_ID.test(parts[3]) || !/^T\d+-[A-D]\.(mp4|m4a)$/.test(parts[4])) throw httpError(400, "That is not a try clip.");
      return sendFile(req, res, path.join(deps.agentDirectory, "try", encodeURIComponent(parts[3]), parts[4]), parts[4].endsWith(".m4a") ? "audio/mp4" : "video/mp4");
    }
    if (parts[2] === "picks" && parts.length === 5 && ["GET", "HEAD"].includes(method)) {
      const file = /^P\d+$/.test(parts[3]) && agentService.picks ? await agentService.picks.file(parts[3], parts[4]) : null;
      if (!file) throw httpError(404, "That pair is not waiting.");
      return sendFile(req, res, file.path, file.type);
    }
    if (parts[2] === "inspire" && ["GET", "HEAD"].includes(method)) {
      const handled = await sendInspireAsset(req, res, parts);
      if (handled !== false) return handled;
    }
    if (route === "lanes" && method === "GET") {
      const projectId = url.searchParams.get("project");
      const sceneId = url.searchParams.get("scene");
      if (!PROJECT_ID.test(projectId ?? "") || !sceneId || !NODE_ID.test(sceneId)) throw httpError(400, "Choose a project and a scene.");
      await projectRecord(projectId);
      try { return json(res, 200, await agentService.lanes(projectId, sceneId)); }
      catch (error) { if (error?.code === "not_found") throw httpError(404, error.message); throw error; }
    }
    if (parts[2] === "renders" && parts.length === 5 && parts[4] === "file" && ["GET", "HEAD"].includes(method)) {
      const job = (await agentService.renderJobs()).find((entry) => entry.id === parts[3]);
      if (!job?.path) throw httpError(404, "That render has no finished file.");
      res.setHeader("Content-Disposition", attachmentName(path.basename(job.path)));
      return sendFile(req, res, job.path, RENDER_MIME_BY_FORMAT[job.format] ?? "application/octet-stream");
    }
    if (parts[2] === "renders" && parts.length === 5 && parts[4] === "where" && method === "GET") {
      const job = (await agentService.renderJobs()).find((entry) => entry.id === parts[3]);
      if (!job?.path) throw httpError(404, "That render has no finished file.");
      return json(res, 200, { path: job.path });
    }
    if (parts[2] === "renders" && parts.length === 5 && parts[4] === "poster" && ["GET", "HEAD"].includes(method)) {
      return sendPoster(req, res, (signal) => posters.render(parts[3], { signal }), "That render has no poster.");
    }
    if (route === "project-poster" && ["GET", "HEAD"].includes(method)) {
      const projectId = url.searchParams.get("project") ?? "";
      if (!PROJECT_ID.test(projectId)) throw httpError(400, "Choose a project.");
      return sendPoster(req, res, (signal) => posters.project(projectId, Number(url.searchParams.get("rev")) || 0, { signal }), "That project has no poster yet.");
    }
    if (route === "review-key" && method === "POST") {
      if (req.headers["sec-fetch-site"] !== "same-origin" || !req.headers.origin) throw httpError(403, "Review keys are given to the dashboard window only.");
      return json(res, 200, { key: dashboard.mintReviewKey() });
    }
    if (route === "settings" && method === "GET") return json(res, 200, { settings: dashboard.settings() });
    if (route === "crew" && method === "GET") return json(res, 200, { crew: await crewCall(() => crew.view()) });
    if (parts[2] === "crew" && parts.length === 5 && parts[4] === "log" && method === "GET") {
      const member = await crewCall(() => crew.member(parts[3]));
      if (!member?.launched || !launcher) throw httpError(404, "kino did not start that agent, so it has no log.");
      return json(res, 200, { id: member.id, ...(await launcher.log(member.id)) });
    }
    if (route === "cache" && method === "GET") return json(res, 200, { cache: await frameCache.usage(), renderCache: await renderCacheUsage(),
      previewCache: deps.previewCache ? await deps.previewCache.usage() : null });
    if (route === "render/devices" && method === "GET") return json(res, 200, await renderDevices(url.searchParams.get("refresh") === "1"));
    if ((route === "agents" || route === "readiness") && method === "GET" && deps.ready) {
      const fresh = url.searchParams.get("fresh") === "1";
      const [apps, tools] = await Promise.all([
        deps.ready.all({ fresh }),
        deps.ready.tools ? deps.ready.tools({ fresh }) : Promise.resolve(null),
      ]);
      return json(res, 200, {
        agents: apps.map(({ kind, label, state, version, signIn, installUrl }) => ({ kind, label, state, version, signIn, installUrl })),
        ...(tools ? { tools } : {}),
      });
    }
    if (route === "channel-sent" && method === "POST") {
      const input = await body(req, 4 * 1024);
      await projectRecord(input?.project);
      const note = await agentState.update(input.project, (state) => {
        const found = state.notes.find((entry) => entry.id === input.note);
        if (found) found.channelAt = new Date().toISOString();
        return found ? structuredClone(found) : null;
      });
      if (note) dashboard.publish({ type: "note", projectId: input.project, note });
      return json(res, 200, { note });
    }
    // Everything below changes state: the window's review key is required.
    if (method !== "POST" && method !== "PUT") throw httpError(404, "This dashboard endpoint could not be found.");
    requireReview(req);
    if (route === "point" && method === "POST") {
      const input = await body(req, 16 * 1024);
      const record = await projectRecord(input?.project);
      if (input.range != null && !record.document.scenes.some((scene) => scene.id === input.sceneId)) throw httpError(400, "A time range needs sceneId, a scene of this project.");
      const codes = await agentState.update(input.project, (state) => (state.codes = assignCodes(state.codes, record.document)));
      dashboard.point(input.project, input, { codes });
      return json(res, 200, { pointing: dashboard.pointing(input.project) });
    }
    if (parts[2] === "act" && parts.length === 4) {
      const { quiet, ...input } = (await body(req, 1024 * 1024)) ?? {};
      const run = () => agentService.call(parts[3], input, { by: "you", client: "dashboard", reviewed: true, keepCurrent: true, quiet: quiet === true });
      return json(res, 200, await (quiet === true ? lowPriorityRender(run) : run()));
    }
    if (route === "undo" && method === "POST") return json(res, 200, await undo(await body(req, 16 * 1024)));
    if (parts[2] === "approvals" && parts.length === 4 && method === "POST")
      return json(res, 200, { approval: await answerApproval(parts[3], (await body(req, 16 * 1024)) ?? {}) });
    if (route === "stops" && method === "POST") return json(res, 200, await stops(await body(req, 16 * 1024)));
    if (route === "recording/stop" && method === "POST") {
      if (!deps.recorder) throw httpError(404, "This kino cannot record the screen.");
      const stopped = await deps.recorder.stopByPerson();
      return json(res, 200, { stopped: stopped ? { src: stopped.src, seconds: stopped.seconds } : null });
    }
    if (route === "hold" && method === "POST") {
      const input = await body(req, 16 * 1024);
      const was = dashboard.hold().on;
      const hold = await dashboard.setHold(input?.on === true, input?.note);
      if (was !== hold.on) crew?.holdAll(hold.on);
      return json(res, 200, { hold });
    }
    if ((route === "resume" || route === "resume/stop") && method === "POST" && deps.resume) {
      const input = (await body(req, 4 * 1024)) ?? {};
      const record = await projectRecord(input.project);
      const id = record.document.id;
      const start = route === "resume" && input.start === true && Boolean(deps.chat);
      if (start || await deps.chat?.resumeView(id)) {
        if (route === "resume") return json(res, 200, { resume: await mapServiceError(() => deps.chat.again(id, { start })) });
        await deps.chat.stop(id);
        return json(res, 200, { resume: await deps.chat.resumeView(id) });
      }
      return json(res, 200, { resume: route === "resume" ? await deps.resume.start(id) : await deps.resume.stop(id) });
    }
    if ((route === "chat" || route === "chat/stop") && method === "POST" && deps.chat) {
      const input = (await body(req, 32 * 1024)) ?? {};
      const record = input.project == null ? null : await projectRecord(input.project);
      const id = record ? record.document.id : null;
      if (route === "chat/stop") return json(res, 200, { chat: await deps.chat.stop(id, input.chat ?? null) });
      const mediaIds = Array.isArray(input.mediaIds) ? input.mediaIds.filter((entry) => typeof entry === "string").slice(0, 50) : null;
      let spec = input.spec && typeof input.spec === "object" && !Array.isArray(input.spec) ? input.spec : null;
      if (!spec && record?.document?.scenes?.[0]) {
        const firstScene = record.document.scenes[0];
        spec = { width: firstScene.width, height: firstScene.height, fps: projectFps(record.document) };
      }
      return json(res, 200, { chat: await mapServiceError(() => deps.chat.send({
        project: id, chat: input.chat ?? null, text: input.text, app: input.app ?? null, fresh: input.fresh === true,
        ...(mediaIds?.length ? { mediaIds } : {}), ...(spec ? { spec } : {}),
      })) });
    }
    if (parts[2] === "crew") return crewRoute(req, res, parts.slice(2).join("/"), method);
    if (route === "settings" && method === "PUT") {
      const before = dashboard.settings();
      const settings = await dashboard.updateSettings(await body(req, 16 * 1024));
      if (JSON.stringify(stopRules(before.approvals, before.limits)) !== JSON.stringify(stopRules(settings.approvals, settings.limits))) await settleStops();
      if (settings.compute.frameCacheMegabytes !== before.compute.frameCacheMegabytes) await frameCache.limit(settings.compute.frameCacheMegabytes * 1024 * 1024);
      if (renderCache && settings.compute.renderCacheMegabytes !== before.compute.renderCacheMegabytes) await renderCache.limit(settings.compute.renderCacheMegabytes * 1024 * 1024);
      if (deps.previewCache && settings.compute.previewCacheMegabytes !== before.compute.previewCacheMegabytes) await deps.previewCache.limit(settings.compute.previewCacheMegabytes * 1024 * 1024);
      if (settings.compute.previewCache !== before.compute.previewCache) preview?.refresh();
      return json(res, 200, { settings });
    }
    if (route === "cache/clear" && method === "POST") {
      await frameCache.clear();
      stage.clear();
      audioMix.clear();
      return json(res, 200, { cache: await frameCache.usage() });
    }
    if (route === "render-cache/clear" && method === "POST") {
      if (!renderCache) throw httpError(404, "This server has no render cache.");
      const { removed, inUse } = await renderCache.clear();
      return json(res, 200, { renderCache: await renderCache.usage(), removed, inUse });
    }
    throw httpError(404, "This dashboard endpoint could not be found.");
  }

  return { handle, agentSlice, preview, answerApproval };
}
