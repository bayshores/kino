// Frame rasterization for exports, looks, and checks: output sizing, Chromium/Resvg SVG picture
// linking, frame cache keys, motion blur shutter blending, script batching, and ordered concurrency.
import { createCanvas, loadImage } from "@napi-rs/canvas";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, extname, isAbsolute, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { enabledAnimations } from "../engine/animationEnabled.js";
import { resolveExportDimensions, validateExportDimensions } from "../engine/exportOptions.js";
import { nativePngSize } from "../engine/nativePngSize.js";
import { shutterSampleCount } from "../engine/previewBlur.js";
import { EXPORT_FRAME_URL, escapeXml, renderSceneSvg } from "../engine/render.js";
import { isBackgroundEnabled } from "../engine/sceneBackground.js";
import { isStillFormat } from "../engine/stillFrame.js";
import { sceneNeedsChromium } from "./raster-policy.mjs";
import { renderSettings } from "./render-devices.mjs";
import { renderFrameCache } from "./render-frame-cache.mjs";
import { frameReference } from "./render-output-audit.mjs";
import { encodeRenderPng } from "./render-png.mjs";
import { defaultRenderPool, MAX_SVG_BYTES } from "./render-pool.mjs";
import { createSampleBlend, MAX_MOTION_SAMPLES, motionSampleTimes } from "./render-quality.mjs";
import { stillRasterizer } from "./still-raster.mjs";
import { videoWindows } from "./video-windows.mjs";
import { aborted, clamp, colorToRgba, extractVideoFrames, finite } from "./export-media.mjs";

const EVEN_SIZE_FORMATS = new Set(["mp4", "webm", "mov", "apng"]);
const STILL_EXTENSIONS = { "image/png": "png", "image/jpeg": "jpg", "image/jpg": "jpg", "image/webp": "webp", "image/gif": "gif", "image/avif": "avif" };
const FRAME_LINK = /href="(kino-frame:\/\/media\/[^"]+)"/g;
const EMBEDDED_PICTURE = /(<image\b[^>]*?\s)href="data:(image\/(?:png|jpeg|jpg|webp|gif|avif));base64,([A-Za-z0-9+/]+={0,2})"/gi;
const LINK_PICTURES_FROM = 16 * 1024;
const LINK_KEEP_SVGS = 64;
const LINKED_PICTURE_BYTES = 256 * 1024 * 1024;
const XML_ENTITIES = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'" };
const unescapeXml = (text) => text.replace(/&(amp|lt|gt|quot|apos);/g, (whole, name) => XML_ENTITIES[name]);
const linkedFile = (link) => fileURLToPath(`file://${unescapeXml(link).slice("kino-frame://media".length)}`);

const PICTURE_HASHES = 4096;
const pictureHashes = new Map();
const RANDOM_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const LAYER_ID_ATTRIBUTE = / data-layer-id="([^"]*)"/g;

const BATCH_FRAMES = 16;
const BATCH_PIXELS = 1920 * 1080;
export const BATCH_FRAME_PIXELS = 480 * 270;
const batchable = (svg) => !svg.includes('in="lut"');
export const SCRIPT_BATCH = 8;

export function getOutputSize(scene, options) {
  if (options.size === "native") {
    if (!isStillFormat(options.format)) throw new Error("Native size applies only to still PNG and JPEG exports.");
    return nativePngSize(scene);
  }
  if (options.format === "lottie") return {
    width: Math.max(1, Math.round(finite(scene.width))),
    height: Math.max(1, Math.round(finite(scene.height))),
  };
  if (options.size) {
    const dimensions = resolveExportDimensions(scene, options.size, options.profile ?? options.format);
    validateExportDimensions(dimensions);
    return dimensions;
  }
  const width = finite(scene.width);
  const height = finite(scene.height);
  const portrait = width < height;
  const maxWidth = clamp(options.width ?? (portrait ? 1080 : 1920), 1, 5760);
  const maxHeight = clamp(options.height ?? (portrait ? 1920 : 1080), 1, 5760);
  const explicit = options.width != null || options.height != null;
  const scale = Math.min(maxWidth / width, maxHeight / height, explicit ? 1000 : 1);
  const even = EVEN_SIZE_FORMATS.has(options.format);
  const round = (value) => (even ? Math.max(2, Math.floor(Math.round(value) / 2) * 2) : Math.max(1, Math.round(value)));
  const dimensions = { width: round(width * scale), height: round(height * scale) };
  validateExportDimensions(dimensions);
  return dimensions;
}

