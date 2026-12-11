// Stage frame rendering, thumbnail low-priority queue, preview segments, and storyboard routes
// for the dashboard (/api/dashboard/frame, frame-keys, preview, board, board-data, board-shot).
import { expandComponents } from "../engine/linkedComponents.js";
import { sceneKey } from "./agent/look.mjs";
import { ensureDocumentFonts } from "./font-selection.mjs";
import { httpError, requestAbort } from "./http-utils.mjs";
import { createPreviewScheduler } from "./preview-scheduler.mjs";
import { lowPriorityRender } from "./render-activity.mjs";

const PREPARED_KEPT = 24;
const LOW_QUEUE_MAX = 64;

export function createDashboardStage({
  store, agentService, dashboard, look, loadFonts, fontCatalog, mediaRoot, sendFile,
  previewCache, previewEnabled, renderSettings, projectRecord, NODE_ID,
}) {
  const prepared = new Map();

  async function preparedScene(projectId, revision, document, sceneId) {
    const key = `${projectId}\n${revision}\n${sceneId}`;
    if (prepared.has(key)) {
      const value = prepared.get(key);
      prepared.delete(key);
      prepared.set(key, value);
      return value;
    }
    const fonts = await loadFonts();
    await ensureDocumentFonts(document, fontCatalog, { allowMissing: true, fonts });
    const scene = expandComponents(document, sceneId, { fonts });
    const value = { scene, fonts, key: sceneKey(scene, fonts) };
    prepared.set(key, value);
    while (prepared.size > PREPARED_KEPT) prepared.delete(prepared.keys().next().value);
    return value;
  }

  const preview = previewCache ? createPreviewScheduler({
    cache: previewCache, mediaRoot, enabled: previewEnabled, renderSettings,
    project: (id) => store.getProject(id),
    projectIds: async () => (await store.listProjects()).map((project) => project.id),
    prepare: preparedScene,
    publish: (event) => dashboard.publish(event),
  }) : null;
  if (preview) dashboard.onEvent((event) => { if (event.type === "document" && event.projectId) preview.changed(event.projectId); });

  function revParam(url, record) {
    const rev = url.searchParams.has("rev") ? Number(url.searchParams.get("rev")) : null;
    if (rev !== null && (!Number.isSafeInteger(rev) || rev < 1 || rev > record.revision))
      throw httpError(400, "rev is a saved revision of this project.");
    return rev;
  }

  async function revisionDocument(url, projectId, record, sceneId) {
    const rev = revParam(url, record);
    const revision = rev ?? record.revision;
    const document = revision === record.revision ? record.document : await store.getProjectRevision(projectId, revision);
    if (!document) throw httpError(404, `rev ${revision} is no longer kept.`);
    if (!document.scenes.some((scene) => scene.id === sceneId)) throw httpError(404, `That scene is not in rev ${revision}.`);
    return { rev, revision, document };
  }

  async function boardRead(read) {
    try { return await read(); }
    catch (error) {
      if (error?.code === "not_found") throw httpError(404, error.message);
      if (error?.code === "bad_input") throw httpError(400, error.message);
      throw error;
    }
  }

  async function previewList(url) {
    if (!preview) throw httpError(501, "no_preview_cache");
    const projectId = url.searchParams.get("project");
    const record = await projectRecord(projectId);
    const sceneId = url.searchParams.get("scene");
    if (!sceneId || !NODE_ID.test(sceneId)) throw httpError(400, "Choose a scene.");
    if (url.searchParams.get("playing") === "1") preview.touch();
    const { revision, document } = await revisionDocument(url, projectId, record, sceneId);
    const time = Number(url.searchParams.get("t") ?? 0);
    return preview.list(projectId, sceneId, { revision, document, time, away: url.searchParams.get("away") === "1" });
  }

  async function previewFile(req, res, name) {
    const key = /^([a-f0-9]{64})\.mp4$/.exec(name ?? "")?.[1];
    const file = preview && key ? await preview.file(key) : null;
    if (!file) throw httpError(404, "That preview segment is not ready.");
    preview.touch();
    try { return await sendFile(req, res, file, "video/mp4", true); }
    catch (error) { if (error?.code === "ENOENT") throw httpError(404, "That preview segment is not ready."); throw error; }
  }

  // Stage frames come first; low=1 thumbnails run one at a time while no stage frame draws.
  let framesDrawing = 0;
  let lowDrawing = false;
  const lowWaiting = [];
  const nextLow = () => {
    if (framesDrawing || lowDrawing || !lowWaiting.length) return;
    lowDrawing = true;
    lowWaiting.shift().start();
  };
  const lowTurn = (signal) => {
    if (signal?.aborted) return Promise.resolve(false);
    if (!framesDrawing && !lowDrawing && !lowWaiting.length) {
      lowDrawing = true;
      return Promise.resolve(true);
    }
    if (lowWaiting.length >= LOW_QUEUE_MAX) return Promise.reject(httpError(503, "Too many thumbnail requests waiting."));
    return new Promise((resolve) => {
      const entry = {
        start() {
          signal?.removeEventListener("abort", onAbort);
          resolve(true);
        },
      };
      const onAbort = () => {
        const index = lowWaiting.indexOf(entry);
        if (index >= 0) lowWaiting.splice(index, 1);
        resolve(false);
      };
      signal?.addEventListener("abort", onAbort, { once: true });
      lowWaiting.push(entry);
    });
  };

  async function frame(req, res, url) {
    const gone = requestAbort(res);
    try {
      const projectId = url.searchParams.get("project");
      const record = await projectRecord(projectId);
      const sceneId = url.searchParams.get("scene");
      const time = Number(url.searchParams.get("t") ?? 0);
      const width = Math.round(Number(url.searchParams.get("w") ?? 960));
      const low = url.searchParams.get("low") === "1";
      if (!sceneId || !NODE_ID.test(sceneId)) throw httpError(400, "Choose a scene.");
      if (!Number.isFinite(time) || time < 0) throw httpError(400, "t is seconds from the start of the scene.");
      if (!Number.isFinite(width) || width < 64 || width > 1920) throw httpError(400, "w is a width from 64 to 1920 pixels.");
      const { rev, revision, document } = await revisionDocument(url, projectId, record, sceneId);
      let tookLow = false;
      if (low) {
        tookLow = await lowTurn(gone.signal);
        if (!tookLow) return;
      } else framesDrawing += 1;
      let result;
      const started = Date.now();
      try {
        if (gone.signal.aborted || req.destroyed || res.destroyed) return;
        const scene = await preparedScene(projectId, revision, document, sceneId);
        const draw = () => look.frame(scene, Math.min(time, scene.scene.duration), width, undefined, { signal: gone.signal });
        result = low ? await lowPriorityRender(draw) : await draw();
      } catch (error) {
        if (gone.signal.aborted) return;
        throw error;
      } finally {
        if (low) { if (tookLow) lowDrawing = false; }
        else framesDrawing -= 1;
        nextLow();
      }
      const etag = `"${result.key}"`;
      const kept = rev !== null || url.searchParams.get("k") === result.key;
      const headers = {
        ETag: etag,
        "Cache-Control": kept ? "private, max-age=31536000, immutable" : "no-cache",
        "X-Content-Type-Options": "nosniff",
        "X-Frame-Rev": String(revision),
        "X-Frame-Cached": result.cached ? "1" : "0",
        "X-Frame-Ms": String(Date.now() - started),
      };
      if (req.headers["if-none-match"] === etag) { res.writeHead(304, headers); res.end(); return; }
      res.writeHead(200, { ...headers, "Content-Type": "image/png", "Content-Length": result.png.length });
      res.end(result.png);
    } finally {
      gone.dispose();
    }
  }

  async function frameKeys(url) {
    const projectId = url.searchParams.get("project");
    const record = await projectRecord(projectId);
    const sceneId = url.searchParams.get("scene");
    const width = Math.round(Number(url.searchParams.get("w") ?? 960));
    const times = String(url.searchParams.get("t") ?? "").split(",").filter(Boolean).map(Number);
    if (!sceneId || !NODE_ID.test(sceneId)) throw httpError(400, "Choose a scene.");
    if (!Number.isFinite(width) || width < 64 || width > 1920) throw httpError(400, "w is a width from 64 to 1920 pixels.");
    if (!times.length || times.length > 200 || times.some((time) => !Number.isFinite(time) || time < 0))
      throw httpError(400, "t is 1 to 200 times in seconds, comma separated.");
    const { revision, document } = await revisionDocument(new URL("http://kino/"), projectId, record, sceneId);
    const scene = await preparedScene(projectId, revision, document, sceneId);
    const keys = [];
    for (const time of times) keys.push(await look.frameKey(scene, Math.min(time, scene.scene.duration), width));
    return { revision, keys };
  }

  async function boardPage(req, res, url) {
    const projectId = url.searchParams.get("project");
    const record = await projectRecord(projectId);
    const rev = revParam(url, record);
    const page = url.searchParams.has("page") ? Number(url.searchParams.get("page")) : 1;
    const result = await boardRead(() => agentService.boardPage(projectId, { rev, page }));
    res.writeHead(200, {
      "Content-Type": "image/png", "Content-Length": result.png.length,
      "Cache-Control": rev !== null ? "private, max-age=31536000, immutable" : "no-cache",
      "X-Content-Type-Options": "nosniff", "X-Board-Pages": String(result.pages),
    });
    res.end(req.method === "HEAD" ? undefined : result.png);
  }

  async function boardData(req, res, url) {
    const projectId = url.searchParams.get("project");
    const record = await projectRecord(projectId);
    const stop = url.searchParams.get("stop");
    if (stop !== null && url.searchParams.has("rev")) throw httpError(400, "Send stop or rev, not both.");
    const rev = revParam(url, record);
    const data = await boardRead(() => agentService.boardData(projectId, { stop, rev }));
    const payload = JSON.stringify(data);
    res.writeHead(200, { "Content-Type": "application/json; charset=utf-8", "Cache-Control": "no-cache", "X-Content-Type-Options": "nosniff", "Content-Length": Buffer.byteLength(payload) });
    res.end(req.method === "HEAD" ? undefined : payload);
  }

  async function boardShot(req, res, url) {
    const projectId = url.searchParams.get("project");
    const record = await projectRecord(projectId);
    const rev = revParam(url, record);
    if (rev === null) throw httpError(400, "rev is a saved revision of this project.");
    const input = { rev, shot: url.searchParams.get("shot") ?? "", part: url.searchParams.get("part"), width: Number(url.searchParams.get("w")) };
    const { png } = await boardRead(() => agentService.boardShot(projectId, input));
    res.writeHead(200, { "Content-Type": "image/png", "Content-Length": png.length, "Cache-Control": "private, max-age=31536000, immutable", "X-Content-Type-Options": "nosniff" });
    res.end(req.method === "HEAD" ? undefined : png);
  }

  return {
    preparedScene, preview, revisionDocument, previewList, previewFile, frame, frameKeys, boardPage, boardData, boardShot,
    clear: () => prepared.clear(),
  };
}
