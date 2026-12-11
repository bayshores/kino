// Export media reading, local media path validation, GIF frame decoding, and video frame
// extraction shared by backend/export.mjs and its sibling export modules.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { lstat, mkdir, readFile, readdir, realpath, writeFile } from "node:fs/promises";
import { basename, extname, join, resolve, sep } from "node:path";
import { Resvg } from "@resvg/resvg-js";
import { parseGif, parseGifStart } from "../engine/gifDecode.js";
import {
  MEDIA_SAMPLE_TOLERANCE,
  gifFrameIndex,
  hasMediaPlay,
  mediaDesignTime,
  mediaFrameState,
  resolvePlayback,
  videoFrameIndex,
} from "../engine/playback.js";
import { isRemapped, mediaInterpolationOf, mediaMotionBlurOf } from "../engine/mediaTime.js";
import { effectsAt } from "../engine/effects/animation.js";
import { echoTimes, hasEcho } from "../engine/effects/echo.js";
import { visibleByOperations } from "../engine/visibilityOps.js";
import { heldSceneTime, layerClocks, normalizeMediaHref } from "../engine/render.js";
import { runExportProcess as runProcess } from "./export-process.mjs";
import { untaggedImage } from "./image-color.mjs";
import { decodeLottieMediaFrame } from "./lottie-media-frames.mjs";
import { ffmpegCommand, gifFrameFileName, pictureScale, probeMedia, remembered, videoGridArgs, videoGridCount, writeGifFrames } from "./media-probe.mjs";
import { remappedPictures, remappedSource } from "./media-remap.mjs";
import { gifDecodeSlots } from "./gif-decode-slots.mjs";
import { parseMediaSource } from "./media-source.mjs";
import { createGifFrameCache } from "./gif-frame-cache.mjs";
import { inBackground } from "./render-activity.mjs";
import { rasterizeSvgAsset } from "./svg-asset.mjs";
import { checkProxy } from "./check-proxy.mjs";

export const MIME_BY_EXT = {
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".gif": "image/gif",
  ".svg": "image/svg+xml",
  ".avif": "image/avif",
  ".mp4": "video/mp4",
  ".webm": "video/webm",
  ".mov": "video/quicktime",
  ".m4v": "video/mp4",
  ".mp3": "audio/mpeg",
  ".wav": "audio/wav",
  ".m4a": "audio/mp4",
  ".aac": "audio/aac",
  ".ogg": "audio/ogg",
  ".oga": "audio/ogg",
  ".flac": "audio/flac",
};

const missingLocalMedia = new WeakMap();

export function markMissingLocalMedia(error, mediaId) {
  if (error?.code === "ENOENT" && error && typeof error === "object")
    missingLocalMedia.set(error, mediaId);
  return error;
}

export function missingMediaId(error) {
  return error && typeof error === "object" ? missingLocalMedia.get(error) : undefined;
}

export const finite = (value, fallback = 0) =>
  Number.isFinite(Number(value)) ? Number(value) : fallback;

export const clamp = (value, min, max) =>
  Math.max(min, Math.min(max, finite(value, min)));

export const aborted = (signal) => {
  if (!signal?.aborted) return;
  const error = new Error("Export was cancelled.");
  error.name = "AbortError";
  throw error;
};

export function mapGet(map, layer) {
  if (!map) return undefined;
  return map instanceof Map
    ? (map.get(layer.id) ?? map.get(layer.src))
    : (map[layer.id] ?? map[layer.src]);
}

export function colorToRgba(value) {
  if (typeof value !== "string") return null;
  const color = value.trim().toLowerCase();
  const named = {
    black: [0, 0, 0, 1],
    white: [255, 255, 255, 1],
    red: [255, 0, 0, 1],
    green: [0, 128, 0, 1],
    blue: [0, 0, 255, 1],
    yellow: [255, 255, 0, 1],
    orange: [255, 165, 0, 1],
    purple: [128, 0, 128, 1],
    pink: [255, 192, 203, 1],
    gray: [128, 128, 128, 1],
    grey: [128, 128, 128, 1],
    transparent: [0, 0, 0, 0],
  };
  if (named[color]) return named[color];
  const hex = /^#([\da-f]{3,8})$/i.exec(color);
  if (hex) {
    let digits = hex[1];
    if (digits.length === 3 || digits.length === 4)
      digits = [...digits].map((part) => part + part).join("");
    if (digits.length === 6 || digits.length === 8) {
      return [
        parseInt(digits.slice(0, 2), 16),
        parseInt(digits.slice(2, 4), 16),
        parseInt(digits.slice(4, 6), 16),
        digits.length === 8 ? parseInt(digits.slice(6, 8), 16) / 255 : 1,
      ];
    }
  }
  const rgb = /^rgba?\(([^)]+)\)$/.exec(color);
  if (rgb) {
    const components = rgb[1]
      .split(/[ ,/]+/)
      .filter(Boolean)
      .map(Number);
    if (components.length >= 3 && components.slice(0, 3).every(Number.isFinite)) {
      return [
        clamp(components[0], 0, 255),
        clamp(components[1], 0, 255),
        clamp(components[2], 0, 255),
        components.length > 3 ? clamp(components[3], 0, 1) : 1,
      ];
    }
  }
  return null;
}

