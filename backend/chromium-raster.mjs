import { createRequire } from "node:module";
import { spawn as nodeSpawn } from "node:child_process";
import { pathToFileURL } from "node:url";
import { lstat, mkdir } from "node:fs/promises";
import path from "node:path";
import { explainStartFailure, launchPath, noteRestartNeeded } from "./launch-files.mjs";
import { graphicsCacheInput, graphicsLaunch, graphicsNeedsCards, hostPlatform, listGraphics } from "./render-devices.mjs";
import { lowerIfBackground } from "./render-activity.mjs";
import { endWithService } from "./child-exit.mjs";
import { createChromiumRasterPool } from "./chromium-raster-pool.mjs";

const MAX_ACTIVE_CLIENTS = 2;
// An export's extra workers (createChromiumRasterizer `workers`) start only while fewer than this
// many raster workers run in this process, first workers included. An export's first worker waits for one of the MAX_ACTIVE_CLIENTS slots
// instead, so a second export can still start one worker beside a full pool.
export const MAX_RASTER_WORKERS = 8;
const MAX_SVG_BYTES = 64 * 1024 * 1024;
const MAX_OUTPUT_LINE_BYTES = 256 * 1024 * 1024;
const MAX_STDERR_BYTES = 8 * 1024;
const MAX_SIDE = 16384;
const MAX_PIXELS = 64_000_000;
const STARTUP_TIMEOUT_MS = 15_000;
// The time a frame of up to 1920x1080 pixels may take (frameTimeLimitMs gives a bigger one more).
const FRAME_TIMEOUT_MS = 45_000;
const FRAME_TIMEOUT_PIXELS = 1920 * 1080;
// The longest time limit the worker accepts (desktop/raster-worker.cjs checks the same number).
const MAX_FRAME_TIMEOUT_MS = 24 * 60 * 60 * 1000;
const TERMINATE_GRACE_MS = 1_000;
// The worker's ready message gives this; desktop/raster-worker.cjs must send the same number.
// Version 3: the page paints from an IPC message (no longer from JavaScript source), may load the
// export's own PNG files by kino-frame://media/ link, and each answer gives the renderer's memory.
// Version 4: a request may name its own picture folder (`media`), for the still-frame worker that
// lives across calls (still-raster.mjs).
// Version 5: a pixels request may send several frames of one size (`svgs`), painted in one page and
// answered one after the other (renderBatch).
const PROTOCOL_VERSION = 5;
// The most frames one batch request sends (desktop/raster-worker.cjs checks the same number).
export const MAX_BATCH_FRAMES = 64;
const require = createRequire(import.meta.url);

let activeClients = 0;
// Workers a pool started beyond its first one. They take no queue slot (MAX_ACTIVE_CLIENTS) but
// count against MAX_RASTER_WORKERS.
let extraClients = 0;
const waitingClients = [];

// How many raster workers this process has started. Tests read it to check how many an export used.
export const rasterWorkerStarts = { count: 0 };

// Workers that exports have chosen to start (claimRasterWorkers) and that have not yet taken their
// slot (activeClients or extraClients) or given up. An export's extra workers start only once its
// first worker is ready, about a second later, so without this count a second export that chose
// its worker count in that second saw none of them and chose as many again.
let promisedClients = 0;

// The raster workers running now in this process (all exports), and those chosen to start, so a
// new export can leave room.
export function rasterWorkersRunning() {
  return activeClients + extraClients + promisedClients;
}

/**
 * Counts `count` workers as running from now, before they start, so that an export choosing its
 * worker count next leaves room for them (call it in the same step as choosing the count). Answers
 * release(number = 1), which gives back that many places, never more than `count` in all:
 * createChromiumRasterizer (given it as `claim`) gives one back as each worker takes its slot or
 * will not start, and all that are left once it knows the rest will not start.
 */
export function claimRasterWorkers(count) {
  let left = Number.isSafeInteger(count) && count > 0 ? count : 0;
  promisedClients += left;
  return (number = 1) => {
    const returned = Math.min(left, number > 0 ? Math.floor(number) : 0);
    left -= returned;
    promisedClients -= returned;
  };
}

// How many frames this process has asked Chromium for, by the kind of answer: a PNG file or raw
// pixels, and how many batch requests carried several of the pixel frames (renderBatch). Tests read it
// to check which one an export used.
export const rasterFrameCounts = { png: 0, pixels: 0, batches: 0 };

export function abortError(reason) {
  const message = typeof reason?.message === "string" && reason.message.trim()
    ? reason.message.trim().slice(0, 300)
    : "Chromium rasterization was cancelled.";
  const error = new Error(message);
  error.name = "AbortError";
  return error;
}

function conciseError(value, fallback = "Chromium raster worker failed.") {
  const message = typeof value === "string" ? value : value?.message;
  return new Error((message || fallback).replace(/[\u0000-\u001f\u007f]/g, " ").slice(0, 500));
}

// Marks a failure that another worker may get past: the worker crashed or ended, or its frame ran
// out of time. A pool draws that frame again with another worker (createPool).
function retryable(error) {
  error.retryable = true;
  return error;
}

// What desktop/raster-worker.cjs answers when the page never showed the frame within its time.
const WORKER_OUT_OF_TIME = "Chromium did not draw the export frame in time.";

/**
 * The time (milliseconds) Chromium may take to draw one frame of width x height: `base` (45 s) for
 * up to 1920x1080 pixels, and that many times more for each further 1920x1080 pixels, since
 * drawing takes about as much longer as there are more pixels. A 4K frame may take 180 s.
 */
