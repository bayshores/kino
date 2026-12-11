// Scene-level export analysis: per-layer luma/edge/brightness measurements for auto effects,
// morph cut optical-flow frame interpolation, and LUT / line-art sidecar loading.
import { createCanvas, loadImage } from "@napi-rs/canvas";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { basename, join } from "node:path";
import { enabledAnimations } from "../engine/animationEnabled.js";
import { EDGE_PERCENTILE } from "../engine/effects/edgeLines.js";
import { GLOW_LEVEL_SLOTS, GLOW_PERCENTILES } from "../engine/effects/glow.js";
import { layersLutSources, loadedLut, missingLut } from "../engine/effects/lutFiles.js";
import { layersLineArtSources } from "../engine/lineArt.js";
import { MORPH_SAME_SHOT, interpolateFrame, morphFlows, morphJoins, shotDifference } from "../engine/morphCut.js";
import { layerClocks } from "../engine/render.js";
import { speechPieces } from "../engine/speech.js";
import { runExportProcess as runProcess } from "./export-process.mjs";
import { readLineArt } from "./line-art.mjs";
import { ffmpegCommand } from "./media-probe.mjs";
import { makeTempFolder, removeTempFolder } from "./temp-folders.mjs";
import {
  aborted,
  extractVideoFrames,
  missingMediaId,
  readMediaSource,
  resolveLocalMediaPath,
  videoSourceTimes,
} from "./export-media.mjs";

// Grades that normalize (duotone, tritone, color-look section-grade; engine/effects/relight.js)
// map the layer's own luma range to the full range before their colors.
export function normalizesLevels(animation) {
  if (animation?.kind !== "effect" || animation.enabled === false || animation.to?.normalize === false) return false;
  // A duotone or tritone saved before normalize existed has none and is not measured.
  return ((animation.effect === "duotone" || animation.effect === "tritone") && animation.to?.normalize === true) ||
    (animation.effect === "color-look" && animation.to?.look === "section-grade") || readsEdges(animation);
}

// An edge-lines whose threshold is "auto" reads the layer's measured edges (engine/effects/edgeLines.js).
const readsEdges = (animation) => animation?.kind === "effect" && animation.enabled !== false &&
  animation.effect === "edge-lines" && animation.to?.threshold === "auto";

// A glow whose threshold is "auto" (here or in its from) reads the layer's brightness (glow.js autoGlowRamp).
export const readsBrightness = (animation) => animation?.kind === "effect" && animation.enabled !== false &&
  animation.effect === "glow" && animation.to?.mode !== "behind" && (animation.to?.threshold === "auto" || animation.from?.threshold === "auto");

/** Whether `layer` has an auto glow, also inside an animation group (group_animations). */
export const glowReadsLayer = (layer) => enabledAnimations(layer?.animations).some(readsBrightness);

/** [start, top] for an auto glow: the GLOW_PERCENTILES of the pictures' luma (0..1), or null. */
export const layerBrightness = (pictures) => lumaPercentiles(pictures, GLOW_PERCENTILES);

// `measured` levels with an auto glow's [start, top] in its slots (edge-lines' slots null when absent).
function withBrightness(measured, bright) {
  const levels = [...measured, ...Array(Math.max(0, GLOW_LEVEL_SLOTS[0] - measured.length)).fill(null)];
  levels[GLOW_LEVEL_SLOTS[0]] = bright[0];
  levels[GLOW_LEVEL_SLOTS[1]] = bright[1];
  return levels;
}

// A still image file's pixels as {width, height, data} RGBA.
async function stillPicture(buffer) {
  const image = await loadImage(buffer);
  const canvas = createCanvas(image.width, image.height);
  canvas.getContext("2d").drawImage(image, 0, 0);
  const { width, height, data } = canvas.getContext("2d").getImageData(0, 0, image.width, image.height);
  return { width, height, data };
}

/**
 * The [start, top] luma an auto glow on `layer` (an image or video layer of `scene`) reads, measured
 * as a render would (LEVEL_SAMPLES pictures over the scene for a video), or null.
 */
