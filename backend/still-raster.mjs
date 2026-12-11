// The Chromium raster worker that still frames share: timeline thumbnails, stage frames, look
// frames and the check's frames (export.mjs renderStills, renderSceneFrames and a PNG or JPEG
// exportScene). Starting Electron for each of them cost about 0.44 CPU s, its first frame 0.07 and
// each frame after 0.015 (measured 2026-11-22 on a Mac, 480x270 frames): starting was most of the
// cost, and an agent's edit made the dashboard's quiet check start about 8 of them.
//
// There are two workers at most: one for frames somebody waits for, at normal priority, and one
// for background work (inBackground, lowPriorityRender: thumbnails and the quiet check), started
// at low priority (render-activity.mjs lowerIfBackground). Each still call takes a lease that
// draws with its own picture folder (raster protocol `media`); the worker draws one frame at a
// time. Its limits:
// - STILL_JOBS_PER_WORKER still calls, then it starts afresh at the next call;
// - STILL_MEMORY_KB of page renderer memory after a call, then the same;
// - STILL_IDLE_MS without a call, then it quits: a resting worker still costs about 0.037 CPU s
//   a second (raster-worker.cjs rest), so 10 s of rest is about one start;
// - a worker that crashed or ran out of time is left, and its frame drawn once more by a new one.
// It quits with the server: its input closes (raster-worker.cjs quits then, and checks for its
// parent every few seconds), and the server's exit stops it too.
import { abortError, mediaLink, rasterGraphics, startSharedRasterClient } from "./chromium-raster.mjs";
import { isBackground } from "./render-activity.mjs";
import { makeTempFolder, removeTempFolder } from "./temp-folders.mjs";

export const STILL_JOBS_PER_WORKER = 200;
export const STILL_MEMORY_KB = 1024 * 1024;
export const STILL_IDLE_MS = 10_000;

// "normal" and "low": the worker of each kind, while it runs.
const workers = new Map();
// How many still workers this process started (tests read it).
export const stillWorkerStarts = { count: 0 };

let exitHooked = false;
function hookExit() {
  if (exitHooked) return;
  exitHooked = true;
  process.once("exit", () => {
    for (const entry of workers.values()) {
      try { entry.client.child?.kill("SIGTERM"); } catch { /* it ended already */ }
    }
  });
}

function retire(entry) {
  if (entry.retired) return;
  entry.retired = true;
  clearTimeout(entry.idleTimer);
  if (workers.get(entry.kind) === entry) workers.delete(entry.kind);
  void entry.client.stop().finally(() => removeTempFolder(entry.directory));
}

function worn(entry) {
  const memory = entry.client.memory?.rendererKB ?? 0;
  return entry.jobs >= STILL_JOBS_PER_WORKER || memory > STILL_MEMORY_KB;
}

// The running worker of `kind` for these graphics, or a new one.
function workerFor(kind, graphics, graphicsKey) {
  let entry = workers.get(kind);
  if (entry && (entry.client.closing || entry.graphicsKey !== graphicsKey || (entry.leases === 0 && worn(entry)))) {
    retire(entry);
    entry = null;
  }
  if (entry) return entry;
  hookExit();
  entry = { kind, graphicsKey, leases: 0, jobs: 0, idleTimer: null, retired: false, directory: null, client: null };
  // The client exists at once (so retire can stop it); its folder is made first.
  let started;
  const folder = makeTempFolder("kino-still-raster-");
  entry.ready = folder.then((directory) => {
    entry.directory = directory;
    if (entry.retired) throw new Error("Chromium rasterizer is closed.");
    started = startSharedRasterClient({ directory, graphics });
    entry.client = started.client;
    stillWorkerStarts.count += 1;
    return started.ready;
  });
  entry.client = { closing: false, memory: null, stop: async () => { await entry.ready.catch(() => {}); await started?.client.stop(); }, dropWaiting() {}, child: null };
  entry.ready.catch(() => retire(entry));
  workers.set(kind, entry);
  return entry;
}