export function frameTimeLimitMs(width, height, base = FRAME_TIMEOUT_MS) {
  return Math.min(MAX_FRAME_TIMEOUT_MS, Math.round(base * Math.max(1, (width * height) / FRAME_TIMEOUT_PIXELS)));
}

// 45000 -> "45", 180000 -> "180", 10 -> "0.01".
const secondsText = (milliseconds) => String(Number((milliseconds / 1000).toFixed(2)));

function validateOptions({ directory, signal, mediaDirectory }) {
  if (typeof directory !== "string" || !directory.trim() || !path.isAbsolute(directory)) {
    throw new TypeError("Chromium rasterization needs an absolute export directory.");
  }
  if (mediaDirectory !== undefined && (typeof mediaDirectory !== "string" || !path.isAbsolute(mediaDirectory))) {
    throw new TypeError("The Chromium media folder must be an absolute path.");
  }
  if (signal !== undefined && (!signal || typeof signal.addEventListener !== "function" ||
      typeof signal.removeEventListener !== "function" || typeof signal.aborted !== "boolean")) {
    throw new TypeError("Chromium rasterization needs a valid AbortSignal.");
  }
}

function validateFrame(svg, width, height) {
  if (typeof svg !== "string" || Buffer.byteLength(svg, "utf8") > MAX_SVG_BYTES) {
    throw new RangeError("Chromium raster SVG must be a string no larger than 64 MiB.");
  }
  if (!Number.isSafeInteger(width) || !Number.isSafeInteger(height) || width < 1 || height < 1 ||
      width > MAX_SIDE || height > MAX_SIDE || width * height > MAX_PIXELS) {
    throw new RangeError("Chromium raster dimensions exceed the 16384-side or 64-megapixel limit.");
  }
}

// Also used by backend/script-frames.mjs, which starts its own Electron worker the same way.
export function resolveExecutable(env, dependencies) {
  const configured = dependencies.electronExecutable ?? env.KINO_ELECTRON_EXECUTABLE;
  let installed = configured;
  if (installed == null) {
    try { installed = require("electron"); }
    catch { throw new Error("Effect export needs Chromium. Run npm ci to install the project dependencies, or use the kino Mac app."); }
  }
  if (typeof installed !== "string" || !installed.trim()) {
    throw new Error("Could not resolve the Electron executable for Chromium rasterization.");
  }
  return installed;
}

// What a worker's message says it draws with (desktop/raster-worker.cjs drawingRenderer):
// { renderer, card }, both null when it does not say; undefined when they are not valid.
function drawingOf(message) {
  if ((message.renderer != null && (typeof message.renderer !== "string" || message.renderer.length > 200)) ||
      (message.card != null && typeof message.card !== "boolean")) return undefined;
  return {
    renderer: message.renderer ? message.renderer.replace(/[\u0000-\u001f\u007f]/g, " ") : null,
    card: typeof message.card === "boolean" ? message.card : null,
  };
}

// `graphics`: what graphicsLaunch answered for the export's graphics setting, { env, args } (the
// variables and switches that steer which card the worker draws on).
function createLaunch(directory, dependencies, mediaDirectory, graphics) {
  const env = { ...(dependencies.env ?? process.env), ...graphics?.env };
  delete env.ELECTRON_RUN_AS_NODE;
  const executable = resolveExecutable(env, dependencies);
  const packaged = dependencies.isPackaged ?? env.KINO_ELECTRON_PACKAGED === "1";
  // The copy pinned when the server started (launch-files.mjs): a checkout that changed since
  // cannot hand this server a worker of another protocol version.
  const workerEntry = dependencies.workerEntry ?? launchPath("desktop/raster-worker.cjs");
  const args = [
    "--kino-raster-worker",
    `--kino-raster-directory=${directory}`,
    `--user-data-dir=${path.join(directory, "profile")}`,
    `--disk-cache-dir=${path.join(directory, "profile", "cache")}`,
    `--crash-dumps-dir=${path.join(directory, "crashes")}`,
  ];
  if (mediaDirectory) args.push(`--kino-raster-media=${mediaDirectory}`);
  for (const argument of graphics?.args ?? []) args.push(argument);
  if (!packaged) args.unshift(workerEntry);
  return {
    executable,
    args,
    options: { env, stdio: ["pipe", "pipe", "pipe"], windowsHide: true },
  };
}

function reserve(client) {
  if (client.closing) return;
  // The still-frame worker (still-raster.mjs) takes no queue slot: it lives across calls, and
  // there are at most two of them.
  if (client.shared) {
    client.dropClaim();
    client.launch();
    return;
  }
  if (client.extra) {
    // A pool's extra worker never waits: it starts now if the process-wide total allows it.
    if (activeClients + extraClients >= MAX_RASTER_WORKERS) {
      void client.stop(new Error("No Chromium export worker is free."));
      return;
    }
    extraClients += 1;
    client.slotHeld = true;
    client.dropClaim();
    client.launch();
    return;
  }
  if (activeClients < MAX_ACTIVE_CLIENTS) {
    activeClients += 1;
    client.slotHeld = true;
    client.dropClaim();
    client.launch();
    return;
  }
  client.queued = true;
  waitingClients.push(client);
}