export async function measureLayerBrightness(scene, layer, { mediaRoot, signal } = {}) {
  if (!layer?.src || (layer.type !== "image" && layer.type !== "video")) return null;
  const file = await resolveLocalMediaPath(layer.src, mediaRoot, `Layer “${layer.name ?? layer.id}”`);
  if (layer.type === "image") return layerBrightness([await stillPicture(await readFile(file))]);
  const duration = Math.max(0.001, Number(scene.duration) || 1);
  const times = Array.from({ length: LEVEL_SAMPLES }, (_, index) => duration * (index + 0.5) / LEVEL_SAMPLES);
  const directory = await makeTempFolder("kino-brightness-");
  try {
    const pictures = [];
    for (const [index, entry] of videoSourceTimes(layer, times, false, layerClocks(scene.layers, layer)).entries()) {
      if (!entry) continue;
      const output = join(directory, `${index}.png`);
      await runProcess(ffmpegCommand(), ["-hide_banner", "-nostdin", "-loglevel", "error", "-ss", String(Math.max(0, entry.time)), "-i", file, "-frames:v", "1", "-vf", "scale=480:-2", "-y", output], signal);
      pictures.push(await stillPicture(await readFile(output)));
    }
    return pictures.length ? layerBrightness(pictures) : null;
  } finally { await removeTempFolder(directory); }
}

const BLACK_ROW = 0.08;

/**
 * [threshold, top, bottom, left, right, height] for an auto edge-lines: the EDGE_PERCENTILE of the
 * pictures' one-pixel luma differences and black bar shares on each side.
 */
export function layerEdges(pictures, adapt = 1) {
  if (!pictures.length) return null;
  const { width, height } = pictures[0];
  const same = pictures.filter((picture) => picture.width === width && picture.height === height);
  const exponent = 1 - 0.6 * Math.min(1, Math.max(0, adapt));
  const gray = (data, index) => ((0.2126 * data[index] + 0.7152 * data[index + 1] + 0.0722 * data[index + 2]) / 255) ** exponent;
  const rowMax = (y) => Math.max(...same.map(({ data }) => { let most = 0; for (let x = 0; x < width; x += 4) most = Math.max(most, gray(data, (y * width + x) * 4)); return most; }));
  const columnMax = (x) => Math.max(...same.map(({ data }) => { let most = 0; for (let y = 0; y < height; y += 4) most = Math.max(most, gray(data, (y * width + x) * 4)); return most; }));
  const black = BLACK_ROW ** exponent;
  const count = (size, maxAt) => { let n = 0; while (n < size / 4 && maxAt(n) < black) n += 1; return n; };
  const top = count(height, rowMax), bottom = count(height, (n) => rowMax(height - 1 - n));
  const left = count(width, columnMax), right = count(width, (n) => columnMax(width - 1 - n));
  const histogram = new Uint32Array(512);
  let total = 0;
  for (const { data } of same) for (let y = top + 2; y < height - bottom - 3; y += 2) for (let x = left + 2; x < width - right - 3; x += 2) {
    const at = (y * width + x) * 4;
    const here = gray(data, at);
    const step = Math.abs(here - gray(data, at + 4)) + Math.abs(here - gray(data, at + width * 4));
    histogram[Math.min(511, Math.round(step * 255))] += 1;
    total += 1;
  }
  if (!total) return null;
  let seen = 0, value = 0;
  for (; value < 511; value += 1) { seen += histogram[value]; if (seen >= EDGE_PERCENTILE * total) break; }
  return [Math.max(0.01, value / 255), top / height, bottom / height, left / width, right / width, height];
}

// The 2nd and 98th percentile luma (0..1) of RGBA pictures, counting only opaque pixels.
export const lumaLevels = (pictures) => lumaPercentiles(pictures, [0.02, 0.98]);