export function visibleTree(scene) {
  const byId = new Map(
    (scene.layers ?? []).map((layer) => [layer.id, { layer, children: [] }]),
  );
  const roots = [];
  for (const node of byId.values()) {
    const parent = node.layer.parentId == null ? undefined : byId.get(node.layer.parentId);
    if (parent) parent.children.push(node);
    else roots.push(node);
  }
  return roots;
}

export function visibleLayerIds(scene) {
  const ids = new Set();
  const visit = (nodes) => {
    for (const { layer, children } of nodes) {
      if (layer.visible === false) continue;
      ids.add(layer.id);
      visit(children);
    }
  };
  visit(visibleTree(scene));
  return ids;
}

// Canonicalizes a local /api/media/... path inside mediaRoot, rejecting traversal or outside links.
async function resolveCheckedMediaFile(source, mediaRoot, label, { allowGifFrame = false, nonLocalMessage }) {
  normalizeMediaHref(source, {}, undefined, label);
  if (!source.startsWith("/api/media/")) throw new Error(nonLocalMessage);
  if (!mediaRoot) throw new Error(`${label} references ${source}, but no mediaRoot was supplied for export.`);
  // A shared address (?share=...) names the same uploaded file as the plain one.
  const uploaded = parseMediaSource(source);
  if (!allowGifFrame && uploaded?.frame != null)
    throw new Error(`${label} references a GIF frame instead of a video or audio file.`);
  const mediaId = uploaded?.id ?? source.slice("/api/media/".length);
  const rootPath = await realpath(mediaRoot);
  const candidate = resolve(rootPath, mediaId);
  if (!candidate.startsWith(`${rootPath}${sep}`) || basename(candidate) !== mediaId)
    throw new Error(`${label} has an invalid local media path.`);
  let filePath;
  try {
    filePath = await realpath(candidate);
  } catch (error) {
    throw markMissingLocalMedia(error, mediaId);
  }
  if (!filePath.startsWith(`${rootPath}${sep}`))
    throw new Error(`${label} resolves outside the media directory.`);
  return { filePath, rootPath, uploaded, mediaId };
}

export async function readMediaSource(source, mediaRoot, label) {
  if (source && typeof source === "object") {
    if (source.buffer instanceof Uint8Array) {
      const mime = source.mimeType ?? source.type ?? "image/png";
      return { buffer: Buffer.from(source.buffer), mime };
    }
    source = source.href ?? source.src ?? source.url;
  }
  if (source instanceof Uint8Array)
    return { buffer: Buffer.from(source), mime: "image/png" };
  if (typeof source !== "string")
    throw new Error(`${label} is missing media input.`);
  if (/^data:image\/(?:png|jpeg|jpg|webp|gif|avif);base64,[a-z0-9+/=]+$/i.test(source)) {
    const match = /^data:(image\/[a-z0-9.+-]+);base64,([a-z0-9+/=]+)$/i.exec(source);
    return {
      buffer: Buffer.from(match[2], "base64"),
      mime: match[1].toLowerCase(),
    };
  }
  const { filePath, rootPath, uploaded, mediaId } = await resolveCheckedMediaFile(source, mediaRoot, label, {
    allowGifFrame: true,
    nonLocalMessage: `${label} must be a local /api/media/... file or an embedded raster image.`,
  });
  if (uploaded?.frame != null) {
    const cache = createGifFrameCache(join(rootPath, "..", "media-frames"));
    const frame = await cache.openFrame(uploaded.id, filePath, uploaded.frame);
    if (!frame) throw new Error(`${label} references a GIF frame that does not exist.`);
    try { return { buffer: await frame.readFile(), mime: "image/png" }; }
    finally { await frame.close(); }
  }
  const mime = MIME_BY_EXT[extname(filePath).toLowerCase()] ?? "application/octet-stream";
  try {
    return { buffer: await readFile(filePath), mime };
  } catch (error) {
    throw markMissingLocalMedia(error, mediaId);
  }
}