function release(client) {
  if (!client.slotHeld) return;
  client.slotHeld = false;
  if (client.extra) {
    extraClients -= 1;
    return;
  }
  activeClients -= 1;
  while (waitingClients.length) {
    const next = waitingClients.shift();
    next.queued = false;
    if (next.closing || next.signal?.aborted) {
      next.stop(next.signal?.aborted ? abortError(next.signal.reason) : new Error("Chromium rasterizer is closed."));
      continue;
    }
    activeClients += 1;
    next.slotHeld = true;
    next.dropClaim();
    next.launch();
    break;
  }
}

function removeWaiting(client) {
  if (!client.queued) return;
  client.queued = false;
  const index = waitingClients.indexOf(client);
  if (index >= 0) waitingClients.splice(index, 1);
}

class ChromiumRasterClient {
  constructor(options, dependencies, resolve, reject) {
    this.directory = options.directory;
    this.mediaDirectory = options.mediaDirectory;
    this.graphics = options.graphics;
    this.signal = options.signal;
    // An extra worker of a pool (createPool): it starts without waiting for a queue slot.
    this.extra = options.extra === true;
    // The still-frame worker (startSharedRasterClient): no queue slot, and while it draws nothing
    // it does not keep the server's process alive.
    this.shared = options.shared === true;
    // Its export's claim (claimRasterWorkers), given back once this worker has a slot or stops.
    this.claim = typeof options.claim === "function" ? options.claim : null;
    // Called once when the worker has stopped, with the reason (a pool stops its other workers).
    this.onStop = null;
    // What the page's renderer said about its memory (KB): after the last frame and the most.
    this.memory = { frames: 0, rendererKB: null, peakRendererKB: null };
    // What the worker said it draws with, in its ready line or a later answer: the card's name or
    // "processor (software)", and whether that is a graphics card (both null when it did not say).
    this.drawing = { renderer: null, card: null };
    this.dependencies = dependencies;
    this.resolveStartup = resolve;
    this.rejectStartup = reject;
    this.startupSettled = false;
    this.slotHeld = false;
    this.queued = false;
    this.ready = false;
    this.closing = false;
    this.closed = false;
    this.finalized = false;
    this.child = null;
    this.childClosePromise = null;
    this.resolveChildClose = null;
    this.stopPromise = null;
    this.stopReason = null;
    this.startupTimer = null;
    this.frameTimer = null;
    this.nextRequestId = 1;
    this.requests = [];
    this.inFlight = null;
    this.stdoutParts = [];
    this.stdoutLength = 0;
    // The pixels of a `pixels` response while their bytes arrive: { request, buffer, received }.
    this.incomingPixels = null;
    // The request whose pixels have all arrived and whose end line ({"id":N,"end":true}) comes next.
    this.awaitingPixelsEnd = null;
    this.stderrParts = [];
    this.stderrLength = 0;
    this.stderrTail = Buffer.alloc(0);
    this.signalHandler = () => { void this.stop(abortError(this.signal?.reason)); };
    this.onStdout = (chunk) => this.consumeStdout(chunk);
    this.onStderr = (chunk) => this.consumeStderr(chunk);
    this.onChildError = (error) => { void this.stop(error?.code === "ENOENT"
      ? new Error("The Chromium export runtime was not found. Run npm ci or use the kino Mac app.")
      : conciseError(error, "Chromium raster worker could not start.")); };
    this.onStdinError = (error) => { void this.stop(conciseError(error, "Chromium raster request could not be written.")); };
    this.onChildExit = (code, childSignal) => {
      if (this.closing) return;
      const error = retryable(this.exitError(code, childSignal));
      if (this.inFlight) error.message = `${error.message.replace(/\.$/, "")} while drawing ${this.describe(this.inFlight)}.`.slice(0, 500);
      void this.stop(error);
    };
    this.onChildClose = (code, childSignal) => this.childDidClose(code, childSignal);
  }

  dropClaim() {
    const release = this.claim;
    this.claim = null;
    release?.(1);
  }

  launch() {
    if (this.closing) return;
    if (this.signal?.aborted) {
      void this.stop(abortError(this.signal.reason));
      return;
    }
    let launch;
    try {
      launch = createLaunch(this.directory, this.dependencies, this.mediaDirectory, this.graphics);
      const spawn = this.dependencies.spawn ?? nodeSpawn;
      this.child = endWithService(spawn(launch.executable, launch.args, launch.options));
      lowerIfBackground(this.child);
      if (!this.child?.stdin || !this.child.stdout || !this.child.stderr || typeof this.child.on !== "function") {
        throw new Error("Electron did not provide the raster worker streams.");
      }
      rasterWorkerStarts.count += 1;
    } catch (error) {
      this.stopReason = conciseError(error, "Chromium raster worker could not start.");
      this.finalize(this.stopReason);
      return;
    }

    this.childClosePromise = new Promise((resolve) => { this.resolveChildClose = resolve; });
    this.child.stdout.on("data", this.onStdout);
    this.child.stderr.on("data", this.onStderr);
    this.child.stdin.on("error", this.onStdinError);
    this.child.on("error", this.onChildError);
    this.child.on("exit", this.onChildExit);
    this.child.on("close", this.onChildClose);
    this.startupTimer = this.setTimer(() => {
      void this.stop(new Error("Chromium raster worker did not become ready within 15 seconds."));
    }, this.dependencies.startupTimeoutMs ?? STARTUP_TIMEOUT_MS);
    this.startupTimer?.unref?.();
  }