// The `shares` percentiles of Rec. 709 luma (0..1) of RGBA pictures, every 4th pixel, opaque only.
function lumaPercentiles(pictures, shares) {
  const histogram = new Uint32Array(256);
  let total = 0;
  for (const { data } of pictures) for (let index = 0; index < data.length; index += 16) {
    if (data[index + 3] < 128) continue;
    histogram[Math.round(0.2126 * data[index] + 0.7152 * data[index + 1] + 0.0722 * data[index + 2])] += 1;
    total += 1;
  }
  if (!total) return null;
  const at = (share) => {
    let seen = 0;
    for (let value = 0; value < 256; value += 1) { seen += histogram[value]; if (seen >= share * total) return value / 255; }
    return 1;
  };
  return shares.map(at);
}

// Levels by video file and source times: a look at another frame measures nothing again.
const measuredLevels = new Map();
const LEVEL_SAMPLES = 6;

/** Map(layer id -> [low, high, ...]) for layers whose grade normalizes or whose glow is auto. */
export async function measureSceneLevels(scene, videoSources, { directory, signal, warnings, brightImages }) {
  const levels = new Map();
  let folders = 0;
  for (const layer of scene.layers) {
    const source = videoSources.get(layer.id);
    const animations = enabledAnimations(layer.animations);
    const glow = glowReadsLayer(layer);
    if (!source && glow && brightImages?.has(layer.id)) {
      const picture = await stillPicture(brightImages.get(layer.id)).catch(() => null);
      const bright = picture && layerBrightness([picture]);
      if (bright) levels.set(layer.id, withBrightness([null, null], bright));
      continue;
    }
    const grade = animations.some(normalizesLevels);
    if (!source || !(grade || glow)) continue;
    const duration = Math.max(0.001, Number(scene.duration) || 1);
    const times = Array.from({ length: LEVEL_SAMPLES }, (_, index) => duration * (index + 0.5) / LEVEL_SAMPLES);
    const edgeEffect = animations.find(readsEdges);
    const adapt = Number.isFinite(edgeEffect?.to?.adapt) ? edgeEffect.to.adapt : 0;
    const key = `${source.videoPath}|${JSON.stringify(videoSourceTimes(layer, times, false, source.extraction.clocks).map((entry) => entry?.time ?? null))}${edgeEffect ? `|edges ${adapt}` : ""}${glow ? "|glow" : ""}`;
    if (!measuredLevels.has(key)) {
      const pictures = [];
      const folder = join(directory, `levels-${folders++}`);
      await mkdir(folder, { mode: 0o700 });
      for (const [index, time] of times.entries()) {
        aborted(signal);
        const picture = await videoPictureAt(source, time, join(folder, String(index))).catch(() => null);
        if (picture) pictures.push(picture);
      }
      const edges = edgeEffect && pictures.length ? layerEdges(pictures, adapt) : null;
      const range = pictures.length ? lumaLevels(pictures) : null;
      const bright = glow && range ? layerBrightness(pictures) : null;
      const measured = edges && range ? [...range, ...edges] : range;
      if (pictures.length) measuredLevels.set(key, bright ? withBrightness(measured, bright) : measured);
      else warnings?.push({ code: "grade-levels-unmeasured", layerId: layer.id,
        message: grade
          ? `Could not read pictures of “${layer.name ?? layer.id}” (file ${basename(String(source.videoPath ?? layer.src ?? "unknown"))}) to measure its levels; its grade is drawn without normalize. Import the clip again (project import, a 1080p mp4 copy reads best), or set normalize:false on the grade so no levels are needed.`
          : `Could not read pictures of “${layer.name ?? layer.id}” (file ${basename(String(source.videoPath ?? layer.src ?? "unknown"))}) to measure its brightness; its glow threshold "auto" is drawn at 0.7. Import the clip again (project import, a 1080p mp4 copy reads best), or give the glow a threshold number.` });
      if (measuredLevels.size > 64) measuredLevels.delete(measuredLevels.keys().next().value);
    }
    const measured = measuredLevels.get(key);
    if (measured) levels.set(layer.id, measured);
  }
  return levels;
}