export async function resolveLocalMediaPath(source, mediaRoot, label) {
  if (typeof source !== "string")
    throw new Error(`${label} has no src (no media file). Import the file with project import and set src to the /api/media/... address it answers, or delete the layer.`);
  const { filePath } = await resolveCheckedMediaFile(source, mediaRoot, label, {
    allowGifFrame: false,
    nonLocalMessage: `${label} needs a local /api/media/... source. External files are not fetched.`,
  });
  return filePath;
}

export function toDataUrl({ buffer, mime }) {
  if (!/^image\/(?:png|jpeg|jpg|webp|gif|avif)$/i.test(mime))
    throw new Error(`Only raster images can be embedded in these exports (received ${mime}).`);
  return `data:${mime};base64,${buffer.toString("base64")}`;
}

let transparentMediaSampleCache;
export function transparentMediaSample() {
  if (!transparentMediaSampleCache) {
    const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>';
    transparentMediaSampleCache = {
      buffer: new Resvg(svg, { font: { loadSystemFonts: false } }).render().asPng(),
      mime: "image/png",
    };
  }
  return transparentMediaSampleCache;
}

export function reportMissingMedia(layer, error, warnings) {
  const source = missingMediaId(error);
  if (!source) return false;
  const layerName = String(layer.name ?? layer.id ?? "Layer");
  const kind = layer.type === "video" ? "Video" : "Image";
  warnings.push({
    code: "missing-media",
    layerId: layer.id,
    layerName,
    source,
    message: `${kind} layer “${layerName}” references missing local media “${source}”; its media is transparent in this export.`,
  });
  return true;
}

// Runs a media decoding step; when the export was cancelled meanwhile, reports the cancellation instead.
async function mediaStep(signal, step) {
  try {
    return await step();
  } catch (error) {
    aborted(signal);
    throw error;
  }
}

export async function webmDecoderArgs(path, signal) {
  const result = await remembered("webm-alpha", path, () => runProcess(
    process.env.KINO_FFPROBE ?? process.env.OPEN_MOTION_FFPROBE ?? "ffprobe",
    ["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name:stream_tags=alpha_mode", "-of", "json", path],
    signal,
  ));
  const stream = JSON.parse(result).streams?.[0];
  // Muxers write the tag as alpha_mode or ALPHA_MODE (some WebM files use the latter).
  const alphaMode = Object.entries(stream?.tags ?? {}).find(([name]) => name.toLowerCase() === "alpha_mode")?.[1];
  if (String(alphaMode) !== "1") return [];
  // FFmpeg's native VP8/VP9 decoders discard WebM's auxiliary alpha stream.
  if (stream.codec_name === "vp9") return ["-c:v", "libvpx-vp9"];
  if (stream.codec_name === "vp8") return ["-c:v", "libvpx"];
  return [];
}

/**
 * The moments a media layer's picture comes from, one for each rendered time that draws the layer.
 * Returns [{at, clock, state}].
 */
function mediaMoments(layer, sceneTimes, clocks = [], operations = false) {
  const moments = [];
  const animations = operations ? layer.animations ?? [] : null;
  for (const entry of sceneTimes) {
    const time = heldSceneTime(typeof entry === "number" ? entry : entry.time, clocks);
    const drawn = resolvePlayback(layer, time);
    if (!drawn.visible || !mediaFrameState(layer, drawn.time).visible) continue;
    const at = typeof entry === "number" ? time : heldSceneTime(entry.frameTime, clocks);
    const clock = at === time ? drawn : resolvePlayback(layer, at);
    if (animations && !visibleByOperations(animations, drawn.time) && !visibleByOperations(animations, clock.time)) continue;
    moments.push({ at, clock, state: mediaFrameState(layer, clock.time) });
  }
  return moments;
}

function gifFramesShown(layer, durations, sceneTimes, design = false, clocks = []) {
  if (design) return new Set([gifFrameIndex(durations, mediaDesignTime(layer))]);
  const shown = new Set();
  for (const { state } of mediaMoments(layer, sceneTimes, clocks)) shown.add(gifFrameIndex(durations, state.sourceTime));
  return shown;
}

/** GIF problems found before decoding (too large, or not decodable by browsers), from gifDecode.js. */
export function isGifError(error) {
  return error?.code === "GIF_TOO_LARGE" || error?.code === "GIF_UNREADABLE";
}