  // A shared worker keeps the server's process alive only while it has frames to draw (ref), so
  // a server or test that is done can exit; the worker quits when its input closes.
  holdProcess(hold) {
    const child = this.child;
    if (!child) return;
    for (const item of [child, child.stdin, child.stdout, child.stderr]) {
      try { if (hold) item?.ref?.(); else item?.unref?.(); } catch { /* a stream that is gone */ }
    }
  }

  setTimer(callback, delay) {
    return (this.dependencies.setTimeout ?? setTimeout)(callback, delay);
  }

  clearTimer(timer) {
    if (timer !== null && timer !== undefined) (this.dependencies.clearTimeout ?? clearTimeout)(timer);
  }

  consumeStderr(chunk) {
    const value = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
    // The worker's line about its page's renderer (desktop/raster-worker.cjs) says why it stopped,
    // and comes last: it is kept however much Chromium logged before it.
    this.stderrTail = Buffer.concat([this.stderrTail, value]).subarray(-1024);
    if (this.stderrLength >= MAX_STDERR_BYTES) return;
    const kept = value.subarray(0, MAX_STDERR_BYTES - this.stderrLength);
    this.stderrParts.push(Buffer.from(kept));
    this.stderrLength += kept.length;
  }

  stderrSummary() {
    const text = Buffer.concat(this.stderrParts, this.stderrLength).toString("utf8");
    const gone = /page renderer gone: [^\n]*/.exec(this.stderrTail.toString("utf8"))?.[0];
    return (gone && !text.slice(0, 240).includes(gone) ? `${gone} ${text}` : text)
      .replace(/[\u0000-\u001f\u007f]/g, " ").trim().slice(0, 240);
  }

  consumeStdout(chunk) {
    if (this.closing || this.closed) return;
    const bytes = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
    let start = 0;
    while (start < bytes.length && !this.closing) {
      if (this.incomingPixels) {
        start = this.consumePixels(bytes, start);
        continue;
      }
      const newline = bytes.indexOf(0x0a, start);
      if (newline < 0) {
        const part = bytes.subarray(start);
        if (this.stdoutLength + part.length > MAX_OUTPUT_LINE_BYTES) {
          void this.stop(new Error("Chromium raster worker exceeded the 256 MiB response limit."));
          return;
        }
        if (part.length) {
          this.stdoutParts.push(Buffer.from(part));
          this.stdoutLength += part.length;
        }
        return;
      }
      const part = bytes.subarray(start, newline);
      const lineLength = this.stdoutLength + part.length;
      if (lineLength > MAX_OUTPUT_LINE_BYTES) {
        void this.stop(new Error("Chromium raster worker exceeded the 256 MiB response limit."));
        return;
      }
      let line = this.stdoutLength
        ? Buffer.concat([...this.stdoutParts, part], lineLength)
        : Buffer.from(part);
      this.stdoutParts = [];
      this.stdoutLength = 0;
      if (line.length && line[line.length - 1] === 0x0d) line = line.subarray(0, line.length - 1);
      this.handleLine(line);
      start = newline + 1;
    }
  }

  // Copies the bytes of a pixel response that follow its JSON line. Once all of them have arrived,
  // the request waits for its end line (pixelsEndLine). Returns where the unread bytes of this
  // chunk start.
  consumePixels(bytes, start) {
    const incoming = this.incomingPixels;
    const end = Math.min(bytes.length, start + incoming.buffer.length - incoming.received);
    bytes.copy(incoming.buffer, incoming.received, start, end);
    incoming.received += end - start;
    if (incoming.received === incoming.buffer.length) {
      this.incomingPixels = null;
      const { request, buffer } = incoming;
      const frame = (pixels) => ({ pixels, width: request.width, height: request.height });
      // A batch's frames each get their own bytes, so a frame kept alone does not keep the others.
      const size = request.width * request.height * 4;
      request.pixelsValue = request.svgs ? request.svgs.map((_, index) => frame(Buffer.from(buffer.subarray(index * size, (index + 1) * size)))) : frame(buffer);
      this.awaitingPixelsEnd = request;
    }
    return end;
  }

  // The line right after a frame's pixels must be exactly {"id":N,"end":true}. Any other line means
  // bytes that do not belong got into the response (or some are missing), so the pixels counted
  // as this frame's are shifted: the worker is stopped instead of the frame being answered.
  pixelsEndLine(line) {
    const request = this.awaitingPixelsEnd;
    this.awaitingPixelsEnd = null;
    if (line.toString("latin1") !== JSON.stringify({ id: request.id, end: true })) {
      void this.stop(new Error("Chromium raster worker sent a frame's pixels with bytes that do not belong or are missing."));
      return;
    }
    request.response = { value: request.pixelsValue };
    this.finishRequestIfReady(request);
  }