export function backgroundIsOpaque(scene) {
  if (!isBackgroundEnabled(scene)) return false;
  if (Array.isArray(scene.backgroundAnimations) && scene.backgroundAnimations.length > 0) return false;
  return colorToRgba(scene.background ?? "#ffffff")?.[3] === 1;
}

function makeRendererOptions(scene, fonts, dimensions) {
  return {
    fitTo: { mode: "width", value: dimensions.width },
    font: { loadSystemFonts: false },
    imageRendering: 0,
  };
}

/** Extracts a long export's video pictures a window of output frames at a time. */
export function videoPictureWindows(media, { directory, frameTimes, windowFrames, samplesFor, signal, limits, flowCacheDir }) {
  return videoWindows({
    directory,
    frameCount: frameTimes.length,
    windowFrames,
    extract: async (first, end, folder) => {
      const sceneTimes = samplesFor(frameTimes.slice(first, end));
      const videos = new Map(media.videos);
      for (const plan of media.videoPlans) {
        const frames = await extractVideoFrames(plan.layer, plan.videoPath, { ...plan.extraction, limits, flowCacheDir, signal, folder: join(folder, plan.folder), sceneTimes });
        if (frames) videos.set(plan.layer.id, frames);
      }
      return { ...media, videos };
    },
  });
}

function chromiumLink(rasterizer, file) {
  const link = rasterizer?.mediaUrl?.(file);
  return link && EXPORT_FRAME_URL.test(link) ? link : null;
}

let resvgLinks = false;
let resvgLinksTried;

function resvgLink(file) {
  if (!resvgLinks || typeof file !== "string" || !isAbsolute(file)) return null;
  const link = `kino-frame://media${pathToFileURL(file).pathname}`;
  return EXPORT_FRAME_URL.test(link) ? link : null;
}

function videoFramesForMedia(media, rasterizer) {
  const videos = new Map();
  for (const [id, source] of media.videos) {
    const morph = media.morphs?.get(id);
    if (Array.isArray(source)) videos.set(id, source);
    else {
      videos.set(id, ({ time, sourceTime }) => {
        const inMorph = morph && time >= morph.start - 1e-6 && time <= morph.end + 1e-6;
        const file = inMorph
          ? morph.files[Math.max(0, Math.min(morph.files.length - 1, Math.floor((time - morph.start) / (morph.end - morph.start) * morph.files.length)))]
          : source.frameFor(sourceTime);
        return chromiumLink(rasterizer, file) ?? (rasterizer ? null : resvgLink(file)) ?? { buffer: readFileSync(file), mimeType: "image/png" };
      });
    }
  }
  return videos;
}

/** The SVG a Resvg worker draws: each linked picture named by its file path. */
export function resvgSvg(svg) {
  if (!svg.includes("kino-frame://media/")) return svg;
  return svg.replace(FRAME_LINK, (whole, link) => {
    const file = linkedFile(link);
    if (!statSync(file, { throwIfNoEntry: false })?.isFile()) throw new Error(`A picture of this frame is missing from the export's folder: ${basename(file)}.`);
    return `href="${escapeXml(file)}"`;
  });
}

