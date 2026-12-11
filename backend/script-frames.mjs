// Draws the frames of script layers: each drawing module runs in an Electron script worker
// (desktop/script-worker.cjs), in its own sandboxed iframe with no network (engine/scriptRuntime.js),
// and each frame comes back as a PNG. Workers keep up to `maxSlots` (default 12) modules mounted in
// a bounded LRU cache so multi-script exports mount each layer once instead of remounting every
// batch. Distinct scripts running concurrently are affinity-routed across a lazy, bounded pool of
// workers (single-script work still starts only one worker).
import { spawn as nodeSpawn } from "node:child_process";
import { createHash } from "node:crypto";
import { cpus } from "node:os";
import path from "node:path";
import { SCRIPT_LIMITS, tooLongMessage } from "../engine/scriptRuntime.js";
import { endWithService } from "./child-exit.mjs";
import { resolveExecutable } from "./chromium-raster.mjs";
import { explainStartFailure, launchPath } from "./launch-files.mjs";
import { scriptLibrariesFor } from "./script-libraries.mjs";
import { lowerIfBackground } from "./render-activity.mjs";
import { makeTempFolder, removeTempFolder } from "./temp-folders.mjs";

const STARTUP_MS = 15_000;
// The worker times each mount and draw itself and answers "took too long". This process waits
// longer than that (the PNG may take a while after a big draw) before it stops the worker.
const BACKSTOP_MS = { setup: SCRIPT_LIMITS.setupMs + 15_000, draw: SCRIPT_LIMITS.drawMs + 25_000 };
const MAX_SCRIPT_LENGTH = 65_536;
const MAX_SIDE = 16384;
const MAX_PIXELS = 64_000_000;
const MAX_FRAMES = 100_000;
const MAX_IMAGE_BYTES = 48 * 1024 * 1024;
// Images and models together: base64 makes them 4/3 larger, and with the library text (about
// 0.9 MB) the request stays under the worker's 96 MB line limit.
const MAX_INPUT_BYTES = 68 * 1024 * 1024;
const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const DEFAULT_MAX_SLOTS = 12;
const MAX_SLOTS_CAP = 16;
const MAX_WORKERS_CAP = 8;

function defaultWorkerCount() {
  return Math.min(4, Math.max(1, Math.floor(cpus().length / 4)));
}

function clampWhole(value, fallback, maximum) {
  if (value === undefined) return fallback;
  if (!Number.isSafeInteger(value) || value < 1) throw new RangeError(`Expected a whole number of at least 1, got ${value}.`);
  return Math.min(maximum, value);
}

function abortError(signal) {
  const error = new Error("Script frames were cancelled.");
  error.name = "AbortError";
  error.cause = signal?.reason;
  return error;
}

