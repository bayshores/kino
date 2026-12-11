import { mkdir } from "node:fs/promises";
import path from "node:path";

// A frame is drawn at most this many times: once more, by another worker, after the worker drawing
// it stopped or ran out of time: one retry is enough when a worker crashes.
const MAX_DRAWS = 2;
// An export starts at most this many workers in place of ones that stopped, so an export whose
// workers keep stopping ends instead of starting Electron again for frame after frame.
const MAX_NEW_WORKERS = 8;

// One or several workers that draw frames at the same time. Each request waits in one queue and
// goes to the first worker that is free, so answers can come back in another order than requests
// (export-raster.mjs orderedFrames puts frames back in order for FFmpeg).
//
// The first worker is already ready; the others start now and join when ready. One that cannot
// start is left out. A worker that stops for a retryable reason (crash, renderer gone, timeout)
// is left out and its frame goes back to the front of the queue for another worker. When no worker
// is left, a new one starts (at most MAX_NEW_WORKERS for the export). A frame that fails that way
// a second time (MAX_DRAWS), or any non-retryable stop, fails every worker with that reason.
export function createChromiumRasterPool(first, options, dependencies, { startClient, abortError }) {
  const { directory, signal, mediaDirectory, graphics, graphicsKey, workers: count, claim, onWorkerStopped } = options;
  const workers = [];
  const clients = [first.client];
  const queue = [];
  let failure = null;
  let closing = false;
  // Workers asked for that are not ready yet and have not failed to start.
  let starting = 0;
  // Workers started in place of ones that stopped, and the folder number of the next worker.
  let newWorkers = 0;
  let nextFolder = 1;
  // Why the last worker that stopped did, for the error when no new worker can take its place.
  let lastStop = null;
  // The most workers that were ready at the same time (one started in place of a stopped one
  // does not add to it), for the answer's "N frames at once".
  let mostAtOnce = 0;

  function fail(reason) {
    if (failure) return;
    failure = reason instanceof Error ? reason : new Error("Chromium rasterizer is closed.");
    signal?.removeEventListener("abort", onAbort);
    for (const request of queue.splice(0)) request.reject(failure);
    for (const client of clients) void client.stop(failure);
  }
  const onAbort = () => fail(abortError(signal?.reason));
  const live = () => workers.filter((worker) => !worker.client.closing);

  function add(client, handle) {
    const worker = { client, handle, busy: false, request: null, reported: false };
    client.onStop = (reason) => stopped(worker, reason);
    workers.push(worker);
    mostAtOnce = Math.max(mostAtOnce, live().length);
  }

  // A worker has stopped. Its frame, when it was drawing one, comes back through drawFailed (just
  // before or just after this), which also reports it.
  function stopped(worker, reason) {
    if (closing || failure) return;
    if (!reason?.retryable) return fail(reason);
    lastStop = reason;
    if (!worker.request && !worker.reported) {
      worker.reported = true;
      onWorkerStopped?.({ reason, label: null });
    }
    dispatch();
  }

  function dispatch() {
    if (closing || failure) return;
    for (const worker of workers) {
      if (!queue.length) return;
      if (worker.busy || worker.client.closing) continue;
      draw(worker, queue.shift());
    }
    // Frames are waiting and no worker is left to draw them: start a new one.
    if (queue.length && starting === 0 && live().length === 0) replace();
  }

  function draw(worker, request) {
    worker.busy = true;
    worker.request = request;
    request.draws += 1;
    const render = request.pixels ? worker.handle.renderPixels : worker.handle.render;
    render(request.svg, request.width, request.height, { label: request.label, draft: request.draft })
      .then(request.resolve, (error) => drawFailed(worker, request, error))
      .finally(() => {
        worker.busy = false;
        worker.request = null;
        dispatch();
      });
  }

  function drawFailed(worker, request, error) {
    if (failure) return request.reject(failure);
    if (closing || !error?.retryable) return request.reject(error);
    if (request.draws >= MAX_DRAWS) {
      const final = new Error(`${error.message.slice(0, 440)} This was the frame's second try, on another worker.`);
      fail(final);
      return request.reject(final);
    }
    lastStop = error;
    // A worker that answered that the frame did not show in time is still running: it stops too.
    if (!worker.client.closing) void worker.client.stop(error);
    worker.reported = true;
    onWorkerStopped?.({ reason: error, label: request.label ?? null });
    // .finally() above calls dispatch(), which gives it to another worker or starts a new one.
    queue.unshift(request);
  }

  // Starts a worker in a folder of its own. `replacing`: it takes the place of workers that stopped.
  function start(replacing) {
    starting += 1;
    const folder = path.join(directory, `worker-${nextFolder++}`);
    // Called once if the worker will not draw. `started`: its Electron was started, and it gives
    // back its place in the claim itself.
    const gaveUp = (error, started) => {
      starting -= 1;
      if (!started && !replacing) claim?.(1);
      if (closing || failure) return;
      // A pool draws with the workers it has; when none is left to take a stopped one's place,
      // the export ends.
      if (replacing) fail(new Error(`${(lastStop?.message ?? "A Chromium raster worker stopped.").slice(0, 300)} A new worker could not start: ${String(error?.message).slice(0, 150)}`));
      else dispatch();
    };
    void mkdir(folder, { recursive: true, mode: 0o700 }).then(() => {
      if (closing || failure) return gaveUp(null, false);
      const { client, ready } = startClient({ directory: folder, signal, mediaDirectory, graphics, extra: true, claim: replacing ? undefined : claim }, dependencies);
      clients.push(client);
      ready.then((handle) => {
        starting -= 1;
        // A worker that became ready after a cancel or close was stopped with the others.
        if (closing || failure) return;
        add(client, handle);
        dispatch();
      }, (error) => gaveUp(error, true));
    }, (error) => gaveUp(error, false));
  }

  function replace() {
    if (newWorkers >= MAX_NEW_WORKERS) {
      return fail(new Error(`${(lastStop?.message ?? "Chromium raster workers stopped.").slice(0, 400)} ${MAX_NEW_WORKERS} new workers had already been started for this export.`));
    }
    newWorkers += 1;
    start(true);
  }

  add(first.client, first.handle);
  if (signal) signal.addEventListener("abort", onAbort, { once: true });
  if (signal?.aborted) {
    onAbort();
  } else {
    for (let number = 1; number < count; number += 1) start(false);
  }

  const render = (pixels) => (svg, width, height, { label, draft } = {}) => {
    if (closing) return Promise.reject(new Error("Chromium rasterizer is closed."));
    if (failure) return Promise.reject(failure);
    return new Promise((resolve, reject) => {
      queue.push({ svg, width, height, pixels, label, draft, draws: 0, resolve, reject });
      dispatch();
    });
  };

  return {
    render: render(false),
    renderPixels: render(true),
    mediaUrl: (file) => first.handle.mediaUrl(file),
    // The graphics setting, KINO_RASTER_GPU, the card variables and whether the display is WSLg's
    // (render-devices.mjs graphicsCacheInput): frames drawn with another are not the same pixels,
    // so frame caches keep them apart.
    graphicsKey,
    // How many workers draw now or are starting (export keeps one frame more than this in hand).
    get workers() { return live().length + starting; },
    // The renderers' memory (KB) added up over the workers: after their last frames (the workers
    // still running) and the most (every worker). `workers`: the most that drew at once.
    memory: () => {
      const all = workers.map((worker) => ({ ...worker.handle.memory(), live: !worker.client.closing }));
      const addField = (key, entries = all) => (entries.some((entry) => entry[key] != null) ? entries.reduce((sum, entry) => sum + (entry[key] ?? 0), 0) : null);
      return { frames: addField("frames") ?? 0, rendererKB: addField("rendererKB", all.filter((entry) => entry.live)), peakRendererKB: addField("peakRendererKB"), workers: mostAtOnce };
    },
    // What the workers drew with, each different renderer once ({ renderer, card }, in the order
    // the workers became ready; a worker that did not say gives renderer null).
    renderers: () => {
      const seen = [];
      for (const worker of workers) {
        const drawing = worker.handle.drawing?.() ?? { renderer: null, card: null };
        if (!seen.some((entry) => entry.renderer === drawing.renderer)) seen.push(drawing);
      }
      return seen;
    },
    close: async () => {
      closing = true;
      signal?.removeEventListener("abort", onAbort);
      for (const request of queue.splice(0)) request.reject(new Error("Chromium rasterizer is closed."));
      // A worker that is still starting is stopped too (its folder must be free to delete).
      for (let settled = 0; settled < clients.length;) {
        settled = clients.length;
        await Promise.all(clients.map((client) => client.close()));
      }
    },
  };
}