/** Probes once per process whether this computer's Resvg loads linked files by path. */
export function resvgReadsFiles() {
  resvgLinksTried ??= (async () => {
    const folder = mkdtempSync(join(tmpdir(), "kino-link-try-"));
    try {
      const file = join(folder, "red.png");
      writeFileSync(file, await encodeRenderPng(new Uint8Array(16).map((_, index) => (index % 4 === 0 || index % 4 === 3 ? 255 : 0)), 2, 2), { mode: 0o600 });
      const link = `kino-frame://media${pathToFileURL(file).pathname}`;
      if (!EXPORT_FRAME_URL.test(link)) return false;
      const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><image width="2" height="2" href="${escapeXml(link)}"/></svg>`;
      const drawn = await defaultRenderPool.render(resvgSvg(svg), { fitTo: { mode: "width", value: 2 }, font: { loadSystemFonts: false }, imageRendering: 0 }, { raw: true });
      return drawn.pixels?.length === 16 && [0, 4, 8, 12].every((at) => drawn.pixels[at] === 255 && drawn.pixels[at + 1] === 0 && drawn.pixels[at + 2] === 0 && drawn.pixels[at + 3] === 255);
    } catch { return false; }
    finally { rmSync(folder, { recursive: true, force: true }); }
  })().then((works) => (resvgLinks = works));
  return resvgLinksTried;
}

const chromiumLinkCache = new WeakMap();

function linkCache(rasterizer) {
  let cache = chromiumLinkCache.get(rasterizer);
  if (!cache) chromiumLinkCache.set(rasterizer, cache = {
    stills: new Map(),
    gifs: new WeakMap(),
    pictures: { entries: new Map(), bytes: 0, svgs: 0, next: 0 },
    folders: new Map(),
  });
  return cache;
}

function linkFolder(rasterizer, directory, name) {
  const folders = linkCache(rasterizer).folders;
  const key = `${name}\0${directory}`;
  if (!folders.has(key)) folders.set(key, mkdtempSync(join(directory, `${name}-`)));
  return folders.get(key);
}

function stillLink(rasterizer, directory, dataUrl) {
  const cache = linkCache(rasterizer).stills;
  if (cache.has(dataUrl)) return cache.get(dataUrl);
  let link = null;
  const match = /^data:(image\/[a-z]+);base64,/i.exec(dataUrl);
  const extension = match && STILL_EXTENSIONS[match[1].toLowerCase()];
  if (extension && directory) {
    const file = join(linkFolder(rasterizer, directory, "chromium-stills"), `still-${cache.size}.${extension}`);
    writeFileSync(file, Buffer.from(dataUrl.slice(match[0].length), "base64"), { mode: 0o600 });
    link = chromiumLink(rasterizer, file);
  }
  cache.set(dataUrl, link);
  return link;
}

/** Writes large embedded SVG <image> data URLs to disk once and links them for Chromium. */
export function linkEmbeddedPictures(svg, rasterizer, directory, { keepSvgs = LINK_KEEP_SVGS * Math.max(1, rasterizer?.workers ?? 1), maxBytes = LINKED_PICTURE_BYTES } = {}) {
  if (!rasterizer?.mediaUrl || !directory || !svg.includes('href="data:image/')) return svg;
  const cache = linkCache(rasterizer).pictures;
  const use = ++cache.svgs;
  const linked = svg.replace(EMBEDDED_PICTURE, (whole, start, type, data) => {
    if (data.length < LINK_PICTURES_FROM) return whole;
    const extension = STILL_EXTENSIONS[type.toLowerCase()];
    const key = `${extension}:${createHash("sha256").update(data).digest("base64url")}`;
    let entry = cache.entries.get(key);
    if (entry) cache.entries.delete(key);
    else {
      const file = join(linkFolder(rasterizer, directory, "chromium-pictures"), `picture-${cache.next++}.${extension}`);
      const bytes = Buffer.from(data, "base64");
      writeFileSync(file, bytes, { mode: 0o600 });
      const link = chromiumLink(rasterizer, file);
      if (!link) { rmSync(file, { force: true }); return whole; }
      entry = { file, link, bytes: bytes.length };
      cache.bytes += entry.bytes;
    }
    entry.use = use;
    cache.entries.set(key, entry);
    return `${start}href="${escapeXml(entry.link)}"`;
  });
  for (const [key, entry] of cache.entries) {
    if (cache.bytes <= maxBytes || entry.use > use - keepSvgs) break;
    rmSync(entry.file, { force: true });
    cache.entries.delete(key);
    cache.bytes -= entry.bytes;
  }
  return linked;
}

/** The frame maps renderSceneSvg reads (imageFrames and videoFrames), with links for Chromium. */
export function chromiumFrameMaps(media, rasterizer) {
  const videoFrames = videoFramesForMedia(media, rasterizer);
  if (!rasterizer?.mediaUrl) return { imageFrames: media.imageFrames, videoFrames };
  const imageFrames = new Map(media.imageFrames);
  const gifs = linkCache(rasterizer).gifs;
  for (const [id, value] of imageFrames) {
    if (!value || typeof value !== "object" || !Array.isArray(value.frames)) continue;
    if (!gifs.has(value)) gifs.set(value, { ...value, frames: value.frames.map((frame) => (frame?.file && chromiumLink(rasterizer, frame.file)) || frame) });
    imageFrames.set(id, gifs.get(value));
  }
  for (const [id, dataUrl] of media.images ?? []) {
    if (imageFrames.has(id) || typeof dataUrl !== "string") continue;
    const link = stillLink(rasterizer, media.directory, dataUrl);
    if (link) imageFrames.set(id, link);
  }
  return { imageFrames, videoFrames };
}

/** Stat-based cache key for every kino-frame://media/ link inside `svg`. */
export function linkedFilesKey(svg) {
  const files = new Set((svg.match(/kino-frame:\/\/media\/[^"'\s<>]+/g) ?? []).map(unescapeXml));
  return [...files].map((link) => {
    try {
      const info = statSync(fileURLToPath(`file://${link.slice("kino-frame://media".length)}`), { bigint: true });
      return `${info.size}:${info.mtimeNs}:${info.ino}`;
    } catch { return "missing"; }
  }).join(",");
}