// The checks on what render() is given; a mistake here is the caller's, so it throws.
function validate({ script, width, height, pixelRatio, frames, images, models, videos }) {
  if (videos != null && !(Array.isArray(videos) && videos.length === frames?.length)) throw new TypeError("videos must be an array with one entry per frame.");
  if (typeof script !== "string" || !script.trim() || script.length > MAX_SCRIPT_LENGTH) throw new TypeError(`The script must be text of at most ${MAX_SCRIPT_LENGTH} characters.`);
  if (!Number.isFinite(pixelRatio) || pixelRatio <= 0 || pixelRatio > 8) throw new RangeError("The pixel ratio must be a number above 0 and at most 8.");
  if (![width, height].every((side) => Number.isFinite(side) && side > 0)) throw new RangeError("The width and height must be numbers above 0.");
  const pixelWidth = Math.max(1, Math.round(width * pixelRatio)), pixelHeight = Math.max(1, Math.round(height * pixelRatio));
  if (pixelWidth > MAX_SIDE || pixelHeight > MAX_SIDE || pixelWidth * pixelHeight > MAX_PIXELS) throw new RangeError("A script frame may have at most 16384 pixels a side and 64 million pixels.");
  if (!Array.isArray(frames) || frames.length > MAX_FRAMES) throw new TypeError(`frames must be an array of at most ${MAX_FRAMES} frames.`);
  for (const frame of frames) {
    if (!frame || typeof frame !== "object" || !Number.isFinite(frame.time)) throw new TypeError("Each frame needs a time in seconds.");
  }
  let bytes = 0;
  for (const [key, value] of Object.entries(images ?? {})) {
    if (value != null && !(value instanceof Uint8Array)) throw new TypeError(`The image input "${key}" must be the bytes of a picture (a Buffer) or null.`);
    bytes += value?.length ?? 0;
  }
  if (bytes > MAX_IMAGE_BYTES) throw new RangeError("The image inputs may have at most 48 MB together.");
  for (const [key, value] of Object.entries(models ?? {})) {
    if (value != null && !(value instanceof Uint8Array)) throw new TypeError(`The model input "${key}" must be the bytes of a .glb or .riv file (a Buffer) or null.`);
    bytes += value?.length ?? 0;
  }
  // The mount request travels as one base64 line, which the worker takes up to 96 MB.
  if (bytes > MAX_INPUT_BYTES) throw new RangeError("The image and model inputs may have at most 68 MB together.");
  return { pixelWidth, pixelHeight };
}

// A PNG whose header says the size the frame should have. The page's answer passes through a
// frame the script could write to, so its bytes are checked before anyone reads them. Gives {png},
// or {problem}: what came back instead, for the error.
function checkedPng(base64, width, height) {
  const png = Buffer.from(String(base64 ?? ""), "base64");
  if (!png.length) return { problem: "no picture" };
  if (png.length < 24 || !png.subarray(0, 8).equals(PNG_SIGNATURE) || png.toString("latin1", 12, 16) !== "IHDR") return { problem: `${png.length} bytes that are not a PNG` };
  const [gotWidth, gotHeight] = [png.readUInt32BE(16), png.readUInt32BE(20)];
  if (gotWidth !== width || gotHeight !== height) return { problem: `a ${gotWidth} by ${gotHeight} pixel picture where ${width} by ${height} was asked` };
  return { png };
}

function errorOf(reply, time) {
  const error = {
    message: String(reply?.message ?? "The script failed.").replace(/[\u0000-\u001f\u007f]/g, " ").slice(0, 500),
    phase: ["load", "setup", "draw"].includes(reply?.phase) ? reply.phase : "draw",
    time,
  };
  if (Number.isSafeInteger(reply?.line)) error.line = reply.line;
  if (Number.isSafeInteger(reply?.column)) error.column = reply.column;
  return error;
}

function sortedEntries(map) {
  return Object.entries(map ?? {}).sort(([a], [b]) => (a < b ? -1 : 1));
}

function mountKeyOf({ script, width, height, pixelRatio, name }, imageEntries, modelEntries) {
  const hash = createHash("sha256").update(JSON.stringify([script, width, height, pixelRatio, name ?? ""]));
  for (const [key, bytes] of imageEntries) hash.update(`\n${key}:${bytes?.length ?? -1}:`).update(bytes ?? Buffer.alloc(0));
  for (const [key, bytes] of modelEntries) hash.update(`\nmodel ${key}:${bytes?.length ?? -1}:`).update(bytes ?? Buffer.alloc(0));
  return hash.digest("hex");
}

/**
 * Starts nothing until the first render. `options.directory`: where each worker's private profile
 * folder goes (the system's temporary folder by default). `options.electronExecutable` and
 * `options.env` (KINO_ELECTRON_EXECUTABLE, KINO_ELECTRON_PACKAGED) choose the Electron to run, as
 * for the raster workers. `options.workers` caps the lazy affinity-routed worker pool (default up
 * to 4 on multi-core machines); `options.maxSlots` caps the LRU script cache per worker (default 12).
 */