  handleLine(line) {
    if (!line.length || this.closing) {
      if (!this.closing) void this.stop(new Error("Chromium raster worker sent an empty protocol line."));
      return;
    }
    if (this.awaitingPixelsEnd) return this.pixelsEndLine(line);
    const text = line.toString("utf8");
    if (!Buffer.from(text, "utf8").equals(line)) {
      void this.stop(new Error("Chromium raster worker sent invalid UTF-8."));
      return;
    }
    let message;
    try { message = JSON.parse(text); }
    catch { void this.stop(new Error("Chromium raster worker sent invalid JSON.")); return; }
    if (!message || typeof message !== "object" || Array.isArray(message)) {
      void this.stop(new Error("Chromium raster worker sent an invalid message."));
      return;
    }

    if (!this.ready) {
      // The server starts the worker from the copy it pinned at start (launch-files.mjs), so this
      // happens only when it could not pin one: the worker came from a checkout that changed since.
      if (message.type === "ready" && Number.isSafeInteger(message.version) && message.version !== PROTOCOL_VERSION) {
        noteRestartNeeded();
        void this.stop(new Error(`The Chromium export worker is version ${message.version}, but this kino needs version ${PROTOCOL_VERSION}: kino's files changed while it ran. Restart kino to pick them up.`));
        return;
      }
      // `renderer` and `card` are new in the same version 3, so an older worker may leave them out.
      const drawing = drawingOf(message);
      if (message.type !== "ready" || message.version !== PROTOCOL_VERSION ||
          typeof message.electron !== "string" || message.electron.length > 80 ||
          typeof message.chromium !== "string" || message.chromium.length > 80 || !drawing) {
        void this.stop(new Error("Chromium raster worker sent an invalid startup message."));
        return;
      }
      this.drawing = drawing;
      this.ready = true;
      this.clearTimer(this.startupTimer);
      this.startupTimer = null;
      this.startupSettled = true;
      this.resolveStartup({
        render: (svg, width, height, options) => this.render(svg, width, height, { ...options, pixels: false }),
        renderPixels: (svg, width, height, options) => this.render(svg, width, height, { ...options, pixels: true }),
        renderBatch: (svgs, width, height, options) => this.renderBatch(svgs, width, height, options),
        mediaUrl: (file) => this.mediaUrl(file),
        memory: () => ({ ...this.memory }),
        drawing: () => ({ ...this.drawing }),
        close: () => this.close(),
      });
      this.pump();
      if (this.shared) this.holdProcess(Boolean(this.inFlight));
      return;
    }

    const request = this.inFlight;
    if (!request || message.id !== request.id || !Number.isSafeInteger(message.id)) {
      void this.stop(new Error("Chromium raster worker returned a response for the wrong request."));
      return;
    }
    // A worker whose GPU process reported after its ready line says what draws in the answer after.
    if (message.renderer != null || message.card != null) {
      const drawing = drawingOf(message);
      if (!drawing) {
        void this.stop(new Error("Chromium raster worker returned an invalid renderer."));
        return;
      }
      this.drawing = drawing;
    }
    if (Number.isSafeInteger(message.rendererKB) && message.rendererKB > 0) {
      this.memory.frames += 1;
      this.memory.rendererKB = message.rendererKB;
      this.memory.peakRendererKB = Math.max(this.memory.peakRendererKB ?? 0, message.rendererKB);
    }
    if (Object.hasOwn(message, "error")) {
      if (typeof message.error !== "string") {
        void this.stop(new Error("Chromium raster worker returned an invalid error response."));
        return;
      }
      const error = conciseError(message.error, "Chromium could not render this frame.");
      // The page never showed this frame in time: say which frame it was, as the time limit
      // below does, and let a pool draw it again with another worker.
      if (error.message === WORKER_OUT_OF_TIME) retryable(error).message = `${WORKER_OUT_OF_TIME.slice(0, -1)} (${this.describe(request)}).`;
      request.response = { error };
    } else if (request.pixels) {
      // The pixels follow this line as width × height × 4 bytes (consumePixels), a batch's frames one after the other.
      const count = request.svgs ? request.svgs.length : 1;
      if (message.width !== request.width || message.height !== request.height || (request.svgs ? message.count !== count : Object.hasOwn(message, "count")) ||
          message.pixelBytes !== request.width * request.height * 4 * count || Object.hasOwn(message, "png")) {
        void this.stop(new Error("Chromium raster worker returned invalid pixel data or dimensions."));
        return;
      }
      this.incomingPixels = { request, buffer: Buffer.allocUnsafe(message.pixelBytes), received: 0 };
      return;
    } else {
      try {
        request.response = { value: this.validatePng(message, request.width, request.height) };
      } catch (error) {
        void this.stop(error);
        return;
      }
    }
    this.finishRequestIfReady(request);
  }

  validatePng(message, width, height) {
    if (message.width !== width || message.height !== height || typeof message.png !== "string" ||
        message.png.length === 0 || message.png.length % 4 !== 0 ||
        !/^[A-Za-z0-9+/]*={0,2}$/.test(message.png)) {
      throw new Error("Chromium raster worker returned invalid PNG data or dimensions.");
    }
    const buffer = Buffer.from(message.png, "base64");
    if (buffer.toString("base64") !== message.png || buffer.length < 24 ||
        !buffer.subarray(0, 8).equals(Buffer.from([137, 80, 78, 71, 13, 10, 26, 10])) ||
        buffer.toString("ascii", 12, 16) !== "IHDR" ||
        buffer.readUInt32BE(16) !== width || buffer.readUInt32BE(20) !== height) {
      throw new Error("Chromium raster worker returned a PNG with an unexpected header.");
    }
    return { buffer, width, height };
  }

  // The link by which the page loads `file`, a picture (PNG, JPEG, WebP, GIF or AVIF) inside this
  // worker's media folder, without its bytes going into the SVG (desktop/raster-worker.cjs answers
  // it); null for any other file.
  mediaUrl(file) {
    return mediaLink(this.mediaDirectory, file);
  }