function scriptFramesForMedia(media, rasterizer) {
  const scripts = media.scripts?.frames;
  if (!scripts || (!rasterizer?.mediaUrl && !resvgLinks)) return scripts;
  const mapped = new Map();
  for (const [id, readFrame] of scripts) {
    mapped.set(id, (arg) => {
      const value = readFrame(arg);
      if (value && typeof value === "object" && value.file) {
        const link = chromiumLink(rasterizer, value.file) ?? (rasterizer ? null : resvgLink(value.file));
        if (link) return link;
      }
      return value;
    });
  }
  return mapped;
}

function frameSvg(scene, time, media, fonts, dimensions, { design = false, rasterizer, mediaTime = time, draft = false, previewBlur = false } = {}) {
  const { imageFrames, videoFrames } = chromiumFrameMaps(media, rasterizer);
  const svg = renderSceneSvg(scene, time, {
    design,
    mediaTime,
    raster: !rasterizer,
    draft,
    previewBlur,
    rasterScale: { x: dimensions.width / scene.width, y: dimensions.height / scene.height },
    embedMedia: media.images,
    imageFrames,
    videoFrames,
    scriptFrames: scriptFramesForMedia(media, rasterizer),
    fonts,
    luts: media.luts,
    lineArt: media.lineArt,
    levels: media.levels,
  }).replace(/^(<svg[^>]*?) width="[^"]+" height="[^"]+"/, `$1 width="${dimensions.width}" height="${dimensions.height}" preserveAspectRatio="none"`);
  return rasterizer ? linkEmbeddedPictures(svg, rasterizer, media.directory) : svg;
}

/** Rewrites an opaque Resvg worker crash with the frame time and active scene effects. */
export function resvgCrashError(error, scene, time) {
  if (error?.code !== "RENDER_WORKER_CRASH" || error.filesChanged) return error;
  const effects = [];
  for (const layer of scene?.layers ?? [])
    for (const operation of enabledAnimations(layer.animations))
      if (operation.kind === "effect") effects.push(`${operation.name ?? operation.effect} (${operation.effect}) on layer "${layer.name ?? layer.id}"`);
  const named = effects.length
    ? `Effects in this scene: ${effects.slice(0, 5).join(", ")}${effects.length > 5 ? `, and ${effects.length - 5} more` : ""}. Turn the one that matches off, or shrink its reach, to find the cause.`
    : "The scene has no effect animations; check large layers, clips and masks.";
  const wrapped = new Error(`Resvg stopped while drawing the frame at ${Number(time).toFixed(3)} s (${error.message.replace(/\.$/, "")}). ${named}`, { cause: error });
  wrapped.code = error.code;
  return wrapped;
}