/** Decodes the GIF frames an export shows into PNG files, with the editor's decoder and browser rules. */
export async function gifPlayFrames(layers, gif, { folder, sceneTimes, design = false, signal, slots = gifDecodeSlots, clocksFor = () => [] }) {
  const shown = new Set();
  for (const layer of layers)
    for (const index of gifFramesShown(layer, gif.durations, sceneTimes, design, clocksFor(layer))) shown.add(index);
  if (!shown.size) return null;
  await mkdir(folder, { mode: 0o700 });
  await mediaStep(signal, () => slots.run(() => writeGifFrames(gif, folder, { frames: shown, signal }), { signal }));
  const frames = gif.durations.map((_, index) => {
    if (!shown.has(index)) return undefined;
    let bytes;
    const file = join(folder, gifFrameFileName(index));
    return {
      mimeType: "image/png",
      // Chromium loads the file itself by link (chromiumFrameMaps).
      file,
      get buffer() {
        bytes ??= readFileSync(file);
        return bytes;
      },
    };
  });
  return { durations: gif.durations, frames };
}

/** The times inside a video file (seconds) that the given scene times show, skipping hidden times. */
export function videoSourceTimes(layer, sceneTimes, design = false, clocks = [], shown = false) {
  if (design) return [{ time: mediaDesignTime(layer), playing: false }];
  const times = [];
  const echoed = hasEcho(layer) ? [...sceneTimes, ...echoTimes(sceneTimes.map((entry) => (typeof entry === "number" ? entry : entry.frameTime ?? entry.time)),
    (time) => effectsAt(layer, time).find((frame) => frame.effect.key === "echo")?.parameters)].sort((a, b) => (a.time ?? a) - (b.time ?? b)) : sceneTimes;
  for (const { at, clock, state } of mediaMoments(layer, echoed, clocks, shown)) {
    const held = clock.time !== at;
    times.push({ time: state.sourceTime, playing: state.playing && !held });
  }
  return times;
}

// Limits on FFmpeg runs per video layer. exportScene can lower them for tests (`videoLimits`).
export const VIDEO_LIMITS = {
  maxPhaseGrids: 4,
  maxExtraSamples: 64,
  windowFrames: 180,
};

const SAME_TIME = 1e-6;
export const sampleKey = (time) => time.toFixed(6);

function onGridPhase(sample, first, fps) {
  const frames = (sample - first) * fps;
  return Math.abs(frames - Math.round(frames)) <= MEDIA_SAMPLE_TOLERANCE * fps;
}

const VIDEO_STRETCH_GAP = 2;
const MAX_SELECT_TERMS = 256;

/**
 * The sorted sample indexes of a grid (`count` samples from `first` at `fps`) that `samples`
 * can show, or null when nearly all are needed or too scattered for one select filter.
 */
export function gridSamplesKept(samples, first, fps, count) {
  const kept = new Set([count - 1]);
  for (const sample of samples) kept.add(videoFrameIndex(sample, first, fps, count));
  if (kept.size * 2 > count) return null;
  const sorted = [...kept].sort((a, b) => a - b);
  let terms = 0;
  for (const [index, value] of sorted.entries()) if (index === 0 || sorted[index - 1] !== value - 1) terms += 1;
  return terms > MAX_SELECT_TERMS ? null : sorted;
}

/** FFmpeg filters that pass only the grid samples `kept` (sorted indexes; runs as between()). */
export function selectSamples(kept) {
  const terms = [];
  for (let index = 0; index < kept.length;) {
    let end = index;
    while (end + 1 < kept.length && kept[end + 1] === kept[end] + 1) end += 1;
    terms.push(end === index ? `eq(n\\,${kept[index]})` : `between(n\\,${kept[index]}\\,${kept[end]})`);
    index = end + 1;
  }
  return `trim=end_frame=${kept.at(-1) + 1},select=${terms.join("+")}`;
}

function keptPosition(kept, index) {
  let low = 0, high = kept.length - 1, found = 0;
  while (low <= high) {
    const middle = (low + high) >> 1;
    if (kept[middle] <= index) { found = middle; low = middle + 1; } else high = middle - 1;
  }
  return found;
}

function videoStretches(sortedTimes) {
  const stretches = [];
  for (const time of sortedTimes) {
    const current = stretches.at(-1);
    if (current && time - current.last <= VIDEO_STRETCH_GAP) current.last = time;
    else stretches.push({ first: time, last: time });
  }
  return stretches;
}