  enqueueRequest(payload, { width, height, pixels, draft = false, media, job, label, timeoutMs }) {
    return new Promise((resolve, reject) => {
      this.requests.push({ ...payload, width, height, pixels, draft: draft === true, media, job, timeoutMs, label: typeof label === "string" ? label.slice(0, 120) : null, resolve, reject });
      this.pump();
    });
  }

  validateMediaFolder(media) {
    if (media !== undefined && (typeof media !== "string" || !path.isAbsolute(media)))
      throw new TypeError("The Chromium media folder must be an absolute path.");
  }

  // Answers { buffer, width, height } with a PNG file, or with `pixels: true`
  // { pixels, width, height }: RGBA bytes with premultiplied alpha, row by row. `label` names the
  // frame (for example "frame 151 at 5.033 s") in a time-limit error. `draft` (check and look
  // frames) lets the page draw a tilted layer's shared bitmap no bigger than the output needs.
  // `media` (absolute): this frame's picture folder, for the still-frame worker; `job` marks the
  // still call it belongs to (dropWaiting).
  render(svg, width, height, { pixels = false, label, draft = false, media, job } = {}) {
    if (this.closing || this.closed) return Promise.reject(new Error("Chromium rasterizer is closed."));
    try {
      validateFrame(svg, width, height);
      this.validateMediaFolder(media);
    } catch (error) { return Promise.reject(error); }
    rasterFrameCounts[pixels ? "pixels" : "png"] += 1;
    const timeoutMs = frameTimeLimitMs(width, height, this.dependencies.frameTimeoutMs ?? FRAME_TIMEOUT_MS);
    return this.enqueueRequest({ svg }, { width, height, pixels, draft, media, job, label, timeoutMs });
  }

  // Several frames of one size in one paint (raster-worker.cjs batchLayout): answers
  // [{ pixels, width, height }], one for each of `svgs`, as renderPixels would. The worker paints
  // them side by side and captures once, so the paint's fixed steps are paid once for the batch.
  // A batch never holds a tilted layer or a LUT the page draws in its own pass (batchable in export.mjs).
  renderBatch(svgs, width, height, { label, draft = false, media, job } = {}) {
    if (this.closing || this.closed) return Promise.reject(new Error("Chromium rasterizer is closed."));
    try {
      if (!Array.isArray(svgs) || svgs.length < 1 || svgs.length > MAX_BATCH_FRAMES) throw new RangeError(`A Chromium batch holds 1 to ${MAX_BATCH_FRAMES} frames.`);
      for (const svg of svgs) validateFrame(svg, width, height);
      if (svgs.reduce((sum, svg) => sum + Buffer.byteLength(svg, "utf8"), 0) > MAX_SVG_BYTES) throw new RangeError("A Chromium batch's SVG must be no larger than 64 MiB in all.");
      this.validateMediaFolder(media);
    } catch (error) { return Promise.reject(error); }
    rasterFrameCounts.pixels += svgs.length;
    rasterFrameCounts.batches += 1;
    // Each frame's time limit, for all of them together.
    const timeoutMs = Math.min(MAX_FRAME_TIMEOUT_MS, svgs.length * frameTimeLimitMs(width, height, this.dependencies.frameTimeoutMs ?? FRAME_TIMEOUT_MS));
    return this.enqueueRequest({ svgs }, { width, height, pixels: true, draft, media, job, label, timeoutMs });
  }

  // Takes the frames that wait (not the one being drawn) for which `test(request)` is true out of
  // the queue and rejects them with `reason`: a still call that was cancelled.
  dropWaiting(test, reason) {
    const kept = [];
    for (const request of this.requests) {
      if (test(request)) request.reject(reason);
      else kept.push(request);
    }
    this.requests = kept;
  }

  // Which frame a request is, for an error: its label (or request number), size and SVG length.
  describe(request) {
    const megabytes = ((request.svgs ?? [request.svg]).reduce((sum, svg) => sum + Buffer.byteLength(svg, "utf8"), 0) / 1048576).toFixed(1);
    return `${request.label ?? `request ${request.id}`}, ${request.width}x${request.height}, SVG ${megabytes} MB`;
  }

  pump() {
    if (!this.ready || this.closing || this.closed || this.inFlight || this.requests.length === 0) return;
    const request = this.requests.shift();
    request.id = this.nextRequestId++;
    this.inFlight = request;
    if (this.shared) this.holdProcess(true);
    this.frameTimer = this.setTimer(() => {
      void this.stop(retryable(new Error(`Chromium raster frame exceeded the ${secondsText(request.timeoutMs)} second time limit (${this.describe(request)}).`)));
    }, request.timeoutMs);
    this.frameTimer?.unref?.();

    let callbackDone = false;
    let callbackError = null;
    let writeReturned = false;
    let accepted = false;
    let drainOccurred = false;
    const stdin = this.child.stdin;
    const onDrain = () => {
      drainOccurred = true;
      if (writeReturned && !accepted) this.completeWrite(request, callbackDone, callbackError, true);
    };
    request.onDrain = onDrain;
    stdin.once("drain", onDrain);
    // `timeoutMs` tells the worker how long it may try to capture the frame (raster-worker.cjs).
    const line = `${JSON.stringify({ id: request.id, ...(request.svgs ? { svgs: request.svgs } : { svg: request.svg }), width: request.width, height: request.height, pixels: request.pixels, ...(request.draft ? { draft: true } : {}),
      ...(request.media ? { media: request.media } : {}), timeoutMs: request.timeoutMs })}\n`;
    try {
      accepted = stdin.write(line, (error) => {
        callbackDone = true;
        callbackError = error ?? null;
        if (writeReturned) this.completeWrite(request, callbackDone, callbackError, accepted || drainOccurred);
      });
      writeReturned = true;
      if (accepted) stdin.removeListener("drain", onDrain);
      this.completeWrite(request, callbackDone, callbackError, accepted || drainOccurred || stdin.writableNeedDrain === false);
    } catch (error) {
      stdin.removeListener("drain", onDrain);
      void this.stop(conciseError(error, "Chromium raster request could not be written."));
    }
  }