/** Replaces linked picture paths in `svg` with content hashes for cross-call frame caching. */
export function linkedContentSvg(svg) {
  if (!svg.includes("kino-frame://")) return svg;
  return svg.replace(/kino-frame:\/\/media\/[^"'\s<>]+/g, (link) => {
    const file = linkedFile(link);
    let id;
    try {
      const info = statSync(file, { bigint: true });
      id = `${file}\0${info.size}:${info.mtimeNs}:${info.ino}`;
    } catch { return `${link}#missing`; }
    let hash = pictureHashes.get(id);
    if (!hash) {
      try { hash = createHash("sha256").update(readFileSync(file)).digest("base64url"); } catch { return `${link}#missing`; }
      pictureHashes.set(id, hash);
      if (pictureHashes.size > PICTURE_HASHES) pictureHashes.delete(pictureHashes.keys().next().value);
    }
    return `kino-picture:${extname(file).toLowerCase()}:${hash}`;
  });
}

/** Canonicalizes random UUID layer IDs in `svg` so rebuilt identical scenes hit the frame cache. */
export function renamedLayerIdsSvg(svg, scene) {
  const random = new Set();
  for (const layer of scene?.layers ?? []) if (typeof layer.id === "string" && RANDOM_ID.test(layer.id)) random.add(layer.id);
  if (!random.size) return svg;
  const names = new Map();
  return svg.replace(LAYER_ID_ATTRIBUTE, (whole, id) => {
    if (!random.has(id)) return whole;
    if (!names.has(id)) names.set(id, ` data-layer-id="\u0001${names.size}"`);
    return names.get(id);
  });
}

function frameCacheKey(svg, rendererOptions, { raw, rasterizer, draft, scene }) {
  return renderFrameCache.key(renamedLayerIdsSvg(linkedContentSvg(svg), scene), {
    rendererOptions,
    raw,
    renderer: rasterizer ? "chromium" : "resvg",
    ...(draft ? { draft } : {}),
    ...(rasterizer?.graphicsKey ? { graphics: rasterizer.graphicsKey } : {}),
  });
}

/** Draws a check render's frames with Chromium in batches. */
export async function batchedCheckFrames(scene, times, media, fonts, dimensions, { rasterizer, signal }) {
  const size = Math.max(1, Math.min(BATCH_FRAMES, Math.floor(BATCH_PIXELS / (dimensions.width * dimensions.height))));
  const chunks = [];
  for (let at = 0; at < times.length; at += size) chunks.push(times.slice(at, at + size));
  const rendererOptions = makeRendererOptions(scene, fonts, dimensions);
  const frames = [];
  for await (const { drawn } of orderedFrames(chunks, async (chunk) => {
    const drawn = [];
    const scriptsAt = media.scripts ? await media.scripts.prepareEach(chunk, signal) : null;
    for (const time of chunk) {
      aborted(signal);
      const scriptProblems = scriptsAt?.get(time) ?? [];
      const svg = frameSvg(scene, time, media, fonts, dimensions, { rasterizer, draft: true });
      const key = batchable(svg) ? `batch\n${frameCacheKey(svg, rendererOptions, { raw: true, rasterizer, draft: true, scene })}` : null;
      drawn.push({ time, svg, key, frame: key ? renderFrameCache.get(key) : null, scriptProblems });
    }
    const wanted = drawn.filter((entry) => !entry.frame && entry.key);
    if (wanted.length) {
      const pixels = await rasterizer.renderBatch(wanted.map((entry) => entry.svg), dimensions.width, dimensions.height,
        { label: `the frames at ${wanted[0].time.toFixed(3)} to ${wanted.at(-1).time.toFixed(3)} s`, draft: true });
      aborted(signal);
      wanted.forEach((entry, index) => { entry.frame = pixels[index]; renderFrameCache.set(entry.key, pixels[index]); });
    }
    for (const entry of drawn) entry.frame ??= await renderPng(scene, entry.time, media, fonts, dimensions, { raw: true, rasterizer, signal, draft: true, svg: entry.svg });
    return { drawn };
  }, signal)) {
    for (const { time, frame, scriptProblems } of drawn) {
      const scriptIssues = media.scripts?.issuesAt(time) ?? [];
      frames.push({ time, ...frame, ...(scriptProblems.length ? { warnings: [...new Set(scriptProblems)] } : {}), ...(scriptIssues.length ? { scriptIssues } : {}) });
    }
  }
  return frames;
}