// One picture of a video layer at scene time `time`, as {width, height, data} RGBA.
async function videoPictureAt({ layer, videoPath, extraction }, time, folder) {
  const frames = await extractVideoFrames(layer, videoPath, { ...extraction, folder, sceneTimes: [time], shown: false });
  const source = frames && videoSourceTimes(layer, [time], false, extraction.clocks)[0];
  if (!source) return null;
  const image = await loadImage(await readFile(frames.frameFor(source.time)));
  const canvas = createCanvas(image.width, image.height);
  const context = canvas.getContext("2d");
  context.drawImage(image, 0, 0);
  const { width, height, data } = context.getImageData(0, 0, image.width, image.height);
  return { width, height, data: new Uint8ClampedArray(data) };
}

/** Morph cuts (engine/morphCut.js): returns Map(layer id -> {start, end, files}). */
export async function morphPictures(scene, videoSources, { directory, fps, frameTimes, signal, warnings }) {
  const morphs = new Map();
  const cuts = morphJoins(scene, speechPieces).filter((cut) => videoSources.has(cut.outgoing.id) && videoSources.has(cut.incoming.id) &&
    frameTimes.some((entry) => { const time = typeof entry === "number" ? entry : entry.time; return time >= cut.start - 1e-6 && time <= cut.end + 1e-6; }));
  for (const [number, cut] of cuts.entries()) {
    aborted(signal);
    const folder = join(directory, `morph-${number}`);
    await mkdir(folder, { mode: 0o700 });
    const last = await videoPictureAt(videoSources.get(cut.outgoing.id), cut.join - 1 / fps / 2, join(folder, "a"));
    const first = await videoPictureAt(videoSources.get(cut.incoming.id), cut.join, join(folder, "b"));
    const flows = last && first ? morphFlows(last, first) : null;
    if (!flows || shotDifference(flows) > MORPH_SAME_SHOT) {
      warnings.push({ code: "morph-cut-skipped", message: `The morph cut into “${cut.incoming.name}” was left a plain cut: ${flows ? "the frames on each side of the join look like two different shots" : "its frames could not be read"}.` });
      continue;
    }
    const count = Math.max(2, Math.round((cut.end - cut.start) * fps));
    const files = [];
    for (let index = 0; index < count; index += 1) {
      aborted(signal);
      const frame = interpolateFrame(last, first, (index + 0.5) / count, flows);
      const canvas = createCanvas(frame.width, frame.height);
      const context = canvas.getContext("2d");
      const image = context.createImageData(frame.width, frame.height);
      image.data.set(frame.data);
      context.putImageData(image, 0, 0);
      const file = join(folder, `${String(index).padStart(4, "0")}.png`);
      await writeFile(file, canvas.toBuffer("image/png"));
      files.push(file);
    }
    const morph = { start: cut.start, end: cut.end, files };
    morphs.set(cut.outgoing.id, morph);
    morphs.set(cut.incoming.id, morph);
  }
  return morphs;
}

/** Loads and parses the .cube LUT files used by drawn layers in `scene`. */
export async function loadSceneLuts(scene, mediaRoot, renderedIds, signal) {
  const luts = new Map();
  const layers = scene.layers.filter((layer) => layer.visible !== false && renderedIds.has(layer.id));
  for (const source of layersLutSources(layers)) {
    aborted(signal);
    try {
      const { buffer } = await readMediaSource(source, mediaRoot, `The LUT ${source}`);
      luts.set(source, loadedLut(source, buffer.toString("utf8")));
    } catch (error) {
      if (error?.name === "AbortError") throw error;
      luts.set(source, missingMediaId(error) ? missingLut(source) : { error: error.message });
    }
  }
  return luts;
}

/** Loads the line-art sidecar files traced by drawn path layers in `scene`. */
export async function loadSceneLineArt(scene, mediaRoot, renderedIds, signal) {
  const files = new Map();
  const layers = scene.layers.filter((layer) => layer.visible !== false && renderedIds.has(layer.id));
  for (const source of layersLineArtSources(layers)) {
    aborted(signal);
    const data = await readLineArt(source, mediaRoot);
    if (data.error) throw new Error(data.error);
    files.set(source, data);
  }
  return files;
}