  completeWrite(request, callbackDone, callbackError, drained) {
    if (this.inFlight !== request || this.closing) return;
    if (callbackError) {
      void this.stop(conciseError(callbackError, "Chromium raster request could not be written."));
      return;
    }
    if (!callbackDone || !drained) return;
    request.writeDone = true;
    if (request.onDrain) {
      this.child.stdin.removeListener("drain", request.onDrain);
      request.onDrain = null;
    }
    this.finishRequestIfReady(request);
  }

  finishRequestIfReady(request) {
    if (this.inFlight !== request || !request.writeDone || !request.response) return;
    this.clearTimer(this.frameTimer);
    this.frameTimer = null;
    this.inFlight = null;
    if (request.response.error) request.reject(request.response.error);
    else request.resolve(request.response.value);
    this.pump();
    if (this.shared && !this.inFlight) this.holdProcess(false);
  }

  exitError(code, childSignal) {
    const detail = this.stderrSummary();
    const status = childSignal ? `signal ${childSignal}` : `code ${code ?? "unknown"}`;
    return new Error(`Chromium raster worker exited with ${status}.${detail ? ` ${detail}` : ""}`.slice(0, 500));
  }

  childDidClose(code, childSignal) {
    if (this.closed) return;
    let reason = this.stopReason;
    if (!this.closing) {
      if (!this.ready) reason = explainStartFailure(new Error(`Chromium raster worker exited before startup completed. ${this.stderrSummary()}`.slice(0, 500)), "the Chromium export worker");
      else if (this.stdoutLength || this.incomingPixels || this.awaitingPixelsEnd) reason = retryable(new Error("Chromium raster worker ended during a response."));
      else reason = retryable(this.exitError(code, childSignal));
      this.stopReason = reason;
      this.closing = true;
    }
    this.finalize(reason ?? new Error("Chromium rasterizer is closed."));
  }

  clearPending(failure) {
    this.clearTimer(this.startupTimer);
    this.clearTimer(this.frameTimer);
    this.startupTimer = null;
    this.frameTimer = null;
    this.signal?.removeEventListener("abort", this.signalHandler);
    removeWaiting(this);
    if (this.inFlight) {
      if (this.inFlight.onDrain) this.child?.stdin?.removeListener("drain", this.inFlight.onDrain);
      this.inFlight.reject(failure);
      this.inFlight = null;
    }
    for (const request of this.requests.splice(0)) request.reject(failure);
  }

  finalize(reason) {
    if (this.finalized) return;
    this.finalized = true;
    this.incomingPixels = null;
    this.awaitingPixelsEnd = null;
    this.closing = true;
    this.closed = true;
    const failure = reason instanceof Error ? reason : new Error("Chromium rasterizer is closed.");
    this.clearPending(failure);
    this.settleStartupFailure(failure);
    if (this.child) {
      this.child.stdout?.removeListener("data", this.onStdout);
      this.child.stderr?.removeListener("data", this.onStderr);
      this.child.stdin?.removeListener("error", this.onStdinError);
      this.child.removeListener("error", this.onChildError);
      this.child.removeListener("exit", this.onChildExit);
      this.child.removeListener("close", this.onChildClose);
    }
    this.resolveChildClose?.();
    this.dropClaim();
    release(this);
    const onStop = this.onStop;
    this.onStop = null;
    onStop?.(failure);
  }

  settleStartupFailure(error) {
    if (this.startupSettled) return;
    this.startupSettled = true;
    this.rejectStartup(error);
  }

  stop(reason = new Error("Chromium rasterizer is closed.")) {
    if (this.stopPromise) return this.stopPromise;
    this.stopReason = reason instanceof Error ? reason : new Error(String(reason));
    this.closing = true;
    // During startup the caller has no close() handle yet. Its rejection must
    // wait for the child to exit so the caller can safely remove the profile.
    this.clearPending(this.stopReason);

    if (!this.child || this.closed) {
      this.finalize(this.stopReason);
      this.stopPromise = Promise.resolve();
      return this.stopPromise;
    }
    this.stopPromise = (async () => {
      const killTimer = this.setTimer(() => {
        if (!this.closed) {
          try { this.child.kill("SIGKILL"); } catch { /* the close event settles the client */ }
        }
      }, this.dependencies.terminateGraceMs ?? TERMINATE_GRACE_MS);
      killTimer?.unref?.();
      if (!this.closed) {
        try { this.child.kill("SIGTERM"); } catch { /* still wait for close before releasing the slot */ }
      }
      await this.childClosePromise;
      this.clearTimer(killTimer);
      this.finalize(this.stopReason);
    })();
    return this.stopPromise;
  }

  close() {
    return this.stop(new Error("Chromium rasterizer is closed."));
  }
}