export async function renderPng(scene, time, media, fonts, dimensions, { design = false, raw = false, rasterizer, signal, mediaTime = time, svg, label, draft = false, previewBlur = false, scriptProblems, cache = true } = {}) {
  aborted(signal);
  if (!svg && media.scripts) {
    const failed = await media.scripts.prepare([time], signal);
    scriptProblems?.push(...failed);
  }
  if (!rasterizer) await resvgReadsFiles();
  svg ??= frameSvg(scene, time, media, fonts, dimensions, { design, rasterizer, mediaTime, draft, previewBlur });
  const rendererOptions = makeRendererOptions(scene, fonts, dimensions);
  const key = cache ? frameCacheKey(svg, rendererOptions, { raw, rasterizer, draft, scene }) : null;
  const cached = key ? renderFrameCache.get(key) : null;
  if (cached) return cached;
  let result;
  if (rasterizer) {
    const request = { label: label ?? `the frame at ${Number(time).toFixed(3)} s`, draft };
    result = raw ? await rasterizer.renderPixels(svg, dimensions.width, dimensions.height, request)
      : await rasterizer.render(svg, dimensions.width, dimensions.height, request);
  } else {
    result = await defaultRenderPool.render(resvgSvg(svg), rendererOptions, { signal, raw, draft })
      .catch((error) => { throw resvgCrashError(error, scene, time); });
  }
  aborted(signal);
  if (key) renderFrameCache.set(key, result);
  return result;
}

export function shutterSamples(frameTimes, duration, fps, motionBlur, samplesAt) {
  const samples = new Map();
  for (const frameTime of frameTimes)
    for (const time of motionSampleTimes(frameTime, duration, fps, motionBlur, samplesAt(frameTime)))
      samples.set(`${time}@${frameTime}`, { time, frameTime });
  return [...samples.values()];
}

async function blendedPng(blended, dimensions) {
  return {
    buffer: await encodeRenderPng(blended.pixels, dimensions.width, dimensions.height),
    reference: frameReference(blended.pixels, dimensions.width, dimensions.height),
    ...dimensions,
  };
}

function roundHalfEven(value) {
  const whole = Math.floor(value);
  if (value - whole !== 0.5) return Math.round(value);
  return whole % 2 === 0 ? whole : whole + 1;
}

const ONE_255TH = Math.fround(1 / 255);
const LITTLE_ENDIAN = new Uint8Array(new Uint32Array([1]).buffer)[0] === 1;
function straightAlpha(pixels) {
  if (LITTLE_ENDIAN && pixels.byteOffset % 4 === 0) {
    const whole = new Uint32Array(pixels.buffer, pixels.byteOffset, pixels.byteLength >>> 2);
    let pixel = 0;
    while (pixel < whole.length && whole[pixel] >= 0xff000000) pixel += 1;
    if (pixel === whole.length) return pixels;
  }
  for (let index = 0; index < pixels.length; index += 4) {
    const alpha = pixels[index + 3];
    if (alpha === 0 || alpha === 255) continue;
    const scale = Math.fround(1 / Math.fround(alpha * ONE_255TH));
    for (let channel = index; channel < index + 3; channel += 1) {
      const straight = Math.min(1, Math.fround(Math.fround(pixels[channel] * ONE_255TH) * scale));
      pixels[channel] = roundHalfEven(Math.fround(straight * 255));
    }
  }
  return pixels;
}

export function frameMotionSamples(scene, time, options, dimensions, fonts) {
  if (!options.autoMotionSamples) return options.motionSamples ?? 2;
  return shutterSampleCount(scene.layers, time, options.motionBlur / (options.fps ?? 30), {
    scale: dimensions.width / finite(scene.width, dimensions.width),
    duration: options.duration ?? scene.duration,
    fonts,
    max: options.maxMotionSamples ?? MAX_MOTION_SAMPLES,
  });
}