const UNCOMPRESSED_FROM_PIXELS = 640 * 360;

/** Extracts the video frames an export shows, as PNG files sized for the layer. */
export async function extractVideoFrames(layer, videoPath, { folder, fps, sceneTimes, design = false, width, height, decoderArgs, signal, warnings, limits = VIDEO_LIMITS, flowCacheDir, shared = {}, allNeeded, checkCache = null, clocks = [], shown = true, proxy = false }) {
  aborted(signal);
  const needed = videoSourceTimes(layer, sceneTimes, design, clocks, shown);
  if (!needed.length) return null;
  aborted(signal);
  await mkdir(folder, { mode: 0o700 });
  const label = `Video layer “${layer.name ?? layer.id}”`;
  const remapped = isRemapped(layer) || mediaInterpolationOf(layer) !== "nearest" || mediaMotionBlurOf(layer) > 0;
  const plainRemap = remapped && mediaMotionBlurOf(layer) === 0 && (design || mediaInterpolationOf(layer) !== "flow");
  const cacheKey = checkCache && (!remapped || plainRemap) ? await checkCache.keyFor(videoPath, { needed, width, height, fps, decoderArgs, design, limits,
    ...(remapped ? { mode: design ? "nearest" : mediaInterpolationOf(layer) } : {}) }) : null;
  const cached = cacheKey ? checkCache.get(cacheKey) : null;
  if (cached) return keptPictures(cached, folder);
  shared.probe ??= mediaStep(signal, () => probeMedia(videoPath, { signal }));
  const probe = await shared.probe;
  const end = probe.duration > 0 ? probe.duration : Infinity;
  if (remapped) {
    const input = plainRemap && proxy ? await checkProxy(videoPath, { probe, width, height, decoderArgs }) : null;
    shared.remap ??= mediaStep(signal, () => remappedSource(layer, videoPath, allNeeded ?? needed, { end, width, height, fileSize: probe, decoderArgs, design, signal, warnings, flowCacheDir, input }));
    const source = await shared.remap;
    const pictures = await mediaStep(signal, () => remappedPictures(source, needed, { folder, width, height, signal }));
    if (cacheKey) await keepPictures(checkCache, cacheKey, needed, end, pictures.frameFor);
    return pictures;
  }
  const clampToEnd = (time) => Math.min(time, end);
  const filters = [pictureScale(width, height, probe)];
  const ffmpeg = ffmpegCommand();
  const input = proxy ? (await checkProxy(videoPath, { probe, width, height, decoderArgs })) ?? videoPath : videoPath;
  const uncompressed = width * height >= UNCOMPRESSED_FROM_PIXELS ? ["-compression_level", "0", "-pred", "none"] : [];

  const extractGrid = async (prefix, first, last) => {
    const count = videoGridCount(first, last, fps);
    const keep = gridSamplesKept(needed.map((item) => clampToEnd(item.time)), first, fps, count);
    await runProcess(ffmpeg, videoGridArgs({
      input,
      output: join(folder, `${prefix}%06d.png`),
      firstTime: first,
      fps,
      count: keep ? keep.length : count,
      decoderArgs,
      filters: keep ? [selectSamples(keep), ...filters] : filters,
      outputArgs: ["-an", "-sn", "-dn", ...uncompressed, "-start_number", "0"],
    }), signal);
    const pattern = new RegExp(`^${prefix}\\d{6}\\.png$`);
    const written = (await readdir(folder)).filter((name) => pattern.test(name)).length;
    const wanted = keep ? keep.length : count;
    if (written === 0) throw new Error(`${label} produced no readable frames.`);
    if (written !== wanted) throw new Error(`${label} produced ${written} of ${wanted} frames.`);
    const file = (index) => join(folder, `${prefix}${String(index).padStart(6, "0")}.png`);
    return { first, count, path: keep ? (index) => file(keptPosition(keep, index)) : file };
  };
  const gridIndex = ({ first, count }, sample, tolerance = MEDIA_SAMPLE_TOLERANCE) => {
    const gridTime = (index) => first + index / fps;
    if (sample >= end && gridTime(count - 1) >= end - MEDIA_SAMPLE_TOLERANCE) return count - 1;
    const index = videoFrameIndex(sample, first, fps, count);
    return sample >= first - tolerance && Math.abs(sample - gridTime(index)) <= tolerance ? index : -1;
  };

  const playing = needed.filter((item) => item.playing);
  const gridTimes = (playing.length ? playing : needed).map((item) => clampToEnd(item.time)).sort((a, b) => a - b);
  const mains = [];
  for (const stretch of videoStretches(gridTimes))
    mains.push(await extractGrid(mains.length ? `stretch-${mains.length}-` : "", stretch.first, stretch.last));
  const grids = [...mains];
  const gridPathFor = (sample, tolerance) => {
    for (const grid of grids) {
      const index = gridIndex(grid, sample, tolerance);
      if (index >= 0) return grid.path(index);
    }
    return null;
  };

  const phases = [];
  const playingTimes = playing.map((item) => clampToEnd(item.time)).sort((a, b) => a - b);
  for (const sample of playingTimes) {
    if (mains.some((grid) => gridIndex(grid, sample) >= 0)) continue;
    const phase = phases.find((group) => onGridPhase(sample, group.first, fps) && sample - group.last <= VIDEO_STRETCH_GAP);
    if (phase) phase.last = sample;
    else phases.push({ first: sample, last: sample });
  }
  for (const phase of phases.slice(0, limits.maxPhaseGrids))
    grids.push(await extractGrid(`phase-${grids.length}-`, phase.first, phase.last));

  const pictures = new Map();
  const between = new Map();
  for (const item of needed) {
    const sample = clampToEnd(item.time);
    const key = sampleKey(sample);
    if (pictures.has(key) || between.has(key)) continue;
    const found = gridPathFor(sample, item.playing ? MEDIA_SAMPLE_TOLERANCE : SAME_TIME);
    if (found) pictures.set(key, found);
    else between.set(key, sample);
  }
  let extractions = 0;
  for (const [key, sample] of between) {
    if (extractions >= limits.maxExtraSamples) break;
    const output = join(folder, `held-${extractions}.png`);
    await runProcess(ffmpeg, videoGridArgs({
      input, output, firstTime: sample, fps, count: 1, decoderArgs, filters,
      outputArgs: ["-an", "-sn", "-dn", "-update", "1"],
    }), signal);
    try { await lstat(output); }
    catch { throw new Error(`${label} produced no readable frame at ${sample.toFixed(3)} s.`); }
    pictures.set(key, output);
    extractions += 1;
  }
  if (between.size > extractions && warnings && !warnings.some((warning) => warning.code === "video-frames-approximated")) {
    warnings.push({
      code: "video-frames-approximated",
      message: "A video needs too many separate frame extractions. Some exported frames show the closest earlier video frame instead.",
    });
  }
  const frameFor = (sourceTime) => {
    const sample = clampToEnd(sourceTime);
    const main = mains.findLast((grid) => grid.first <= sample + MEDIA_SAMPLE_TOLERANCE) ?? mains[0];
    return pictures.get(sampleKey(sample)) ?? gridPathFor(sample) ?? main.path(videoFrameIndex(sample, main.first, fps, main.count));
  };
  if (cacheKey) await keepPictures(checkCache, cacheKey, needed, end, frameFor);
  return { frameFor };
}