function release(entry) {
  entry.leases -= 1;
  if (entry.leases > 0 || entry.retired) return;
  if (worn(entry)) return retire(entry);
  entry.idleTimer = setTimeout(() => { if (entry.leases === 0) retire(entry); }, STILL_IDLE_MS);
  entry.idleTimer.unref?.();
}

// Waits for `promise`, or rejects when `signal` aborts first.
function untilAborted(promise, signal) {
  if (!signal) return promise;
  if (signal.aborted) return Promise.reject(abortError(signal.reason));
  return new Promise((resolve, reject) => {
    const onAbort = () => reject(abortError(signal.reason));
    signal.addEventListener("abort", onAbort, { once: true });
    promise.then(resolve, reject).finally(() => signal.removeEventListener("abort", onAbort));
  });
}

/**
 * A lease on the shared still worker for one still call, with the interface export.mjs uses of
 * createChromiumRasterizer: render, renderPixels, mediaUrl, memory, renderers, graphicsKey,
 * workers and close, plus renderBatch (check frames several at a time). `mediaDirectory` (absolute) is the call's picture folder; `graphics` the
 * dashboard's setting ("auto", "processor" or a card's name); `signal` cancels the call's frames.
 */
export async function stillRasterizer({ mediaDirectory, signal, graphics: setting = "auto" } = {}) {
  if (signal?.aborted) throw abortError(signal.reason);
  const kind = isBackground() ? "low" : "normal";
  const { graphics, graphicsKey } = await rasterGraphics(setting);
  let entry = workerFor(kind, graphics, graphicsKey);
  const take = (next) => { next.leases += 1; next.jobs += 1; clearTimeout(next.idleTimer); return next; };
  take(entry);
  let handle;
  try { handle = await untilAborted(entry.ready, signal); }
  catch (error) { release(entry); throw error; }
  const job = {};
  let closed = false;
  const onAbort = () => entry.client.dropWaiting((request) => request.job === job, abortError(signal.reason));
  signal?.addEventListener("abort", onAbort, { once: true });

  // Leaves a worker that stopped for a new one (another frame of this call may have done so).
  const moveFrom = async (used) => {
    if (used === entry) {
      retire(used);
      entry = take(workerFor(kind, graphics, graphicsKey));
      release(used);
    }
    handle = await untilAborted(entry.ready, signal);
  };
  // A frame, drawn once more by a new worker when this one crashed or ran out of time.
  // `kind`: "png", "pixels" or "batch" (several frames' pixels in one paint, chromium-raster.mjs renderBatch).
  const draw = (kind) => async (svg, width, height, options = {}) => {
    if (closed) throw new Error("Chromium rasterizer is closed.");
    if (signal?.aborted) throw abortError(signal.reason);
    if (entry.client.closing) await moveFrom(entry);
    const method = { png: "render", pixels: "renderPixels", batch: "renderBatch" }[kind];
    const once = () => untilAborted(handle[method](svg, width, height, { ...options, media: mediaDirectory, job }), signal);
    const used = entry;
    try { return await once(); }
    catch (error) {
      if (!error?.retryable || closed || signal?.aborted) throw error;
      await moveFrom(used);
      return await once();
    }
  };
  return {
    render: draw("png"),
    renderPixels: draw("pixels"),
    renderBatch: draw("batch"),
    mediaUrl: (file) => mediaLink(mediaDirectory, file),
    memory: () => ({ ...handle.memory(), workers: 1 }),
    renderers: () => [handle.drawing()],
    graphicsKey,
    workers: 1,
    close: async () => {
      if (closed) return;
      closed = true;
      signal?.removeEventListener("abort", onAbort);
      entry.client.dropWaiting((request) => request.job === job, new Error("Chromium rasterizer is closed."));
      release(entry);
    },
  };
}

/** Stops every still worker now (tests, and a server that shuts down). */
export async function stopStillWorkers() {
  const entries = [...workers.values()];
  for (const entry of entries) retire(entry);
  await Promise.all(entries.map((entry) => entry.client.stop().catch(() => {})));
}