export function createScriptRenderer(options = {}) {
  const env = options.env ?? process.env;
  const spawn = options.spawn ?? nodeSpawn;
  const maxWorkers = clampWhole(options.workers, defaultWorkerCount(), MAX_WORKERS_CAP);
  const maxSlots = clampWhole(options.maxSlots, DEFAULT_MAX_SLOTS, MAX_SLOTS_CAP);
  // Bounded pools of worker slots partitioned by lane (e.g. "export" vs "default"), created lazily
  // so background check/preview aborts never stop or clear an active export's mounted script slots.
  const lanes = new Map();
  function laneOf(name) {
    const laneName = typeof name === "string" && name ? name : "default";
    let lane = lanes.get(laneName);
    if (!lane) lanes.set(laneName, lane = { name: laneName, pool: [], affinity: new Map() });
    return lane;
  }
  const allSlots = () => [...lanes.values()].flatMap((lane) => lane.pool);
  let closed = false;
  let nextId = 1;
  let workersSpawned = 0;
  let mounts = 0;
  let draws = 0;
  let evictions = 0;

  function clearSlotCache(lane, slot) {
    for (const key of slot.mountedKeys) {
      if (lane.affinity.get(key) === slot && !slot.inFlightKeys.has(key)) lane.affinity.delete(key);
    }
    slot.mountedKeys.clear();
  }

  function touchSlotKey(slot, key) {
    slot.mountedKeys.delete(key);
    slot.mountedKeys.add(key);
  }

  function evictOldestIfFull(lane, slot) {
    while (slot.mountedKeys.size > maxSlots) {
      const oldest = slot.mountedKeys.values().next().value;
      slot.mountedKeys.delete(oldest);
      evictions += 1;
      if (lane.affinity.get(oldest) === slot && !slot.inFlightKeys.has(oldest)) lane.affinity.delete(oldest);
    }
  }

  function chooseWorker(lane, key) {
    const pinned = lane.affinity.get(key);
    if (pinned && lane.pool.includes(pinned)) return pinned;
    // Reuse an idle worker with free cache room so single-script or sequential work spawns only 1 worker.
    const idleWithRoom = lane.pool.find((slot) => slot.active === 0 && slot.mountedKeys.size < maxSlots);
    if (idleWithRoom) {
      lane.affinity.set(key, idleWithRoom);
      return idleWithRoom;
    }
    // Grow lazily when distinct scripts overlap concurrently (or existing workers' LRU caches are full).
    if (lane.pool.length < maxWorkers) {
      const created = { id: lane.pool.length, lane, state: null, queue: Promise.resolve(), active: 0, mountedKeys: new Set(), inFlightKeys: new Map() };
      lane.pool.push(created);
      lane.affinity.set(key, created);
      return created;
    }
    // Pool is at capacity: pick the least-loaded worker, breaking ties by fewest cached scripts.
    let best = lane.pool[0];
    for (let index = 1; index < lane.pool.length; index += 1) {
      const candidate = lane.pool[index];
      if (candidate.active < best.active || (candidate.active === best.active && candidate.mountedKeys.size < best.mountedKeys.size)) {
        best = candidate;
      }
    }
    lane.affinity.set(key, best);
    return best;
  }

  async function startWorker(slot, signal) {
    if (signal?.aborted) throw abortError(signal);
    const folder = await makeTempFolder("kino-script-", options.directory ? { root: options.directory } : {});
    const launchEnv = { ...env };
    delete launchEnv.ELECTRON_RUN_AS_NODE;
    const executable = resolveExecutable(launchEnv, { electronExecutable: options.electronExecutable });
    const packaged = launchEnv.KINO_ELECTRON_PACKAGED === "1";
    const args = [
      "--kino-script-worker",
      `--kino-script-directory=${folder}`,
      `--kino-script-max-slots=${maxSlots}`,
      `--user-data-dir=${path.join(folder, "profile")}`,
      `--disk-cache-dir=${path.join(folder, "profile", "cache")}`,
      `--crash-dumps-dir=${path.join(folder, "crashes")}`,
    ];
    // The copy pinned when the server started (launch-files.mjs), not the checkout as it is now.
    if (!packaged) args.unshift(launchPath("desktop/script-worker.cjs"));
    workersSpawned += 1;
    const child = endWithService(spawn(executable, args, { env: launchEnv, stdio: ["pipe", "pipe", "pipe"], windowsHide: true }));
    lowerIfBackground(child);
    const state = { child, folder, pending: new Map(), stderr: "", stopped: null, exited: null };
    state.exited = new Promise((resolve) => child.once("close", resolve));
    let resolveReady, rejectReady;
    const ready = new Promise((resolve, reject) => { resolveReady = resolve; rejectReady = reject; });
    const stop = (reason) => {
      if (state.stopped) return;
      state.stopped = reason;
      if (slot.state === state) {
        slot.state = null;
        clearSlotCache(slot.lane, slot);
      }
      rejectReady(reason);
      for (const entry of state.pending.values()) { clearTimeout(entry.timer); entry.reject(reason); }
      state.pending.clear();
      let killTimer = null;
      try {
        child.kill("SIGTERM");
        killTimer = setTimeout(() => {
          try { child.kill("SIGKILL"); } catch { /* already gone */ }
        }, 1000);
        killTimer.unref?.();
      } catch { /* already gone */ }
      void state.exited.then(() => {
        if (killTimer) clearTimeout(killTimer);
        return removeTempFolder(folder);
      });
    };
    state.stop = stop;
    let buffered = "";
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
      buffered += chunk;
      let end;
      while ((end = buffered.indexOf("\n")) !== -1) {
        const line = buffered.slice(0, end);
        buffered = buffered.slice(end + 1);
        let message;
        try { message = JSON.parse(line); } catch { continue; } // Chromium's own log lines
        if (message?.type === "ready") { resolveReady(); continue; }
        const entry = state.pending.get(message?.id);
        if (!entry) continue;
        state.pending.delete(message.id);
        clearTimeout(entry.timer);
        entry.resolve(message);
      }
    });
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (chunk) => { state.stderr = (state.stderr + chunk).slice(-2000); });
    child.on("error", (error) => stop(new Error(error?.code === "ENOENT" ? "The Electron runtime for script layers was not found. Run npm ci or use the kino Mac app." : `The script worker could not start: ${error?.message}`)));
    child.on("exit", (code, signalName) => stop(new Error(`The script worker stopped (${signalName ?? `exit code ${code}`}). ${state.stderr.replace(/\s+/g, " ").trim().slice(-300)}`.trim())));
    child.stdin.on("error", () => stop(new Error("The script worker stopped taking requests.")));
    // An idle worker never keeps this process running; a request in hand keeps its timer.
    child.unref();
    for (const stream of [child.stdin, child.stdout, child.stderr]) stream.unref?.();
    const startTimer = setTimeout(() => stop(new Error("The script worker did not start within 15 seconds.")), STARTUP_MS);
    const onAbort = () => stop(abortError(signal));
    signal?.addEventListener("abort", onAbort, { once: true });
    try {
      await ready;
    } catch (error) {
      if (signal?.aborted) throw abortError(signal);
      throw explainStartFailure(error, "the script worker");
    } finally {
      clearTimeout(startTimer);
      signal?.removeEventListener("abort", onAbort);
    }
    return state;
  }

  // One request to a worker. Past the backstop the worker is stopped and the request answers
  // that the script took too long (the next request starts a new worker).
  function call(state, request, backstopMs, time, signal) {
    return new Promise((resolve, reject) => {
      if (signal?.aborted) { reject(abortError(signal)); return; }
      if (state.stopped) { reject(state.stopped); return; }
      const id = nextId++;
      const onAbort = () => {
        const entry = state.pending.get(id);
        if (!entry) return;
        state.pending.delete(id);
        clearTimeout(entry.timer);
        const error = abortError(signal);
        state.stop(error);
        reject(error);
      };
      const timer = setTimeout(() => {
        signal?.removeEventListener("abort", onAbort);
        state.pending.delete(id);
        state.stop(new Error("The script worker did not answer in time."));
        resolve({ ok: false, message: tooLongMessage(time), phase: request.type === "mount" ? "setup" : "draw", reset: true, resetAll: true });
      }, backstopMs);
      const finishResolve = (value) => {
        signal?.removeEventListener("abort", onAbort);
        resolve(value);
      };
      const finishReject = (error) => {
        signal?.removeEventListener("abort", onAbort);
        reject(error);
      };
      signal?.addEventListener("abort", onAbort, { once: true });
      state.pending.set(id, { resolve: finishResolve, reject: finishReject, timer });
      state.child.stdin.write(`${JSON.stringify({ ...request, id })}\n`);
    });
  }

  async function ensureWorker(slot, signal) {
    if (slot.state && !slot.state.stopped) return slot.state;
    slot.state = await startWorker(slot, signal);
    clearSlotCache(slot.lane, slot);
    return slot.state;
  }

  async function renderNow(slot, { script, width, height, pixelRatio, frames, videos, signal, name }, { pixelWidth, pixelHeight }, key, imageEntries, modelEntries) {
    const lane = slot.lane;
    const encode = (entries) => Object.fromEntries(entries.map(([entry, bytes]) => [entry, bytes ? Buffer.from(bytes).toString("base64") : null]));
    const results = [];
    for (let index = 0; index < frames.length; index += 1) {
      if (signal?.aborted) throw abortError(signal);
      const frame = frames[index];
      const time = frame.time;
      let reply;
      try {
        const state = await ensureWorker(slot, signal);
        if (!slot.mountedKeys.has(key)) {
          // The library text goes only to a module that imports it.
          const libraries = await scriptLibrariesFor(script);
          const mounted = await call(state, { type: "mount", slot: key, script, width, height, pixelRatio, name: name ?? "",
            images: encode(imageEntries), models: encode(modelEntries), libraries, time }, BACKSTOP_MS.setup, time, signal);
          if (mounted.evicted) {
            slot.mountedKeys.delete(mounted.evicted);
            evictions += 1;
            if (lane.affinity.get(mounted.evicted) === slot && !slot.inFlightKeys.has(mounted.evicted)) lane.affinity.delete(mounted.evicted);
          }
          if (mounted.resetAll) clearSlotCache(lane, slot);
          if (!mounted.ok) {
            // Loading or setup failed: no frame of this call can be drawn.
            const error = errorOf({ ...mounted, phase: mounted.phase === "load" ? "load" : "setup" }, time);
            while (results.length < frames.length) results.push({ error });
            return results;
          }
          mounts += 1;
          touchSlotKey(slot, key);
          lane.affinity.set(key, slot);
          evictOldestIfFull(lane, slot);
        }
        draws += 1;
        reply = await call(state, { type: "draw", slot: key, frame: { ...frame, pixelRatio }, ...(videos?.[index] ? { videos: videos[index] } : {}) }, BACKSTOP_MS.draw, time, signal);
      } catch (error) {
        if (error?.name === "AbortError" || signal?.aborted) throw abortError(signal);
        reply = { ok: false, message: error?.message ?? String(error), phase: "draw", reset: true, resetAll: true };
      }
      if (reply.resetAll) {
        clearSlotCache(lane, slot);
      } else if (reply.reset) {
        slot.mountedKeys.delete(key);
        if (lane.affinity.get(key) === slot && !slot.inFlightKeys.has(key)) lane.affinity.delete(key);
      } else if (slot.mountedKeys.has(key)) {
        touchSlotKey(slot, key);
      }
      if (reply.ok) {
        const { png, problem } = checkedPng(reply.png, pixelWidth, pixelHeight);
        results.push(png ? { png, empty: reply.empty === true } : { error: { message: `The script's frame came back as ${problem}.`, phase: "draw", time } });
        continue;
      }
      const error = errorOf(reply, time);
      results.push({ error });
      if (error.message === tooLongMessage(time)) {
        // A script that ran out of time once would likely do so again: the frames after it are
        // not drawn, so one call never takes minutes.
        for (let rest = index + 1; rest < frames.length; rest += 1) {
          results.push({ error: { message: `not drawn: the script took too long at ${time.toFixed(2)} s`, phase: "draw", time: frames[rest].time } });
        }
        return results;
      }
    }
    return results;
  }

  return {
    /**
     * Draws `frames` (each {time, duration, progress, values, width, height}) with the module in
     * `script` on a canvas of `width` by `height` layer pixels at `pixelRatio`. `images` maps an
     * image input's key to the bytes of a picture. `videos` (optional) has one entry per frame:
     * {key: the absolute path of that frame's picture of a video input, or null}. Resolves to one entry per frame, in order:
     * {png, empty} or {error: {message, phase, time, line?, column?}}.
     */
    render(request = {}) {
      const given = { pixelRatio: 1, images: {}, models: {}, ...request };
      if (closed) return Promise.reject(new Error("The script renderer is closed."));
      let sizes;
      try { sizes = validate(given); } catch (error) { return Promise.reject(error); }
      if (given.signal?.aborted) return Promise.reject(abortError(given.signal));
      const imageEntries = sortedEntries(given.images);
      const modelEntries = sortedEntries(given.models);
      const key = mountKeyOf(given, imageEntries, modelEntries);
      const lane = laneOf(given.lane);
      const slot = chooseWorker(lane, key);
      slot.active += 1;
      slot.inFlightKeys.set(key, (slot.inFlightKeys.get(key) ?? 0) + 1);
      const run = slot.queue.then(async () => {
        if (given.signal?.aborted) throw abortError(given.signal);
        return renderNow(slot, given, sizes, key, imageEntries, modelEntries);
      }).finally(() => {
        slot.active -= 1;
        const left = (slot.inFlightKeys.get(key) ?? 1) - 1;
        if (left <= 0) {
          slot.inFlightKeys.delete(key);
          if (!slot.mountedKeys.has(key) && lane.affinity.get(key) === slot) lane.affinity.delete(key);
        } else {
          slot.inFlightKeys.set(key, left);
        }
      });
      slot.queue = run.catch(() => {});
      return run;
    },
    /** What the workers' sessions saw since the last call: {allowed:[url], cancelled:[url]}. */
    async networkLog() {
      const slots = allSlots();
      await Promise.all(slots.map((slot) => slot.queue));
      const allowed = [], cancelled = [];
      for (const slot of slots) {
        if (!slot.state || slot.state.stopped) continue;
        const reply = await call(slot.state, { type: "requests" }, 5000, 0);
        allowed.push(...(reply.allowed ?? []));
        cancelled.push(...(reply.cancelled ?? []));
      }
      return { allowed, cancelled };
    },
    /** Pool and cache counters (tests and benchmarks). */
    stats() {
      let cachedSlots = 0, activeWorkers = 0;
      for (const slot of allSlots()) {
        if (slot.state && !slot.state.stopped) activeWorkers += 1;
        cachedSlots += slot.mountedKeys.size;
      }
      return { workersSpawned, activeWorkers, maxWorkers, maxSlots, cachedSlots, mounts, draws, evictions };
    },
    /** Stops all workers and deletes their profile folders. */
    async close() {
      closed = true;
      const slots = allSlots();
      await Promise.all(slots.map((slot) => slot.queue));
      lanes.clear();
      await Promise.all(slots.map(async (slot) => {
        const state = slot.state;
        slot.state = null;
        slot.mountedKeys.clear();
        if (!state) return;
        try { state.child.stdin.end(); } catch { /* already closed */ }
        const quit = setTimeout(() => state.stop(new Error("closed")), 3000);
        await state.exited;
        clearTimeout(quit);
        state.stop(new Error("closed"));
        await removeTempFolder(state.folder);
      }));
    },
  };
}
