// The pictures of a scene's script layers for an export, a still or a look frame. Before a frame's
// SVG is made, `prepare(times)` draws every script layer the scene shows at those times with the
// shared script renderer (script-frames.mjs), and `frames` hands the PNGs to renderSceneSvg
// (its `scriptFrames` option). Frames are kept in a small cache, so a sheet or a second render
// never draws the same frame twice; a frame that fails draws nothing and becomes one warning
// sentence (a final render is refused with it instead).
//
// The flow for one output frame: export.mjs renderPng / renderQualityFrame
//   -> scripts.prepare([times])        draws what is not cached yet
//   -> frameSvg(... scriptFrames)      renderSceneSvg asks frames.get(id)({layer, time})
//   -> the PNG goes into the SVG as an <image>, like a video frame.
//
// A video input (a playing video on a surface of a 3D scene, say) gets its picture per frame:
// prepare extracts the video's frames for the script frames it is about to draw (never for cached
// ones) with the code a video layer uses, and the renderer hands each draw that frame's file.
import { createHash } from "node:crypto";
import { mkdir, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { createCanvas, loadImage } from "@napi-rs/canvas";
import { heldSceneTime, layerClocks } from "../engine/render.js";
import { evaluateLayer } from "../engine/animation.js";
import { FILE_INPUT_TYPES, frameFor, scriptKey, scriptVideoInputs, scriptVideoTime } from "../engine/scriptLayer.js";
import { hiddenRanges } from "../engine/visibilityOps.js";
import { SCRIPT_MOTION_STEP } from "../engine/quality/scriptMotion.js";
import { createScriptRenderer } from "./script-frames.mjs";
import { extractVideoFrames, resolveLocalMediaPath, webmDecoderArgs } from "./export-media.mjs";
import { makeTempFolder, removeTempFolder } from "./temp-folders.mjs";

const IDLE_CLOSE_MS = 60_000;
const MAX_PIXEL_RATIO = 8;
const MAX_SIDE = 16384;
const MAX_PIXELS = 64_000_000;
// The drawn frames kept between calls, by the bytes of their PNGs (oldest out first).
const CACHE_BYTES = 96 * 1024 * 1024;
/** How many frames past a batch an export extracts of each video input (`videoAhead`). */
export const SCRIPT_VIDEO_AHEAD = 48;

// ------------------------------------------------------------- one renderer per backend process

let shared = null;
let idleTimer = null;
let users = 0;

function keepAlive() {
  clearTimeout(idleTimer);
  idleTimer = null;
}

function closeWhenQuiet() {
  clearTimeout(idleTimer);
  if (users > 0) return;
  idleTimer = setTimeout(() => { void closeScriptRenderer(); }, IDLE_CLOSE_MS);
  idleTimer.unref?.();
}

/** The process's script renderer, started on first use and closed after a quiet minute. */
export function scriptRenderer() {
  shared ??= createScriptRenderer();
  return shared;
}

/** Stops the shared renderer's worker (shutdown, or a quiet minute). The next use starts a new one. */
export async function closeScriptRenderer() {
  clearTimeout(idleTimer);
  idleTimer = null;
  const renderer = shared;
  shared = null;
  await renderer?.close().catch(() => {});
}

// ------------------------------------------------------------- the frame cache

const cache = new Map();
let cachedBytes = 0;

function remember(key, entry) {
  if (cache.has(key)) return;
  cache.set(key, entry);
  cachedBytes += entry.png?.length ?? 0;
  for (const [oldKey, old] of cache) {
    if (cachedBytes <= CACHE_BYTES) break;
    cache.delete(oldKey);
    cachedBytes -= old.png?.length ?? 0;
  }
}

function recall(key) {
  const entry = cache.get(key);
  if (!entry) return null;
  cache.delete(key);
  cache.set(key, entry);
  return entry;
}

/** Empties the frame cache (tests). */
export function clearScriptFrameCache() {
  cache.clear();
  cachedBytes = 0;
}

/** How many frames the cache holds (tests). */
export function scriptFrameCacheSize() {
  return cache.size;
}

// ------------------------------------------------------------- a scene's script layers

// Script layers the scene draws: visible, with every group around them visible.
function shownScriptLayers(scene) {
  const byId = new Map((scene.layers ?? []).map((layer) => [layer.id, layer]));
  const shown = (layer, seen = new Set()) => {
    for (let at = layer; at; at = at.parentId == null ? null : byId.get(at.parentId)) {
      if (seen.has(at.id) || at.visible === false) return false;
      seen.add(at.id);
    }
    return true;
  };
  return (scene.layers ?? []).filter((layer) => layer.type === "script" && typeof layer.script === "string" && shown(layer));
}

/**
 * The pixel ratio a script draws at for an output of `dimensions`: the output's scale over the
 * scene, so a 2x or 4K export gets a sharper picture, bounded so the canvas stays within limits.
 */
export function scriptPixelRatio(scene, dimensions, layer) {
  const scale = Math.max(dimensions.width / (scene.width || dimensions.width), dimensions.height / (scene.height || dimensions.height));
  let ratio = Math.min(MAX_PIXEL_RATIO, Math.max(0.05, Number.isFinite(scale) ? scale : 1));
  const width = Math.max(1, layer?.width ?? 1), height = Math.max(1, layer?.height ?? 1);
  ratio = Math.min(ratio, MAX_SIDE / width, MAX_SIDE / height, Math.sqrt(MAX_PIXELS / (width * height)));
  return Math.round(ratio * 1000) / 1000;
}

/** The warning sentence of a failed frame. */
export function scriptErrorSentence(layer, error) {
  const time = Number.isFinite(error?.time) ? ` at ${error.time.toFixed(2)} s` : "";
  return `script layer "${layer.name ?? layer.id}": ${error?.message ?? "the script failed"}${time} (${error?.phase ?? "draw"})`;
}

const hashOf = (bytes) => createHash("sha256").update(bytes).digest("hex").slice(0, 16);

/**
 * The script layers of `scene` for one render, or null when it has none.
 * - `dimensions`: the output size ({width, height}); it sets the pixel ratio.
 * - `readImage(src, label)`: the bytes of an image input's picture ({buffer}), read the safe way
 *   image layers are (export.mjs readMediaSource).
 * - `warnings`: the render's warnings list; each failing layer adds one {code:"script-layer-error"}.
 * - `final`: a final render, which a failing frame stops with the warning sentence.
 * - `mediaRoot`: the folder of uploaded media, to read a video input's file; without it a video
 *   input gives no picture. `fps`: the frame rate its frames are extracted at.
 * - `videoAhead`: an export sets it, to extract this many frames past the ones asked for, so the
 *   next batches need no FFmpeg run. One window of frames per video input is on disk at a time,
 *   in `directory` (removed with it) or in a temporary folder removed when the call ends.
 * Returns {frames, prepare(times, signal) -> [sentences of this call's failures]}.
 */
export function sceneScriptFrames(scene, { dimensions, readImage, warnings = [], final = false, renderer, only, lane = "default", directory = null, mediaRoot = null, fps = 30, videoAhead = 0 } = {}) {
  const layers = shownScriptLayers(scene).filter((layer) => !only || only.includes(layer.id));
  if (!layers.length) return null;
  const sceneDuration = scene.duration;
  const plans = new Map();
  const failed = new Map();
  // When an export temp directory is given, each drawn script PNG is written once asynchronously
  // so frameSvg can link to it directly without base64 round-trips or main-thread sync I/O.
  const SCRIPT_DISK_BYTES = 256 * 1024 * 1024;
  const written = new Map();
  let scriptFolderReady = null;
  let writtenBytes = 0;
  let nextFile = 0;
  async function writeFrameFile(key, png) {
    if (!directory || !png?.length) return null;
    const existing = written.get(key);
    if (existing) {
      written.delete(key);
      written.set(key, existing);
      return existing.file;
    }
    const folder = path.join(directory, "script-frames");
    scriptFolderReady ??= mkdir(folder, { recursive: true, mode: 0o700 });
    await scriptFolderReady;
    const file = path.join(folder, `script-${nextFile++}.png`);
    await writeFile(file, png, { mode: 0o600 });
    const record = { file, bytes: png.length };
    written.set(key, record);
    writtenBytes += png.length;
    const minKeep = Math.max(64, holdLimit);
    for (const [oldKey, old] of written) {
      if (writtenBytes <= SCRIPT_DISK_BYTES || written.size <= minKeep) break;
      written.delete(oldKey);
      writtenBytes -= old.bytes;
      void rm(old.file, { force: true }).catch(() => {});
    }
    return file;
  }
  // What the latest prepare calls found, by layer then scene time: {kind:"error", error} for a
  // frame that failed, {kind:"empty"} for a visible frame with no pixel drawn (issuesAt, testDraw).
  const outcomes = new Map();
  const note = (layer, time, outcome) => {
    if (!outcomes.has(layer.id)) outcomes.set(layer.id, new Map());
    outcomes.get(layer.id).set(time, outcome);
  };

  // What one layer needs for every frame: its key parts and its image inputs' bytes.
  async function planFor(layer) {
    if (plans.has(layer.id)) return plans.get(layer.id);
    const plan = (async () => {
      // Image, model and rive inputs: their files' bytes (a .glb or .riv is read like a picture).
      const images = {}, models = {};
      const hashes = {};
      for (const input of layer.inputs ?? []) {
        if (input.type !== "image" && !FILE_INPUT_TYPES.includes(input.type)) continue;
        const into = input.type === "image" ? images : models;
        const src = layer.values?.[input.key];
        if (!src) { into[input.key] = null; continue; }
        const media = await readImage(src, `Script layer "${layer.name ?? layer.id}" ${input.type} input "${input.key}"`);
        into[input.key] = media.buffer;
        hashes[input.key] = hashOf(media.buffer);
      }
      const pixelRatio = scriptPixelRatio(scene, dimensions, layer);
      const base = `${scriptKey(layer)}\u0000${layer.name ?? ""}\u0000${pixelRatio}\u0000${JSON.stringify(hashes)}`;
      return { images, models, pixelRatio, base, clocks: layerClocks(scene.layers, layer), videoInputs: scriptVideoInputs(layer), queue: Promise.resolve() };
    })();
    plans.set(layer.id, plan);
    return plan;
  }

  // The frame says what each video input shows: its values hold the file, its time the second.
  const frameKey = (plan, frame) => `${plan.base}\u0000${JSON.stringify(frame)}`;

  // One window of extracted frames per video input: {first, last (file seconds), frames, folder}.
  const windows = new Map();
  let videoFolders = 0;
  // The frames of one video input for the file seconds in `wanted` (ascending): the window kept
  // from an earlier call when it covers them, else a new one (the old folder goes first).
  async function videoWindow(layer, plan, input, wanted, root, signal) {
    const first = wanted[0], last = wanted.at(-1);
    const kept = windows.get(input.id);
    if (kept && first >= kept.first - 1e-6 && last <= kept.last + 1e-6) return kept.frames;
    if (kept) {
      windows.delete(input.id);
      await rm(kept.folder, { recursive: true, force: true }).catch(() => {});
    }
    const times = [...wanted];
    // Frames in a row (an export's batch) are followed by the next ones; scattered moments are not.
    const inARow = wanted.length > 1 && last - first <= (wanted.length * 1.5) / fps;
    if (inARow) for (let ahead = 1; ahead <= videoAhead; ahead += 1) times.push(last + ahead / fps);
    const name = `${layer.name ?? layer.id} ${input.key}`;
    const videoPath = await resolveLocalMediaPath(input.src, mediaRoot, `Script layer “${layer.name ?? layer.id}” video input “${input.key}”`);
    const width = Math.max(2, Math.round((layer.width ?? 1) * plan.pixelRatio)), height = Math.max(2, Math.round((layer.height ?? 1) * plan.pixelRatio));
    // A video layer that is not in the document: it shows the file's second t at scene time t.
    const standIn = { id: input.id, type: "video", name, src: input.src, x: 0, y: 0, width, height, mediaStart: 0, mediaOffset: 0, mediaDuration: 0, animations: [] };
    const folder = path.join(root, `script-video-${videoFolders++}`);
    const frames = await extractVideoFrames(standIn, videoPath, { folder, fps, sceneTimes: times, width, height, signal, warnings,
      decoderArgs: path.extname(videoPath).toLowerCase() === ".webm" ? await webmDecoderArgs(videoPath, signal) : [] });
    if (frames) windows.set(input.id, { first, last: times.at(-1), frames, folder });
    return frames;
  }
  // The plans are settled once prepare has run; the SVG side reads them without waiting.
  const ready = new Map();
  // The frames the latest prepare calls asked for, so the shared cache dropping one (a big export
  // filling it) never loses a frame between prepare and its SVG. At least the frames of the two
  // latest calls: a check prepares a batch of times at once, and draws the next batch ahead.
  const held = new Map();
  let holdLimit = 64;
  const hold = (key, entry) => {
    held.delete(key);
    held.set(key, entry);
    if (held.size > holdLimit) held.delete(held.keys().next().value);
  };

  function record(layer, error) {
    const sentence = scriptErrorSentence(layer, error);
    if (final) throw new Error(`${sentence}. Fix the script (look {mode:"frame", t} shows the frame) before a final render.`);
    if (!failed.has(layer.id)) {
      failed.set(layer.id, sentence);
      warnings.push({ code: "script-layer-error", layerId: layer.id, message: sentence });
    }
    return sentence;
  }

  // One layer's part of a prepare call: draws its frames at `times` that are not cached.
  // Gives {layer, failures: [{error, sceneTimes}]}.
  async function prepareLayer(layer, plan, times, signal, activeRenderer) {
    // Frames by canvas size: a layer whose size animates mounts once per size.
    const missing = new Map();
    for (const sceneTime of times) {
      const time = heldSceneTime(sceneTime, plan.clocks);
      const evaluated = evaluateLayer(layer, time);
      if (evaluated.visible === false) continue;
      const seen = (evaluated.opacity ?? 1) > 0;
      const frame = frameFor(layer, time, { sceneDuration });
      const key = frameKey(plan, frame);
      const known = recall(key);
      if (known) {
        hold(key, known);
        if (directory && known.png && !known.empty && !written.has(key)) await writeFrameFile(key, known.png);
        if (known.empty && seen) note(layer, sceneTime, { kind: "empty" });
        continue;
      }
      const size = `${frame.width}x${frame.height}`;
      if (!missing.has(size)) missing.set(size, new Map());
      const group = missing.get(size);
      if (!group.has(key)) group.set(key, { frame, at: [] });
      group.get(key).at.push({ sceneTime, seen });
    }
    const failures = [];
    // The video inputs' frames for the script frames about to be drawn.
    const videos = new Map();
    const videoKeys = plan.videoInputs.map((input) => input.key);
    let ownFolder = null;
    try {
      if (mediaRoot && missing.size) {
        const drawnTimes = [...missing.values()].flatMap((group) => [...group.values()].map((entry) => entry.frame.time));
        for (const input of plan.videoInputs) {
          if (!input.src) continue;
          const wanted = [...new Set(drawnTimes.map((time) => scriptVideoTime(input.from, time)))].sort((a, b) => a - b);
          const root = directory ?? (ownFolder ??= await makeTempFolder("kino-script-"));
          try {
            videos.set(input.key, await videoWindow(layer, plan, input, wanted, root, signal));
          } catch (error) {
            if (error?.name === "AbortError" || signal?.aborted) throw error;
            const failure = { message: error?.message ?? String(error), phase: "load", time: times[0] ?? 0 };
            return { layer, failures: [{ error: failure, sceneTimes: times }] };
          }
        }
      }
      for (const group of missing.values()) {
        const keys = [...group.keys()], entries = [...group.values()];
        const { width, height } = entries[0].frame;
        if (!(width > 0 && height > 0)) continue;
        // Each frame's picture file of every video input (null: no file, or no frame there).
        const files = entries.map((entry) => Object.fromEntries(plan.videoInputs.map((input) => [input.key,
          videos.get(input.key)?.frameFor(scriptVideoTime(input.from, entry.frame.time)) ?? null])));
        const results = await activeRenderer.render({ script: layer.script, width, height, pixelRatio: plan.pixelRatio,
          frames: entries.map((entry) => entry.frame), images: plan.images, models: plan.models, signal, name: layer.name ?? "", lane,
          ...(videoKeys.length ? { videos: files } : {}) });
        const fileWrites = [];
        results.forEach((result, index) => {
          const shown = entries[index].at;
          if (result.error) {
            failures.push({ error: result.error, sceneTimes: shown.map((item) => item.sceneTime) });
          } else {
            // A frame drawn without a video's picture is not kept for later renders.
            if (plan.videoInputs.every((input) => !input.src || files[index][input.key])) remember(keys[index], result);
            hold(keys[index], result);
            if (directory && result.png && !result.empty) fileWrites.push(writeFrameFile(keys[index], result.png));
            if (result.empty) for (const { sceneTime, seen } of shown) if (seen) note(layer, sceneTime, { kind: "empty" });
          }
        });
        if (fileWrites.length) await Promise.all(fileWrites);
      }
    } finally {
      if (ownFolder) {
        for (const input of plan.videoInputs) windows.delete(input.id);
        await removeTempFolder(ownFolder);
      }
    }
    return { layer, failures };
  }

  // Draws what `times` need that is not cached: each layer's missing frames go to the renderer in
  // one request, and distinct layers prepare concurrently across the affinity-routed worker pool
  // while keeping warning/error order deterministic by layer order.
  // Gives {problems: [sentences], at: Map<scene time, [sentences]>}: each time's own failures.
  async function prepareTimes(times, signal) {
    const problems = [];
    const at = new Map();
    const fail = (sceneTime, sentence) => {
      if (!at.has(sceneTime)) at.set(sceneTime, []);
      at.get(sceneTime).push(sentence);
    };
    holdLimit = Math.max(holdLimit, 2 * times.length * layers.length + 16);
    const activeRenderer = renderer ?? scriptRenderer();
    users += 1;
    keepAlive();
    try {
      const layerOutcomes = await Promise.all(layers.map(async (layer) => {
        let plan;
        try {
          plan = await planFor(layer);
        } catch (error) {
          if (error?.name === "AbortError") throw error;
          const failure = { message: error?.message ?? String(error), phase: "load", time: times[0] ?? 0 };
          return { layer, failures: [{ error: failure, sceneTimes: times }] };
        }
        ready.set(layer.id, plan);
        if (!plan.videoInputs.some((input) => input.src)) return prepareLayer(layer, plan, times, signal, activeRenderer);
        // A layer with video inputs draws one call at a time: a later call replaces the window of
        // extracted frames an earlier one is still reading.
        const turn = plan.queue.then(() => prepareLayer(layer, plan, times, signal, activeRenderer));
        plan.queue = turn.catch(() => {});
        return turn;
      }));
      for (const { layer, failures } of layerOutcomes) {
        for (const { error, sceneTimes } of failures) {
          const sentence = record(layer, error);
          problems.push(sentence);
          for (const sceneTime of sceneTimes) {
            note(layer, sceneTime, { kind: "error", error });
            fail(sceneTime, sentence);
          }
        }
      }
    } finally {
      users -= 1;
      closeWhenQuiet();
    }
    return { problems, at };
  }

  const prepare = async (times, signal) => (await prepareTimes(times, signal)).problems;
  // The same for a batch of times, with each time's own sentences: Map<scene time, [sentences]>.
  const prepareEach = async (times, signal) => (await prepareTimes(times, signal)).at;

  // renderSceneSvg's scriptFrames: the cached PNG of the layer's frame at the drawing's time, or
  // nothing (a failed or empty frame).
  const frames = new Map(layers.map((layer) => [layer.id, ({ layer: shown, time }) => {
    const plan = ready.get(layer.id);
    if (!plan) return "";
    const key = frameKey(plan, frameFor(shown, time, { sceneDuration }));
    const entry = held.get(key) ?? recall(key);
    if (!entry?.png || entry.empty) return "";
    const file = written.get(key)?.file;
    return file ? { buffer: entry.png, mimeType: "image/png", file } : { buffer: entry.png, mimeType: "image/png" };
  }]));

  // The problems prepare found at one scene time: [{layerId, kind: "error"|"empty", message?}]
  // (check's script rules read them off the frame; message is the error sentence).
  const issuesAt = (time) => layers.flatMap((layer) => {
    const outcome = outcomes.get(layer.id)?.get(time);
    if (!outcome) return [];
    return [{ layerId: layer.id, kind: outcome.kind, ...(outcome.error ? { message: scriptErrorSentence(layer, outcome.error) } : {}) }];
  });

  // One layer's drawn picture ({png, empty}) at a scene time after prepare, or null: not drawn,
  // failed, or hidden there (scriptPictureChanges reads it).
  const pictureAt = (layerId, sceneTime) => {
    const layer = layers.find((entry) => entry.id === layerId);
    const plan = layer ? ready.get(layer.id) : null;
    if (!plan) return null;
    const time = heldSceneTime(sceneTime, plan.clocks);
    if (evaluateLayer(layer, time).visible === false) return null;
    const key = frameKey(plan, frameFor(layer, time, { sceneDuration }));
    return held.get(key) ?? recall(key);
  };

  return { frames, prepare, prepareEach, failed, outcomes, issuesAt, pictureAt };
}

// ------------------------------------------------------------- whether a script layer's picture changes

// A small picture is enough to see a change: the scene drawn 320 px wide.
const CHANGE_WIDTH = 320;
// A picture changed when at least this share of its pixels (and 4 or more) moved by more than
// CHANGE_LEVEL in a channel: a turn, a step or a fade shows, a rounding difference does not.
const CHANGE_SHARE = 0.005;
const CHANGE_LEVEL = 24;
/** How long a check waits for the drawing before it judges the layers as still. */
export const PICTURE_CHANGE_MS = 5000;

// Each drawn picture's pixels, decoded once while its cache entry lives.
const decoded = new WeakMap();
async function pixelsOf(entry) {
  if (!decoded.has(entry)) {
    decoded.set(entry, loadImage(entry.png).then((image) => {
      const canvas = createCanvas(image.width, image.height);
      const context = canvas.getContext("2d");
      context.drawImage(image, 0, 0);
      return context.getImageData(0, 0, image.width, image.height);
    }));
  }
  return decoded.get(entry);
}

function pictureChanged(before, after) {
  if (before.width !== after.width || before.height !== after.height) return true;
  const a = before.data, b = after.data;
  const needed = Math.max(4, Math.ceil(CHANGE_SHARE * before.width * before.height));
  let count = 0;
  for (let index = 0; index < a.length; index += 4) {
    if (Math.abs(a[index] - b[index]) > CHANGE_LEVEL || Math.abs(a[index + 1] - b[index + 1]) > CHANGE_LEVEL
      || Math.abs(a[index + 2] - b[index + 2]) > CHANGE_LEVEL || Math.abs(a[index + 3] - b[index + 3]) > CHANGE_LEVEL) {
      count += 1;
      if (count >= needed) return true;
    }
  }
  return false;
}

/**
 * For check's held_static (engine/quality/scriptMotion.js): the script layers `layerIds` of
 * `scene` drawn at `times` (scene seconds) with the shared renderer and frame cache, the scene 320
 * px wide, and whether each one's picture changed from one time to the next:
 * {layerId: [[from, to, changed]]}. Times further apart than `step`, and frames that failed or are
 * hidden, make no pair. Gives null when the drawing did not finish in `timeoutMs` or could not run.
 */
export async function scriptPictureChanges(scene, layerIds, times, { renderer, readImage, mediaRoot, step = SCRIPT_MOTION_STEP, timeoutMs = PICTURE_CHANGE_MS, signal } = {}) {
  const width = Math.min(CHANGE_WIDTH, scene?.width || CHANGE_WIDTH);
  const dimensions = { width, height: Math.max(1, Math.round((width * (scene?.height || width)) / (scene?.width || width))) };
  const drawn = layerIds.length && times.length ? sceneScriptFrames(scene, { dimensions, readImage, mediaRoot, renderer, only: layerIds }) : null;
  if (!drawn) return {};
  const controller = new AbortController();
  const stop = () => controller.abort();
  const timer = setTimeout(stop, timeoutMs);
  signal?.addEventListener("abort", stop, { once: true });
  try {
    await drawn.prepare(times, controller.signal);
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", stop);
  }
  const changes = {};
  for (const layerId of layerIds) {
    const pairs = [];
    let before = null;
    for (const time of times) {
      const entry = drawn.pictureAt(layerId, time);
      const pixels = entry?.png ? await pixelsOf(entry) : null;
      if (before && pixels && time - before.time <= step + 0.011) pairs.push([before.time, time, pictureChanged(before.pixels, pixels)]);
      before = pixels ? { time, pixels } : null;
    }
    if (pairs.length) changes[layerId] = pairs;
  }
  return changes;
}

// ------------------------------------------------------------- the test draw after an edit

const TEST_RATIO = 0.25;
const TEST_LAYERS = 6;
export const TEST_DRAW_MS = 6000;

// The values animations move, from every depth, so a changed animation shows as a changed layer.
function animatedValues(animations) {
  return (animations ?? []).map((animation) => [
    animation?.from?.values, animation?.to?.values, (animation?.keys ?? []).map((key) => key?.value?.values), animatedValues(animation?.animations),
  ]);
}

const drawnBy = (layer) => JSON.stringify([layer.script, layer.inputs, layer.values, layer.width, layer.height, animatedValues(layer.animations)]);

/** The script layers of `after` (a scene) that are new or drew differently in `before` (a scene or null). */
export function changedScriptLayers(before, after) {
  const was = new Map((before?.layers ?? []).filter((layer) => layer.type === "script").map((layer) => [layer.id, drawnBy(layer)]));
  return (after?.layers ?? []).filter((layer) => layer.type === "script" && typeof layer.script === "string" && was.get(layer.id) !== drawnBy(layer));
}

// The start, middle and end of the time a layer shows (the stretches its Hide and Show ops leave).
function testTimes(layer, duration) {
  const total = duration > 0 ? duration : 0;
  const hidden = hiddenRanges(layer.animations ?? [], total);
  let start = 0, end = total;
  if (hidden.length) {
    start = hidden[0].start <= 0 ? hidden[0].end : 0;
    end = hidden.at(-1).end >= total ? hidden.at(-1).start : total;
  }
  if (!(end >= start)) return [];
  return [...new Set([start, (start + end) / 2, end].map((time) => Math.round(time * 100) / 100))];
}

const seconds = (time) => `${time.toFixed(2)} s`;
const listOf = (items) => (items.length < 2 ? items.join("") : `${items.slice(0, -1).join(", ")} and ${items.at(-1)}`);

function errorLine(layer, error, time) {
  const text = String(error?.message ?? "the script failed").replace(/\s+/g, " ").trim();
  const message = text.length > 160 ? `${text.slice(0, 157)}...` : text;
  const at = /\bat \d+\.\d\d s\b/.test(message) ? "" : ` at ${seconds(Number.isFinite(error?.time) ? error.time : time)}`;
  const where = [error?.phase ?? "draw", Number.isInteger(error?.line) ? `line ${error.line}` : null].filter(Boolean).join(", ");
  return `script "${layer.name ?? layer.id}": ${message}${at} (${where})`;
}

/**
 * The lines an edit's receipt shows for the script layers it added or changed: each is drawn at
 * three times (start, middle, end of its visible time) at a small pixel ratio with the shared
 * renderer and frame cache. One line per layer at most: the first failure, else the times that
 * drew nothing; a layer that drew fine adds none.
 * - `before`, `after`: the document before and after the edit.
 * - `renderer`: replaces the shared script renderer (tests).
 * - `readImage(src, label)`: reads an image input's picture, as sceneScriptFrames takes it;
 *   `mediaRoot`: the uploaded media's folder, for video inputs.
 * Never throws: a renderer that cannot run (no Electron) gives no lines; a draw that has not
 * answered in `timeoutMs` gives one line saying so.
 */
export async function testDrawScriptLayers(before, after, { renderer, readImage, mediaRoot, timeoutMs = TEST_DRAW_MS } = {}) {
  const beforeScenes = new Map((before?.scenes ?? []).map((scene) => [scene.id, scene]));
  const jobs = (after?.scenes ?? []).flatMap((scene) => changedScriptLayers(beforeScenes.get(scene.id), scene).map((layer) => ({ scene, layer })));
  if (!jobs.length) return [];
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  const lines = [];
  const work = (async () => {
    for (const { scene, layer } of jobs.slice(0, TEST_LAYERS)) {
      const times = testTimes(layer, scene.duration);
      const dimensions = { width: Math.max(1, Math.round((scene.width || 1) * TEST_RATIO)), height: Math.max(1, Math.round((scene.height || 1) * TEST_RATIO)) };
      const drawn = sceneScriptFrames(scene, { dimensions, readImage, mediaRoot, renderer, only: [layer.id] });
      if (!drawn || !times.length) continue;
      await drawn.prepare(times, controller.signal);
      const outcome = drawn.outcomes.get(layer.id) ?? new Map();
      const failure = times.find((time) => outcome.get(time)?.kind === "error");
      if (failure !== undefined) { lines.push(errorLine(layer, outcome.get(failure).error, failure)); continue; }
      const empty = times.filter((time) => outcome.get(time)?.kind === "empty");
      if (empty.length) lines.push(`script "${layer.name ?? layer.id}" drew nothing at ${listOf(empty.map(seconds))}`);
    }
  })();
  work.catch(() => {});
  const stopped = new Promise((resolve) => controller.signal.addEventListener("abort", () => resolve("timeout"), { once: true }));
  try {
    const outcome = await Promise.race([work.then(() => "done"), stopped]);
    if (outcome === "timeout") return [`script test draw skipped: no answer in ${Math.round(timeoutMs / 1000)} s`];
    return lines;
  } catch {
    // The renderer could not run (no Electron, a worker that stopped): say nothing, the edit stands.
    return [];
  } finally {
    clearTimeout(timer);
  }
}