export function frameSampleTimes(scene, time, options, dimensions, fonts, design = false) {
  if ((!options.motionBlur && !options.dither) || design) return [time];
  return motionSampleTimes(time, options.duration ?? scene.duration, options.fps ?? 30, options.motionBlur, frameMotionSamples(scene, time, options, dimensions, fonts));
}

/** Prepares script layers a batch of output frames at a time, with bounded one-batch prefetch. */
export function scriptBatches(scripts, count, timesOf, size = SCRIPT_BATCH, { prefetch = false } = {}) {
  if (!scripts) return null;
  const started = new Map();
  const armed = new Set();
  let requested = -1;
  const launch = (batch, signal) => {
    if (batch * size >= count) return null;
    if (!started.has(batch)) {
      const times = [];
      for (let at = batch * size; at < Math.min(count, (batch + 1) * size); at += 1) times.push(...timesOf(at));
      const job = scripts.prepareEach([...new Set(times)], signal);
      job.catch(() => {});
      started.set(batch, job);
      started.delete(batch - 2);
      armed.delete(batch - 2);
    }
    return started.get(batch);
  };
  return (index, signal) => {
    const batch = Math.floor(index / size);
    if (batch > requested) requested = batch;
    const job = launch(batch, signal);
    if (prefetch && !armed.has(batch) && (batch + 1) * size < count) {
      armed.add(batch);
      void job.then(() => {
        if (!signal?.aborted && batch <= requested) launch(batch + 1, signal);
      }, () => {});
    }
    return job;
  };
}

/** Draws one output frame with optional motion blur shutter averaging and dither. */
export async function renderQualityFrame(scene, time, media, fonts, dimensions, options, context) {
  if (options.motionBlur && context.previewBlur) context = { ...context, previewBlur: false };
  if ((!options.motionBlur && !options.dither) || context.design) {
    if (!context.pixels) return renderPng(scene, time, media, fonts, dimensions, context);
    const frame = await renderPng(scene, time, media, fonts, dimensions, { ...context, raw: true });
    return { ...frame, pixels: straightAlpha(frame.pixels) };
  }
  const times = frameSampleTimes(scene, time, options, dimensions, fonts);
  if (media.scripts) {
    const failed = await media.scripts.prepare(times, context.signal);
    context.scriptProblems?.push(...failed);
  }
  if (!context.rasterizer) await resvgReadsFiles();
  const svgs = times.map((sampleTime) => frameSvg(scene, sampleTime, media, fonts, dimensions, { ...context, mediaTime: time }));
  if (svgs.every((svg) => svg === svgs[0])) svgs.length = 1;
  if (!context.rasterizer) {
    const rendererOptions = makeRendererOptions(scene, fonts, dimensions);
    const key = renderFrameCache.key(JSON.stringify(svgs), {
      rendererOptions, quality: options, renderer: "resvg-quality",
      ...(context.draft ? { draft: true } : {}),
      ...(context.pixels ? { pixels: true } : {}),
      ...(svgs.some((svg) => svg.includes("kino-frame://")) ? { linkedFiles: linkedFilesKey(svgs.join("")) } : {}),
    });
    const cached = renderFrameCache.get(key);
    if (cached) return cached;
    let result;
    if (svgs.reduce((bytes, svg) => bytes + Buffer.byteLength(svg, "utf8"), 0) <= MAX_SVG_BYTES) {
      result = await defaultRenderPool.render(resvgSvg(svgs[0]), rendererOptions, {
        samples: svgs.slice(1).map(resvgSvg), dither: options.dither, signal: context.signal, draft: Boolean(context.draft), pixels: Boolean(context.pixels),
      }).catch((error) => { throw resvgCrashError(error, scene, time); });
    } else {
      const blend = createSampleBlend(dimensions.width, dimensions.height);
      for (const svg of svgs) {
        const drawn = await defaultRenderPool.render(resvgSvg(svg), rendererOptions, { raw: true, signal: context.signal, draft: Boolean(context.draft) })
          .catch((error) => { throw resvgCrashError(error, scene, time); });
        blend.add({ ...drawn, premultiplied: true });
      }
      const blended = blend.finish(options);
      result = context.pixels ? { ...blended, reference: frameReference(blended.pixels, dimensions.width, dimensions.height) } : await blendedPng(blended, dimensions);
    }
    renderFrameCache.set(key, result);
    return result;
  }
  const blend = createSampleBlend(dimensions.width, dimensions.height);
  if (svgs.length > 1 && context.rasterizer.workers > 1) {
    const unique = [];
    const seen = new Map();
    for (let index = 0; index < svgs.length; index += 1) {
      const svg = svgs[index];
      if (!seen.has(svg)) {
        const entry = { svg, index, time: times[index] };
        seen.set(svg, entry);
        unique.push(entry);
      }
    }
    const drawn = await Promise.all(unique.map((entry) =>
      renderPng(scene, entry.time, media, fonts, dimensions, {
        ...context, raw: true, mediaTime: time, svg: entry.svg,
        label: `${context.label ?? `the frame at ${time.toFixed(3)} s`}, shutter sample ${entry.index + 1} of ${svgs.length}`,
      }),
    ));
    const pictures = new Map(unique.map((entry, idx) => [entry.svg, drawn[idx]]));
    for (let index = 0; index < svgs.length; index += 1) {
      blend.add({ ...pictures.get(svgs[index]), premultiplied: true });
    }
  } else {
    let picture, pictureSvg;
    for (let index = 0; index < svgs.length; index += 1) {
      if (svgs[index] !== pictureSvg)
        picture = await renderPng(scene, times[index], media, fonts, dimensions, {
          ...context, raw: true, mediaTime: time, svg: svgs[index],
          label: `${context.label ?? `the frame at ${time.toFixed(3)} s`}, shutter sample ${index + 1} of ${svgs.length}`,
        });
      pictureSvg = svgs[index];
      blend.add({ ...picture, premultiplied: true });
    }
  }
  const blended = blend.finish(options);
  if (context.pixels) return { ...blended, reference: frameReference(blended.pixels, dimensions.width, dimensions.height) };
  return blendedPng(blended, dimensions);
}