async function keepPictures(checkCache, cacheKey, needed, end, frameFor) {
  const kept = new Map();
  let bytes = 0;
  for (const item of needed) {
    const key = sampleKey(Math.min(item.time, end));
    if (kept.has(key)) continue;
    kept.set(key, await readFile(frameFor(item.time)));
    bytes += kept.get(key).byteLength;
    if (bytes > (checkCache.maxEntryBytes ?? Infinity)) return;
  }
  checkCache.set(cacheKey, end, kept);
}

async function keptPictures({ end, pictures }, folder) {
  const paths = new Map();
  for (const [key, buffer] of pictures) {
    const file = join(folder, `kept-${paths.size}.png`);
    await writeFile(file, buffer);
    paths.set(key, file);
  }
  const times = [...paths.keys()].map(Number).sort((a, b) => a - b);
  return {
    frameFor(sourceTime) {
      const sample = Math.min(sourceTime, end);
      const exact = paths.get(sampleKey(sample));
      if (exact) return exact;
      const before = times.findLast((time) => time <= sample) ?? times[0];
      return paths.get(sampleKey(before));
    },
  };
}

export const VIDEO_EXTRACTIONS_AT_ONCE = 3;

/** Runs `jobs` (async functions) `atOnce` at a time; throws the first failure after running ones end. */
export async function extractVideoJobs(jobs, atOnce = VIDEO_EXTRACTIONS_AT_ONCE) {
  let next = 0, failed = false;
  const worker = async (first) => {
    while (!failed && next < jobs.length) {
      const job = jobs[next++];
      try { await (first ? job() : inBackground(job)); }
      catch (error) { failed = true; throw error; }
    }
  };
  const ended = await Promise.allSettled(Array.from({ length: Math.min(atOnce, jobs.length) }, (_, index) => worker(index === 0)));
  const failure = ended.find((result) => result.status === "rejected");
  if (failure) throw failure.reason;
}

