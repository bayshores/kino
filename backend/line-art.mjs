// trace_image {layer, lines:true}: a clip's subject as drawn lines (engine/lineArt.js traces). The
// clip's frames are read small (LINE_SIDE on the long side), on twos (or at frameRate drawings a
// second), with the cut-out's alpha as the matte when the clip has a cut-out, so only the subject is
// traced. The drawings go in a side file in the media folder, named from the file's size and
// modified time and the settings (the same trace answers at once from it), and the project gets one
// path layer that holds only {src, of, detail, frameRate}: the renderer draws the drawing its clip
// shows (export.mjs and the dashboard load the file, render.js lineArt).
//
// Side files: <uuid-shaped hash>.lines beside the media, at most LINE_ART_BYTES together; the
// oldest written go first. Tracing runs only when the op is called.
import { spawn } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { readFile, readdir, rename, rm, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import { createCanvas, loadImage } from "@napi-rs/canvas";
import { LINE_ART_VERSION, LINE_DEFAULTS, loadedLineArt, traceLines } from "../engine/lineArt.js";
import { createLayer, parseDocument } from "../engine/model.js";
import { mediaFrameState } from "../engine/playback.js";
import { clipShowWindow } from "../engine/cutoutTiming.js";
import { mediaIdFromSource } from "../engine/replaceMedia.js";
import { ffmpegCommand } from "./media-probe.mjs";
import { probeVideo } from "./cutout/cutout.mjs";

// The traced frame's long side, px. Measured on a 640x360 test clip: 480 keeps a face's eyes and
// mouth as separate strokes; it costs about LINE_MS a drawing (see the receipt's msPerDrawing).
export const LINE_SIDE = 480;
// All .lines side files together (a guess: 10 s of a busy clip on twos is about 2 MB).
export const LINE_ART_BYTES = 256 * 1024 * 1024;
// Drawings in one trace at most: 60 s on twos (a guess at the longest rotoscoped shot).
const MAX_DRAWINGS = 720;
// The animated values a line layer takes over from its clip (cut_out's outline does the same).
const MOVE_KEYS = new Set(["x", "y", "scaleX", "scaleY", "rotation", "skewX", "skewY", "opacity", "anchorX", "anchorY"]);
const PLACE_KEYS = ["parentId", "x", "y", "width", "height", "rotation", "scaleX", "scaleY", "skewX", "skewY", "anchor", "anchorX", "anchorY",
  "rotateX", "rotateY", "perspective", "playbackWindows"];

const lineFile = (mediaRoot, src) => {
  const id = mediaIdFromSource(src);
  return id && id.endsWith(".lines") ? path.join(mediaRoot, id) : null;
};

// Parsed side files, keyed by their path, size and modified time (8 entries, the oldest out).
const KEPT = 8;
const kept = new Map();

/** A side file's drawings ({width, height, times, paths}) or {error}, parsed once per size and modified time. */
export async function readLineArt(src, mediaRoot) {
  const file = mediaRoot ? lineFile(mediaRoot, src) : null;
  if (!file) return { error: `The line art ${src} is not a line art file in kino's media folder.` };
  let info;
  try { info = await stat(file); } catch { return { error: `The line art ${src} is missing; trace the clip again (trace_image lines:true).` }; }
  const stamp = `${info.size}:${Math.round(info.mtimeMs)}`;
  const known = kept.get(file);
  if (known?.stamp === stamp) return known.data;
  return remember(file, stamp, loadedLineArt(src, await readFile(file, "utf8")));
}

function remember(file, stamp, data) {
  kept.delete(file);
  kept.set(file, { stamp, data });
  if (kept.size > KEPT) kept.delete(kept.keys().next().value);
  return data;
}

// Keeps the side files within LINE_ART_BYTES, oldest first; `keep` is never deleted.
async function trimSideFiles(mediaRoot, keep) {
  const names = (await readdir(mediaRoot)).filter((name) => name.endsWith(".lines"));
  const files = [];
  for (const name of names) {
    try { const info = await stat(path.join(mediaRoot, name)); files.push({ name, size: info.size, time: info.mtimeMs }); } catch { /* gone */ }
  }
  let total = files.reduce((sum, item) => sum + item.size, 0);
  for (const item of files.sort((a, b) => a.time - b.time || a.name.localeCompare(b.name))) {
    if (total <= LINE_ART_BYTES) break;
    if (item.name === keep) continue;
    await rm(path.join(mediaRoot, item.name), { force: true });
    total -= item.size;
  }
}

// Luma (and the alpha as a matte, when the picture has any) of RGBA pixels.
function lumaOf(rgba, count) {
  const gray = new Uint8Array(count), alpha = new Uint8Array(count);
  let matte = false;
  for (let p = 0, i = 0; p < count; p += 1, i += 4) {
    const a = rgba[i + 3];
    alpha[p] = a;
    if (a < 250) matte = true;
    // Over black, so the matte's edge is an edge too (the subject's silhouette).
    gray[p] = Math.round(((0.2126 * rgba[i] + 0.7152 * rgba[i + 1] + 0.0722 * rgba[i + 2]) * a) / 255);
  }
  return { gray, mask: matte ? alpha : null };
}

const gridOf = (width, height) => {
  const factor = Math.min(1, LINE_SIDE / Math.max(width, height));
  // Even sizes: FFmpeg's scale keeps them exact.
  return { width: Math.max(2, 2 * Math.round((width * factor) / 2)), height: Math.max(2, 2 * Math.round((height * factor) / 2)) };
};

// Every `step`-th frame of a video from `from` seconds for `span` seconds, as RGBA, each handed to `each`.
async function readVideoFrames({ file, from, span, step, grid, alpha, each }) {
  const args = ["-hide_banner", "-nostdin", "-v", "error", ...(alpha ? ["-c:v", "libvpx-vp9"] : []), "-ss", String(from), "-t", String(span), "-i", file,
    "-vf", `select='not(mod(n\\,${step}))',scale=${grid.width}:${grid.height}:flags=area,format=rgba`, "-fps_mode", "passthrough",
    "-frames:v", String(MAX_DRAWINGS), "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"];
  const size = grid.width * grid.height * 4;
  let buffered = Buffer.alloc(0), index = 0;
  await new Promise((resolve, reject) => {
    const child = spawn(ffmpegCommand(), args, { stdio: ["ignore", "pipe", "pipe"] });
    let error = "";
    child.stdout.on("data", (chunk) => {
      buffered = buffered.length ? Buffer.concat([buffered, chunk]) : chunk;
      while (buffered.length >= size) {
        each(new Uint8Array(buffered.subarray(0, size)), index);
        index += 1;
        buffered = buffered.subarray(size);
      }
    });
    child.stderr.on("data", (chunk) => { error = (error + chunk).slice(-400); });
    child.on("error", reject);
    child.on("close", (code) => (code === 0 ? resolve() : reject(new Error(`FFmpeg could not read the clip for line art: ${error.trim().slice(0, 200)}`))));
  });
  return index;
}

// The source seconds a clip plays over the scene: [first, last].
function playedRange(layer, scene) {
  if (layer.type !== "video") return [0, 0];
  const times = [];
  for (let k = 0; k <= 96; k += 1) {
    const state = mediaFrameState(layer, (k / 96) * scene.duration);
    if (state.visible !== false && Number.isFinite(state.sourceTime)) times.push(state.sourceTime);
  }
  return times.length ? [Math.min(...times), Math.max(...times)] : [0, 0];
}

/** The drawings of a clip: {version, width, height, rate, times, paths, strokes, points, ms}. */
async function traceClip({ file, isVideo, alpha, range, rate, detail }) {
  const times = [], paths = [];
  let strokes = 0, points = 0, ms = 0;
  const trace = (rgba, grid) => {
    const started = performance.now();
    const { gray, mask } = lumaOf(rgba, grid.width * grid.height);
    const traced = traceLines(gray, grid.width, grid.height, { mask, detail });
    ms += performance.now() - started;
    strokes = Math.max(strokes, traced.strokes); points = Math.max(points, traced.points);
    return traced.d;
  };
  if (!isVideo) {
    const image = await loadImage(file);
    const grid = gridOf(image.width, image.height);
    const canvas = createCanvas(grid.width, grid.height), context = canvas.getContext("2d");
    context.drawImage(image, 0, 0, grid.width, grid.height);
    times.push(0); paths.push(trace(context.getImageData(0, 0, grid.width, grid.height).data, grid));
    return { version: LINE_ART_VERSION, ...grid, rate: 0, times, paths, strokes, points, ms };
  }
  const probe = await probeVideo(file);
  const grid = gridOf(probe.width, probe.height);
  const step = Math.max(1, Math.round(probe.fps / rate));
  // From a frame on the drawing grid, so the same frames are drawn whatever part is traced.
  const first = Math.floor((range[0] * probe.fps) / step) * step;
  const from = first / probe.fps, span = Math.max(1 / probe.fps, range[1] - from + 1 / probe.fps);
  await readVideoFrames({ file, from, span, step, grid, alpha, each: (rgba, index) => {
    times.push(Math.round(((first + index * step) / probe.fps) * 10000) / 10000);
    paths.push(trace(rgba, grid));
  } });
  if (!times.length) throw new Error("no frames could be read from the clip for line art.");
  return { version: LINE_ART_VERSION, ...grid, rate: probe.fps / step, times, paths, strokes, points, ms };
}

/** Runs one translated trace_image {lines:true} op on `document`: {document, summary, warnings}. */
export async function applyLineArt(document, op, { mediaRoot } = {}) {
  if (!op.layerId) throw new Error("trace_image lines:true needs layer: the video or image layer to draw (media works only without lines).");
  if (op.detail !== undefined && !(typeof op.detail === "number" && op.detail >= 0 && op.detail <= 1)) throw new Error("detail is from 0 (outline and main lines) to 1 (every edge).");
  if (op.frameRate !== undefined && !(typeof op.frameRate === "number" && op.frameRate >= 1 && op.frameRate <= 30)) throw new Error("frameRate is drawings a second, 1 to 30 (12 is on twos at 24 fps).");
  for (const key of ["region", "colors", "smooth", "minArea", "background", "as", "time"]) if (op[key] !== undefined) throw new Error(`${key} is for trace_image without lines; lines:true traces the whole clip.`);
  const scene = document.scenes.find((item) => item.id === op.sceneId);
  if (!scene) throw new Error("trace_image needs a scene.");
  const layer = scene.layers.find((item) => item.id === op.layerId);
  if (!layer) throw new Error(`No layer "${op.layerId}" in this scene.`);
  if (layer.type !== "video" && layer.type !== "image") throw new Error(`trace_image lines:true reads a video or image layer, and "${layer.name}" is a ${layer.type} layer.`);
  // The cut-out (the subject with its matte as alpha): the layer itself, or the copy cut_out made of it.
  const cutout = layer.cutoutOf ? layer : scene.layers.find((item) => item.cutoutOf === layer.id && item.type === layer.type && item.cutoutOutput !== "matte");
  const src = (cutout ?? layer).src;
  const id = mediaIdFromSource(src);
  const file = id && mediaRoot ? path.join(mediaRoot, id) : null;
  if (!file || !existsSync(file)) throw new Error(`the clip ${JSON.stringify(src)} is not in kino's media library; import it with project {action:"import", file} and use its src.`);
  const isVideo = layer.type === "video";
  const detail = op.detail ?? LINE_DEFAULTS.detail;
  // On twos: half the clip's frames up to 30 fps, about 12 drawings a second above it.
  const fps = isVideo ? (await probeVideo(file)).fps : 0;
  const rate = op.frameRate ?? layer.frameRate ?? (fps <= 30 ? fps / 2 : fps / Math.round(fps / 12));
  const range = playedRange(layer, scene);
  const info = await stat(file);
  const settings = { v: LINE_ART_VERSION, side: LINE_SIDE, id, size: info.size, mtime: Math.round(info.mtimeMs), detail, rate: Math.round(rate * 1000) / 1000, range: range.map((value) => Math.round(value * 1000) / 1000) };
  const hash = createHash("sha256").update(JSON.stringify(settings)).digest("hex");
  const name = `${hash.slice(0, 8)}-${hash.slice(8, 12)}-${hash.slice(12, 16)}-${hash.slice(16, 20)}-${hash.slice(20, 32)}.lines`;
  const target = path.join(mediaRoot, name), linesSrc = `/api/media/${name}`;
  let data = existsSync(target) ? await readLineArt(linesSrc, mediaRoot) : null;
  const cached = Boolean(data && !data.error);
  if (!cached) {
    data = await traceClip({ file, isVideo, alpha: Boolean(cutout) && /\.webm$/i.test(file), range, rate, detail });
    const { strokes, points, ms, ...saved } = data;
    const temporary = `${target}.${randomUUID()}.tmp`;
    await writeFile(temporary, JSON.stringify({ ...saved, strokes, points, msPerDrawing: Math.round((ms / saved.times.length) * 10) / 10 }), { mode: 0o600 });
    await rename(temporary, target);
    await trimSideFiles(mediaRoot, name);
    data = { ...saved, strokes, points, msPerDrawing: Math.round((ms / saved.times.length) * 10) / 10 };
    const written = await stat(target);
    remember(target, `${written.size}:${Math.round(written.mtimeMs)}`, data);
  }
  if (!data.paths.some(Boolean)) throw new Error(`no lines were found in "${layer.name}": every drawing is empty. Send a higher detail, or trace a clip with a clearer subject.`);

  const taken = new Set(scene.layers.map((item) => item.name));
  const base = op.name ?? "lines";
  let layerName = base;
  for (let n = 2; taken.has(layerName); n += 1) layerName = `${base}-${n}`;
  const lines = createLayer("path", {
    ...(op.groupId ? { id: op.groupId } : {}), name: layerName, cutoutOf: layer.id, allowOverlap: true,
    ...Object.fromEntries(PLACE_KEYS.filter((key) => layer[key] !== undefined).map((key) => [key, structuredClone(layer[key])])),
    lineArt: { src: linesSrc, of: layer.id, detail, frameRate: Math.round(data.rate * 1000) / 1000 },
    path: "M0 0", pathBounds: { x: 0, y: 0, width: data.width, height: data.height }, fillEnabled: false,
    stroke: "#ffffff", strokeWidth: 3,
  });
  const shows = clipShowWindow(layer, scene.duration);
  if (shows) lines.playbackWindows = [...(lines.playbackWindows ?? []), shows];
  // The clip's moves (a push, a slide, a turn, its fades) go on the lines too, so they stay on the subject.
  lines.animations = (layer.animations ?? []).filter((animation) => ["custom", "in", "out", "hide", "show"].includes(animation.kind)
    && [animation.from, animation.to, ...(animation.keys ?? []).map((key) => key.value)].every((values) => Object.keys(values ?? {}).every((key) => MOVE_KEYS.has(key))))
    .map(({ id: _id, ...copy }) => ({ ...structuredClone(copy), id: randomUUID() }));
  const next = parseDocument({ ...document, scenes: document.scenes.map((item) => item === scene ? { ...item, layers: [...item.layers, lines] } : item) });
  const warnings = cutout ? [] : [`trace_image lines: "${layer.name}" has no cut-out, so the whole frame was traced; run cut_out {layer:"${layer.name}"} first to draw only the subject.`];
  return { document: next, warnings, summary: { kind: "trace_image", lines: layerName, drawings: data.times.length, perSecond: Math.round(data.rate * 100) / 100,
    matte: cutout ? "cut-out" : "none", strokes: data.strokes, points: data.points, msPerDrawing: data.msPerDrawing, cached, file: linesSrc } };
}