export async function referenceForFrame(result) {
  if (result.reference) return result.reference;
  if (result.pixels) return frameReference(result.pixels, result.width, result.height);
  const image = await loadImage(result.buffer);
  const canvas = createCanvas(image.width, image.height), context = canvas.getContext("2d");
  context.drawImage(image, 0, 0);
  return frameReference(context.getImageData(0, 0, image.width, image.height).data, image.width, image.height);
}

/** Draws `ahead` frames concurrently and yields them in strict order. */
export async function* orderedFrames(times, render, signal, ahead = 2) {
  const pending = new Map();
  const start = (index) => {
    if (index >= times.length) return;
    const promise = render(times[index], index).then((value) => ({ value }), (error) => ({ error }));
    pending.set(index, promise);
  };
  for (let index = 0; index < ahead; index += 1) start(index);
  try {
    for (let index = 0; index < times.length; index += 1) {
      aborted(signal);
      const { value, error } = await pending.get(index);
      pending.delete(index);
      if (error) throw error;
      start(index + ahead);
      yield { index, ...value };
    }
  } finally { await Promise.all(pending.values()); }
}

/** Leases the shared still worker for check/look renders (null when the scene needs no Chromium). */
export function startCheckRasterizer(scene, directory, signal, render) {
  if (!sceneNeedsChromium(scene)) return null;
  const starting = stillRasterizer({ mediaDirectory: directory, signal, graphics: renderSettings(render).graphics });
  starting.catch(() => {});
  return starting;
}

/** Composites a drawn PNG over black and the scene background color to encode an opaque JPEG. */
export async function jpegFromPng(png, background, quality) {
  const image = await loadImage(png);
  const canvas = createCanvas(image.width, image.height), context = canvas.getContext("2d");
  context.fillStyle = "#000000";
  context.fillRect(0, 0, image.width, image.height);
  const paint = colorToRgba(background);
  if (paint && paint[3] > 0) {
    context.fillStyle = `rgba(${paint[0]}, ${paint[1]}, ${paint[2]}, ${paint[3]})`;
    context.fillRect(0, 0, image.width, image.height);
  }
  context.drawImage(image, 0, 0);
  return Buffer.from(await canvas.encode("jpeg", quality));
}