/** Loads visible image, GIF, and video layer assets and extracts or plans their frames. */
export async function prepareLayerMedia(
  scene,
  options,
  mediaRoot,
  { directory, format, fps, samples, design = false, dimensions, signal, warnings, gifSlots, videoLimits, flowCacheDir, windowFrames = 0, checkCache = null, proxy = false, trackBright = () => false } = {},
) {
  const videoPlans = [];
  const images = new Map();
  const imageSources = new Map();
  const brightImages = new Map();
  const imageFrames = new Map();
  const gifs = new Map();
  const lottieGifStills = new Map();
  const untaggedImages = new Map();
  const videos = new Map();
  const videoSources = new Map();
  let videoFolders = 0;
  const videoJobs = [];
  const lottieVideoIds = new Set();
  const lottieVideoLayerIds = new Set();
  const videoAudioLayers = [];
  const audioLayers = [];
  let animatedGif = false;
  const renderedIds = visibleLayerIds(scene);
  for (const layer of scene.layers) {
    if (layer.visible === false || !renderedIds.has(layer.id)) continue;
    if (layer.type === "image") {
      const source = mapGet(options.embedMedia, layer) ?? layer.src;
      let media;
      try {
        media = await readMediaSource(source, mediaRoot, `Image layer “${layer.name ?? layer.id}”`);
      } catch (error) {
        aborted(signal);
        if (!reportMissingMedia(layer, error, warnings)) throw error;
        media = transparentMediaSample();
      }
      if (media.mime === "image/svg+xml")
        media = { buffer: rasterizeSvgAsset(media.buffer, dimensions), mime: "image/png" };
      media = await untaggedImage(media, untaggedImages);
      if (format === "lottie" && media.mime === "image/gif") {
        const time = mediaDesignTime(layer);
        const key = `${createHash("sha256").update(media.buffer).digest("hex")}@${time}`;
        if (!lottieGifStills.has(key)) {
          const still = decodeLottieMediaFrame(media, { directory, signal, runProcess, time });
          still.catch(() => {});
          lottieGifStills.set(key, still);
        }
        try { media = await lottieGifStills.get(key); }
        catch (error) {
          if (!isGifError(error)) throw error;
          throw new Error(`Image layer “${layer.name ?? layer.id}” cannot draw its GIF. ${error.message}`, { cause: error });
        }
        animatedGif ||= media.animated;
      } else if (media.mime === "image/gif") {
        const key = createHash("sha256").update(media.buffer).digest("hex");
        let gif = gifs.get(key);
        if (!gif) {
          gif = { parsed: null, error: null, still: null, stillError: null, dataUrl: toDataUrl(media), layers: [] };
          try { gif.parsed = parseGif(media.buffer); }
          catch (error) {
            if (!isGifError(error)) throw error;
            gif.error = error;
            try { gif.still = parseGifStart(media.buffer); }
            catch (stillError) { if (!isGifError(stillError)) throw stillError; gif.stillError = stillError; }
          }
          gifs.set(key, gif);
        }
        if (gif.error && hasMediaPlay(layer))
          throw new Error(`Image layer “${layer.name ?? layer.id}” cannot play its GIF. ${gif.error.message}`, { cause: gif.error });
        if (gif.stillError)
          throw new Error(`Image layer “${layer.name ?? layer.id}” cannot draw its GIF. ${gif.stillError.message}`, { cause: gif.stillError });
        gif.layers.push(layer);
        images.set(layer.id, gif.dataUrl);
        continue;
      }
      images.set(layer.id, toDataUrl(media));
      if (format === "lottie") imageSources.set(layer.id, media);
      if (trackBright(layer)) brightImages.set(layer.id, media.buffer);
    }
    if (layer.type === "video") {
      if (format === "lottie") {
        let source;
        try {
          source = await readMediaSource(mapGet(options.embedMedia, layer) ?? layer.src, mediaRoot, `Video layer “${layer.name ?? layer.id}”`);
        } catch (error) {
          aborted(signal);
          if (!reportMissingMedia(layer, error, warnings)) throw error;
          const transparent = transparentMediaSample();
          images.set(layer.id, toDataUrl(transparent));
          imageSources.set(layer.id, transparent);
          lottieVideoLayerIds.add(layer.id);
          continue;
        }
        const frame = await decodeLottieMediaFrame(source, { directory, signal, runProcess, time: mediaDesignTime(layer) });
        images.set(layer.id, toDataUrl(frame));
        imageSources.set(layer.id, frame);
        lottieVideoIds.add(layer.id);
        lottieVideoLayerIds.add(layer.id);
        continue;
      }
      let frames = mapGet(options.videoFrames ?? options.frameInputs, layer);
      if (typeof frames === "function")
        throw new Error(`Video layer “${layer.name ?? layer.id}” needs a frame array or a local uploaded video file.`);
      if (frames != null) {
        if (!Array.isArray(frames)) frames = [frames];
        if (!frames.length) throw new Error(`Video layer “${layer.name ?? layer.id}” has an empty frame array.`);
        const prepared = [];
        for (const frame of frames) {
          const media = await readMediaSource(frame, mediaRoot, `Video frame for “${layer.name ?? layer.id}”`);
          prepared.push({ time: finite(frame?.time ?? frame?.timestamp, NaN), src: toDataUrl(media) });
        }
        videos.set(layer.id, prepared);
      } else {
        let videoPath;
        try {
          videoPath = await resolveLocalMediaPath(layer.src, mediaRoot, `Video layer “${layer.name ?? layer.id}”`);
        } catch (error) {
          aborted(signal);
          if (!reportMissingMedia(layer, error, warnings)) throw error;
          videos.set(layer.id, [{ time: 0, src: toDataUrl(transparentMediaSample()) }]);
          continue;
        }
        const extension = extname(videoPath).toLowerCase();
        if (!String(MIME_BY_EXT[extension] ?? "").startsWith("video/"))
          throw new Error(`Video layer “${layer.name ?? layer.id}” references an unsupported video file.`);
        const pixelWidth = Math.max(2, Math.round((finite(layer.width) * dimensions.width) / finite(scene.width, 1)));
        const pixelHeight = Math.max(2, Math.round((finite(layer.height) * dimensions.height) / finite(scene.height, 1)));
        const extraction = {
          fps, design, width: pixelWidth, height: pixelHeight,
          decoderArgs: extension === ".webm" ? await webmDecoderArgs(videoPath, signal) : [],
          signal, warnings, limits: videoLimits, flowCacheDir, checkCache, proxy,
          clocks: layerClocks(scene.layers, layer),
        };
        const folder = `video-${videoFolders++}`;
        videoSources.set(layer.id, { layer, videoPath, extraction });
        const allNeeded = windowFrames ? videoSourceTimes(layer, samples, design, extraction.clocks, true) : null;
        if (allNeeded && new Set(allNeeded.map((item) => sampleKey(item.time))).size > windowFrames) {
          videoPlans.push({ layer, videoPath, folder, extraction: { ...extraction, shared: {}, allNeeded } });
        } else {
          videoJobs.push(async () => {
            const extracted = await extractVideoFrames(layer, videoPath, { ...extraction, folder: join(directory, folder), sceneTimes: samples });
            if (extracted) videos.set(layer.id, extracted);
          });
        }
      }
      if (layer.src) videoAudioLayers.push(layer);
    }
    if (layer.type === "audio" && layer.src) audioLayers.push(layer);
  }
  await extractVideoJobs(videoJobs);
  let gifFolders = 0;
  for (const gif of gifs.values()) {
    if (!gif.layers.length) continue;
    const frames = await gifPlayFrames(gif.layers, gif.parsed ?? gif.still, {
      folder: join(directory, `gif-${gifFolders++}`), sceneTimes: samples, design, signal, slots: gifSlots,
      clocksFor: (layer) => layerClocks(scene.layers, layer),
    });
    if (frames) for (const layer of gif.layers) imageFrames.set(layer.id, frames);
  }
  if (format === "lottie") {
    const video = lottieVideoIds.size > 0;
    if (video || animatedGif) warnings.push({
      code: video && animatedGif ? "lottie-media-first-frame" : video ? "lottie-video-first-frame" : "lottie-gif-first-frame",
      message: `${video && animatedGif ? "Videos and animated GIFs" : video ? "Videos" : "Animated GIFs"} can't be fully exported to Lottie. Only one still frame of each has been exported: the frame where its Play range starts.`,
    });
  }
  return {
    images, imageSources, imageFrames, videos, videoPlans, videoSources, brightImages,
    lottieVideoIds, lottieVideoLayerIds, renderedIds, videoAudioLayers, audioLayers,
  };
}