// The link by which the page loads `file`, a picture (PNG, JPEG, WebP, GIF or AVIF) inside the
// media folder `folder`, without its bytes going into the SVG (desktop/raster-worker.cjs answers
// it); null for any other file.
export function mediaLink(folder, file) {
  if (!folder || typeof file !== "string" || !path.isAbsolute(file)) return null;
  const relative = path.relative(folder, file);
  if (!relative || relative.startsWith("..") || path.isAbsolute(relative) || !/\.(?:png|jpe?g|webp|gif|avif)$/i.test(file)) return null;
  return `kino-frame://media${pathToFileURL(file).pathname}`;
}

/**
 * Starts the still-frame worker of still-raster.mjs: one Electron worker in `directory` that takes
 * no queue slot, draws each frame with the picture folder its request names (render's `media`),
 * and keeps the process alive only while it draws. Answers { client, ready }: `ready` gives the
 * handle once the page is ready; client.stop() ends it.
 */
export function startSharedRasterClient({ directory, graphics, dependencies = {} }) {
  return startClient({ directory, graphics, shared: true }, dependencies);
}

// Starts one worker. `client` is there at once; `ready` gives its handle once the page is ready.
function startClient(options, dependencies) {
  let client;
  const ready = new Promise((resolve, reject) => {
    client = new ChromiumRasterClient(options, dependencies, resolve, reject);
    if (options.signal) options.signal.addEventListener("abort", client.signalHandler, { once: true });
    if (options.signal?.aborted) client.signalHandler();
    else reserve(client);
  });
  return { client, ready };
}

/**
 * What a graphics setting ("auto", "processor" or a card's name) starts a worker with:
 * { graphics: {env, args} (graphicsLaunch), graphicsKey (graphicsCacheInput: frames drawn with
 * another are not the same pixels) }.
 */
export async function rasterGraphics(setting = "auto", dependencies = {}) {
  if (typeof setting !== "string" || !setting.trim() || setting.length > 120) throw new TypeError("The graphics setting must be \"auto\", \"processor\" or a card's name.");
  const env = dependencies.env ?? process.env;
  const platform = dependencies.platform ?? hostPlatform({ env });
  const cards = graphicsNeedsCards(setting, platform) && env.KINO_RASTER_GPU !== "off"
    ? (await (dependencies.listGraphics ?? listGraphics)()).cards : [];
  const files = dependencies.files ? { files: dependencies.files } : {};
  return { graphics: graphicsLaunch(setting, { platform, env, cards, ...files }), graphicsKey: graphicsCacheInput(setting, env, files) };
}

/**
 * Starts isolated Electron workers that rasterize SVG frames: one by default, which draws one SVG
 * at a time, or `workers` (1 to MAX_RASTER_WORKERS) that draw that many frames at the same time.
 */
// `mediaDirectory` (optional, absolute): the folder whose PNG files the page may load by the links
// that mediaUrl(file) gives, so that big pictures need not travel inside the SVG.
// `claim` (optional): what claimRasterWorkers(workers) answered when the export chose `workers`.
// `onWorkerStopped` (optional): called with { reason, label } when a worker stopped and another
// draws on in its place (createPool).
// `graphics` (optional): "auto" (the default), "processor" or a card's name: which card the workers
// draw on (backend/render-devices.mjs graphicsLaunch). On WSL, and for a card's name on Linux, the
// cards are detected first (once for the server's life). Tests may give `dependencies.platform`,
// `dependencies.env`, `dependencies.files` and `dependencies.listGraphics`.
export async function createChromiumRasterizer(options = {}) {
  const { directory, signal, mediaDirectory, workers = 1 } = options;
  const setting = options.graphics ?? "auto";
  const claim = typeof options.claim === "function" ? options.claim : undefined;
  const onWorkerStopped = typeof options.onWorkerStopped === "function" ? options.onWorkerStopped : undefined;
  let handle, client;
  try {
    validateOptions({ directory, signal, mediaDirectory });
    if (!Number.isSafeInteger(workers) || workers < 1 || workers > MAX_RASTER_WORKERS) {
      throw new RangeError(`Chromium raster workers must be a whole number from 1 to ${MAX_RASTER_WORKERS}.`);
    }
    const dependencies = options.dependencies ?? {};
    if (!dependencies || typeof dependencies !== "object") throw new TypeError("Chromium raster dependencies must be an object.");
    if (signal?.aborted) throw abortError(signal.reason);
    await mkdir(directory, { recursive: true, mode: 0o700 });
    const info = await lstat(directory);
    if (!info.isDirectory() || info.isSymbolicLink()) throw new Error("The Chromium export directory must be a real directory.");
    if (signal?.aborted) throw abortError(signal.reason);
    const { graphics, graphicsKey } = await rasterGraphics(setting, dependencies);
    if (signal?.aborted) throw abortError(signal.reason);
    let ready;
    ({ client, ready } = startClient({ directory, signal, mediaDirectory, graphics, claim }, dependencies));
    handle = await ready;
    if (signal?.aborted) {
      await client.close().catch(() => {});
      throw abortError(signal.reason);
    }
    // Extra workers give back their places in the claim as they start or give up (createPool).
    if (workers === 1) claim?.(Infinity);
    return createChromiumRasterPool({ client, handle }, { directory, signal, mediaDirectory, graphics, graphicsKey,
      workers, claim, onWorkerStopped }, dependencies, { startClient, abortError });
  } catch (error) {
    // No worker of this export starts any more: every place still claimed goes back.
    claim?.(Infinity);
    throw error;
  }
}
