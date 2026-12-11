// Export orchestrator and public facade: option validation, media preparation, FFmpeg encoding,
// segmented MP4 caching, still/check rendering, and public re-exports for callers and tests.
import { randomUUID } from "node:crypto";
import { copyFile, lstat, open, readFile, readdir, rename, rm, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { gzipSync } from "node:zlib";
import { exportFrameTime, exportFrameTimes, exportProfile } from "../engine/exportOptions.js";
import { documentGlyphProblems } from "../engine/fontGlyphReferences.js";
import { missingDocumentFonts } from "../engine/fontRecovery.js";
import { ffmpegRate, readFps } from "../engine/frameRate.js";
import { morphDissolveScene } from "../engine/morphCut.js";
import { shutterFps } from "../engine/previewBlur.js";
import { cuts as modelCuts } from "../engine/quality/analysis.js";
import { kinoTimeline } from "../engine/quality/kinoTimeline.js";
import { plannedTimes } from "../engine/quality/motionPixels.js";
import { backgroundPaintAt, withoutBackground } from "../engine/sceneBackground.js";
import { hasSceneFinish } from "../engine/sceneFinishFields.js";
import { MAX_TIME } from "../engine/schema.js";
import { speechPieces } from "../engine/speech.js";
import { assertStillDesign, assertStillFrameTime, isStillFormat } from "../engine/stillFrame.js";
import { masterLimiter } from "./audio-levels.mjs";
import { checkPictures } from "./check-pictures.mjs";
import { claimRasterWorkers, createChromiumRasterizer } from "./chromium-raster.mjs";
import { runExportProcess as runProcess, runExportStream } from "./export-process.mjs";
import { addWarnings, concatList, exportSegmentKeys, exportSegmentPlan, keptWarnings, missingRuns, segmentsApply } from "./export-segments.mjs";
import { loadBundledFonts } from "./fonts.mjs";
import { planLottieEffects } from "./lottie-effect-plan.mjs";
import { lottieParticleProblem } from "./lottie-particles.mjs";
import { DEFAULT_RASTER_SEQUENCE_LIMITS } from "./lottie-raster-sequences.mjs";
import { checkVideoEncoderOptions, mp4AudioArgs, mp4EncodingArgs, mp4FallbackEncodingArgs, mp4InputArgs, mp4VideoEncoderFacts, resolveMp4Encoder, resolveMp4Fallback } from "./mp4-encoders.mjs";
import { archivePngSequence } from "./png-sequence.mjs";
import { sceneNeedsChromium } from "./raster-policy.mjs";
import { chooseRasterWorkers } from "./raster-workers.mjs";
import { isBackground, renderStarted } from "./render-activity.mjs";
import { graphicsCacheInput, graphicsReport, listGraphics, renderSettings } from "./render-devices.mjs";
import { inspectMotion, inspectRenderedOutput } from "./render-output-audit.mjs";
import { RENDER_POOL_SIZE } from "./render-pool.mjs";
import { normalizeRenderQuality, motionSampleTimes } from "./render-quality.mjs";
import { renderRange } from "./render-range.mjs";
import { SCRIPT_VIDEO_AHEAD, sceneScriptFrames } from "./script-layer-frames.mjs";
import { stillRasterizer } from "./still-raster.mjs";
import { makeTempFolder, removeTempFolder } from "./temp-folders.mjs";
import {
  VIDEO_EXTRACTIONS_AT_ONCE,
  VIDEO_LIMITS,
  aborted,
  extractVideoJobs,
  finite,
  gifPlayFrames,
  gridSamplesKept,
  prepareLayerMedia,
  readMediaSource,
  resolveLocalMediaPath,
  selectSamples,
  visibleLayerIds,
} from "./export-media.mjs";
import {
  glowReadsLayer,
  layerBrightness,
  layerEdges,
  loadSceneLineArt,
  loadSceneLuts,
  lumaLevels,
  measureLayerBrightness,
  measureSceneLevels,
  morphPictures,
  normalizesLevels,
  readsBrightness,
} from "./export-analysis.mjs";
import {
  CLEANED_LEVELS_KEPT,
  audibleClips,
  audioCodecArgs,
  audioInputArgs,
  audioLayerSoundClips,
  audioMixGraph,
  cleanedVoiceLevel,
  fitSound,
  measureMixPeaks,
  measurePeakWindows,
  sceneSoundClips,
  soundClipMaker,
  soundCurve,
  soundMixArgs,
  soundMixDuration,
  videoSoundClips,
  voiceLevelDb,
} from "./export-audio.mjs";
import {
  BATCH_FRAME_PIXELS,
  SCRIPT_BATCH,
  backgroundIsOpaque,
  batchedCheckFrames,
  chromiumFrameMaps,
  frameMotionSamples,
  frameSampleTimes,
  getOutputSize,
  jpegFromPng,
  linkEmbeddedPictures,
  linkedContentSvg,
  linkedFilesKey,
  orderedFrames,
  referenceForFrame,
  renamedLayerIdsSvg,
  renderPng,
  renderQualityFrame,
  resvgCrashError,
  resvgReadsFiles,
  resvgSvg,
  scriptBatches,
  shutterSamples,
  startCheckRasterizer,
  videoPictureWindows,
} from "./export-raster.mjs";
import { exportLottieScene } from "./export-lottie.mjs";

export {
  CLEANED_LEVELS_KEPT,
  VIDEO_EXTRACTIONS_AT_ONCE,
  chromiumFrameMaps,
  cleanedVoiceLevel,
  extractVideoJobs,
  getOutputSize,
  gifPlayFrames,
  glowReadsLayer,
  gridSamplesKept,
  layerBrightness,
  layerEdges,
  linkEmbeddedPictures,
  linkedContentSvg,
  linkedFilesKey,
  lumaLevels,
  measureLayerBrightness,
  measureMixPeaks,
  measurePeakWindows,
  normalizesLevels,
  orderedFrames,
  readMediaSource,
  readsBrightness,
  renamedLayerIdsSvg,
  resvgCrashError,
  resvgReadsFiles,
  resvgSvg,
  sceneSoundClips,
  scriptBatches,
  selectSamples,
  soundCurve,
  soundMixArgs,
  soundMixDuration,
  voiceLevelDb,
};

const PNG_ZIP_MAX_FRAMES = 0xffff;
const PNG_ZIP_MAX_BYTES = 0xffff_ffff;
const secondsText = (seconds) => `${Number(seconds.toFixed(2))}s`;
const JPEG_TRANSPARENT_MESSAGE = "A JPEG cannot be transparent. Leave transparent out (see-through areas take the scene's background color, or black when it has none), or export a PNG.";

const FORMAT_INFO = {
  png: { extension: "png", mime: "image/png" },
  jpeg: { extension: "jpg", mime: "image/jpeg" },
  mp4: { extension: "mp4", mime: "video/mp4" },
  webm: { extension: "webm", mime: "video/webm" },
  mov: { extension: "mov", mime: "video/quicktime" },
  gif: { extension: "gif", mime: "image/gif" },
  apng: { extension: "apng", mime: "image/apng" },
  "png-sequence": { extension: "zip", mime: "application/zip" },
  lottie: { extension: "json", mime: "application/json" },
};

const WARNING_ORDER = [
  "missing-media", "lottie-media-first-frame", "lottie-video-first-frame", "lottie-gif-first-frame",
  "lottie-audio-omitted", "lottie-finish-omitted", "lottie-blend-mode-normalized", "lottie-image-clamped",
  "lottie-counter-effects-simplified", "lottie-reveal-softness", "lottie-effect-rasterized",
];

function checkScene(scene) {
  if (!scene || !Array.isArray(scene.layers))
    throw new TypeError("A scene with a layers array is required.");
  if (!(finite(scene.width) > 0) || !(finite(scene.height) > 0))
    throw new Error("Scene width and height must be positive.");
}

async function validateSequenceDirectory(directory) {
  const details = await lstat(directory);
  if (!details.isDirectory()) throw new TypeError("PNG sequence directory must be an existing empty directory.");
  if ((await readdir(directory)).length > 0) throw new Error("PNG sequence directory must be empty before export.");
}

async function writeRetainedFrame(path, buffer) {
  let handle;
  let created = false;
  try {
    handle = await open(path, "wx", 0o600);
    created = true;
    await handle.writeFile(buffer);
    await handle.close();
    handle = undefined;
  } catch (error) {
    if (handle) await handle.close().catch(() => {});
    if (created) await rm(path, { force: true }).catch(() => {});
    throw error;
  }
}

function frameBytes(result, dimensions) {
  if (result.width !== dimensions.width || result.height !== dimensions.height)
    throw new Error("Renderer produced a frame with unexpected dimensions.");
  return result.pixels
    ? new Uint8Array(result.pixels.buffer, result.pixels.byteOffset, result.pixels.byteLength)
    : result.buffer;
}

async function prepareMedia(
  scene,
  options,
  mediaRoot,
  { directory, format, fps, frameTimes, samples = frameTimes, soundDuration = frameTimes.length / fps, soundStart = 0, design = false, dimensions, signal, warnings, gifSlots, videoLimits, flowCacheDir, windowFrames = 0, silent = false, checkCache = null, morph = true, proxy = false, scriptLane = "default" } = {},
) {
  const {
    images, imageSources, imageFrames, videos, videoPlans, videoSources, brightImages,
    lottieVideoIds, lottieVideoLayerIds, renderedIds, videoAudioLayers, audioLayers,
  } = await prepareLayerMedia(scene, options, mediaRoot, {
    directory, format, fps, samples, design, dimensions, signal, warnings, gifSlots, videoLimits,
    flowCacheDir, windowFrames, checkCache, proxy, trackBright: glowReadsLayer,
  });
  const audio = [];
  if (["mp4", "webm", "mov"].includes(format) && !silent) {
    const soundClip = soundClipMaker(directory, soundDuration, signal);
    for (const layer of videoAudioLayers) {
      const sourcePath = videoSources.get(layer.id)?.videoPath
        ?? await resolveLocalMediaPath(layer.src, mediaRoot, `Video layer “${layer.name ?? layer.id}”`);
      audio.push(...await videoSoundClips(scene.layers, layer, sourcePath, soundDuration, { signal, soundClip, soundStart }));
    }
    for (const layer of audioLayers)
      audio.push(...await audioLayerSoundClips(layer, mediaRoot, soundDuration, { signal, soundClip, soundStart }));
  }
  const luts = await loadSceneLuts(scene, mediaRoot, renderedIds, signal);
  const lineArt = await loadSceneLineArt(scene, mediaRoot, renderedIds, signal);
  const levels = await measureSceneLevels(scene, videoSources, { directory, signal, warnings, brightImages });
  const morphs = design || !morph ? new Map() : await morphPictures(scene, videoSources, { directory, fps, frameTimes, signal, warnings });
  const scripts = format === "lottie" ? null : sceneScriptFrames(scene, {
    dimensions, warnings, final: options.renderQuality === "final", lane: scriptLane, directory,
    readImage: (src, label) => readMediaSource(src, mediaRoot, label),
    // Video inputs: an export of many frames extracts ahead of each batch it draws.
    mediaRoot, fps, videoAhead: frameTimes.length > 2 * SCRIPT_VIDEO_AHEAD ? SCRIPT_VIDEO_AHEAD : 0,
  });
  return { images, imageSources, imageFrames, videos, videoPlans, audio, lottieVideoIds, lottieVideoLayerIds, luts, lineArt, levels, directory, morphs, scripts };
}

function encodeArgs(format, fps, frameCount, directory, output, audioInputs = [], duration = frameCount / fps, options = {}) {
  const joined = format === "mp4" && typeof options.concatList === "string";
  const input = joined ? options.concatList : options.pipeInput ? "pipe:0" : join(directory, "frame-%06d.png");
  let inputFormat = [];
  if (joined) inputFormat = ["-f", "concat", "-safe", "0"];
  else if (options.pipeInput && options.rawFrameSize) inputFormat = ["-f", "rawvideo", "-pixel_format", "rgba", "-video_size", options.rawFrameSize];
  else if (options.pipeInput) inputFormat = ["-f", "image2pipe", "-vcodec", "png"];
  if (format === "gif") {
    return [
      "-hide_banner", "-loglevel", "error", "-y", ...inputFormat, "-framerate", ffmpegRate(fps), "-i", input,
      "-filter_complex", `split[s0][s1];[s0]palettegen=stats_mode=diff:reserve_transparent=${options.transparent ? 1 : 0}[p];[s1][p]paletteuse=dither=${options.transparent ? "bayer:bayer_scale=5" : "sierra2_4a"}`,
      "-loop", options.loop === false ? "-1" : "0", "-f", "gif", output,
    ];
  }
  const args = [
    "-hide_banner", "-loglevel", "error", "-y",
    ...(format === "mp4" && !joined ? mp4InputArgs(options.profile === "mp4.alt" ? "mp4.alt" : options.mp4Encoder, options) : []),
    ...inputFormat,
    ...(joined ? [] : ["-framerate", ffmpegRate(fps)]),
    "-i", input,
  ];
  const audioStart = options.audioStart ?? 0;
  const usableAudio = audibleClips(audioInputs, duration, audioStart);
  args.push(...audioInputArgs(usableAudio), "-frames:v", String(frameCount), "-t", String(duration), "-map", "0:v:0");
  if (usableAudio.length) {
    const gain = options.loudnessFilter ? `${options.loudnessFilter},` : "";
    args.push("-filter_complex", `${audioMixGraph(usableAudio, duration, format, 1, audioStart)},${gain}${masterLimiter(options.limiterCeiling)}[audio]`, "-map", "[audio]");
  } else args.push("-an");
  if (joined) return [...args, "-c:v", "copy", ...(usableAudio.length ? mp4AudioArgs(options.mp4Encoder, options.mp4AacCodec) : []), "-movflags", "+faststart", "-f", "mp4", output];
  if (format === "mp4") return [...args, ...(options.profile === "mp4.alt" ? mp4FallbackEncodingArgs({ hasAudio: usableAudio.length > 0 }) : mp4EncodingArgs(options.mp4Encoder, { ...options, hasAudio: usableAudio.length > 0 })), output];
  if (format === "webm") return [...args, "-c:v", "libvpx-vp9", "-pix_fmt", options.transparent ? "yuva420p" : "yuv420p", "-deadline", "good", "-cpu-used", "4", ...(usableAudio.length ? audioCodecArgs(format, options) : []), "-f", "webm", output];
  if (format === "mov") return [...args, "-c:v", "prores_ks", "-profile:v", "4", "-pix_fmt", "yuva444p10le", ...(usableAudio.length ? audioCodecArgs(format, options) : []), "-f", "mov", output];
  if (format === "apng") {
    const apngPixels = options.rawFrameSize && options.opaqueFrames ? ["-pix_fmt", "rgb24"] : [];
    return [...args, "-c:v", "apng", ...apngPixels, "-plays", options.loop === false ? "1" : "0", "-f", "apng", output];
  }
  throw new Error(`Unsupported video export format “${format}”.`);
}

async function withRenderActivity(work) {
  const ended = isBackground() ? null : renderStarted();
  try { return await work(); } finally { ended?.(); }
}

async function withCheckRaster(scene, signal, render, work) {
  let rasterizer, starting;
  const directory = await makeTempFolder("kino-frames-");
  try {
    starting = startCheckRasterizer(scene, directory, signal, render);
    return await work(directory, async () => { rasterizer = await starting; return rasterizer; });
  } finally {
    rasterizer ??= await starting?.catch(() => null);
    await rasterizer?.close();
    await removeTempFolder(directory);
  }
}

/** Renders a scene at several times and returns each frame's RGBA pixels. */
export async function renderSceneFrames(scene, times, context = {}) {
  return withRenderActivity(() => renderSceneFramesNow(scene, times, context));
}

/** Renders PNG stills at several times in one call, sharing media preparation and Chromium. */
export async function renderStills(scene, times, context = {}) {
  return withRenderActivity(() => renderStillsNow(scene, times, context));
}

async function renderStillsNow(given, times, { width, height, mediaRoot, fonts: providedFonts, render, signal, previewBlur = false, shutter = {}, checkCache = checkPictures } = {}) {
  const scene = morphDissolveScene(given, speechPieces);
  checkScene(scene);
  const duration = scene.duration ?? 1;
  if (!Array.isArray(times) || !times.length || times.length > 600) throw new Error("Give 1 to 600 still times.");
  for (const time of times) assertStillFrameTime(time, duration);
  const fps = 30;
  const quality = shutter.shutterAngle > 0 ? { ...normalizeRenderQuality({ shutterAngle: shutter.shutterAngle }), autoMotionSamples: true, maxMotionSamples: shutter.maxMotionSamples } : normalizeRenderQuality({});
  const options = { format: "png", width, ...(height ? { height } : {}), ...quality, fps: shutter.shutterAngle > 0 ? shutterFps(scene) : fps, duration: Math.max(1 / fps, finite(duration, 1)) };
  const fonts = providedFonts || await loadBundledFonts();
  const dimensions = getOutputSize(scene, options);
  return withCheckRaster(scene, signal, render, async (directory, awaitRasterizer) => {
    const media = await prepareMedia(scene, options, mediaRoot, {
      directory, format: "png", fps, frameTimes: times, samples: times, dimensions, signal, warnings: [], videoLimits: VIDEO_LIMITS, morph: false, checkCache, proxy: true,
    });
    const rasterizer = await awaitRasterizer();
    const stills = [];
    const scriptsReady = scriptBatches(media.scripts, times.length, (index) => frameSampleTimes(scene, times[index], options, dimensions, fonts));
    for await (const { index, buffer, scriptProblems } of orderedFrames(times, async (time, index) => {
      await scriptsReady?.(index, signal);
      const scriptProblems = [];
      const result = await renderQualityFrame(scene, time, media, fonts, dimensions, options, { design: false, rasterizer, signal, draft: true, previewBlur, scriptProblems });
      return { ...result, scriptProblems };
    }, signal))
      stills.push({ time: times[index], buffer, ...(scriptProblems.length ? { warnings: [...new Set(scriptProblems)] } : {}) });
    return stills;
  });
}

async function renderSceneFramesNow(given, times, { mediaRoot, fonts: providedFonts, width = 480, signal, render, checkCache = checkPictures } = {}) {
  const scene = morphDissolveScene(given, speechPieces);
  checkScene(scene);
  if (!Array.isArray(times) || !times.length || times.length > 600 || times.some((time) => typeof time !== "number" || !Number.isFinite(time) || time < 0))
    throw new Error("Give 1 to 600 frame times of 0 seconds or more.");
  const fonts = providedFonts || await loadBundledFonts();
  const dimensions = getOutputSize(scene, { format: "png", width });
  return withCheckRaster(scene, signal, render, async (directory, awaitRasterizer) => {
    const media = await prepareMedia(scene, { format: "png" }, mediaRoot, {
      directory, format: "png", fps: 30, frameTimes: times, dimensions, signal, warnings: [], checkCache, morph: false, proxy: true,
    });
    const rasterizer = await awaitRasterizer();
    if (rasterizer?.renderBatch && dimensions.width * dimensions.height <= BATCH_FRAME_PIXELS)
      return await batchedCheckFrames(scene, times, media, fonts, dimensions, { rasterizer, signal });
    const frames = [];
    for await (const { index, ...frame } of orderedFrames(times, async (time) => {
      const scriptProblems = [];
      const drawn = await renderPng(scene, time, media, fonts, dimensions, { raw: true, rasterizer, signal, draft: true, scriptProblems });
      const scriptIssues = media.scripts?.issuesAt(time) ?? [];
      return { ...drawn, ...(scriptProblems.length ? { warnings: [...new Set(scriptProblems)] } : {}), ...(scriptIssues.length ? { scriptIssues } : {}) };
    }, signal))
      frames.push({ time: times[index], ...frame });
    return frames;
  });
}

function fileCuts(scene, frameTimes, fps, fonts) {
  try {
    const model = kinoTimeline({ scenes: [scene] }, scene.id, { fonts });
    const crosses = (time, index) => index > 0 && Math.min(frameTimes[index - 1], frameTimes[index]) < time - 1e-3 && time <= Math.max(frameTimes[index - 1], frameTimes[index]) + 1e-3;
    const fileTimes = (times) => times.flatMap((time) => frameTimes.flatMap((_, index) => (crosses(time, index) ? [exportFrameTime(index, fps)] : [])));
    return { planned: fileTimes(plannedTimes(model)), cutTimes: fileTimes(modelCuts(model)) };
  } catch { return { planned: null, cutTimes: [] }; }
}

async function exportSegmentedNow(scene, requested, options, encoder, setup) {
  const { fps, duration, frameTimes, dimensions, fonts, mediaRoot, machine, signal, report, warnings, warningDetails, info, outputPath, cache, scope, drawContext } = setup;
  const frameCount = frameTimes.length;
  const directory = await makeTempFolder("kino-export-");
  try {
    const plan = exportSegmentPlan(frameCount, fps);
    const samplesAt = options.motionBlur ? (time) => motionSampleTimes(time, duration, fps, options.motionBlur,
      frameMotionSamples(scene, time, { ...options, fps, duration }, dimensions, fonts)) : null;
    const keys = await exportSegmentKeys(scene, plan, { fps, frameTimes, samplesAt, options, fonts, mediaRoot, graphics: graphicsCacheInput(machine.graphics), scope });
    const pieces = plan.map((piece, index) => ({ ...piece, ...keys[index], reused: false, path: join(directory, `segment-${String(index).padStart(5, "0")}.mp4`) }));
    let graphics = null;
    let cacheTrouble = null;
    for (const piece of pieces) {
      let found = null;
      try { found = await cache.restore(piece.key, piece.path, { signal }); }
      catch (error) { aborted(signal); cacheTrouble ??= error; }
      if (!found) continue;
      piece.reused = true;
      graphics ??= found.graphics ?? null;
      addWarnings(warnings, found.warnings);
    }
    const runs = missingRuns(pieces);
    const total = runs.flat().reduce((sum, piece) => sum + piece.count, 0);
    let drawn = 0;
    report({ stage: "render", completed: 0, total });
    for (const run of runs) {
      const count = run.reduce((sum, piece) => sum + piece.count, 0);
      const result = await exportSceneNow(scene, requested, {
        ...drawContext, signal, encoder, silent: true, frameRange: { first: run[0].first, count }, segmentOutputs: run,
        onProgress(event) {
          if (event.stage === "render" && Number.isInteger(event.completed)) report({ stage: "render", completed: drawn + event.completed, total });
        },
        async onSegment(piece, drawnFacts) {
          try {
            await cache.store(piece.key, piece.path, {
              first: piece.first, count: piece.count,
              ...(drawnFacts.graphics ? { graphics: drawnFacts.graphics } : {}),
              warnings: keptWarnings(drawnFacts.warnings, piece.layerIds),
            }, { signal });
          } catch (error) { aborted(signal); cacheTrouble ??= error; }
        },
      });
      drawn += count;
      graphics = result.graphics ?? graphics;
      addWarnings(warnings, result.warnings);
    }
    if (cacheTrouble) warnings.push({
      code: "render-cache-unavailable",
      message: `Render cache unavailable (${String(cacheTrouble.code ?? cacheTrouble.name ?? "cache-error").slice(0, 40)}); the segments it could not keep or read were drawn.`,
    });
    const sound = await sceneSoundClips(scene, { mediaRoot, directory, duration: frameCount / fps, signal, warnings, lead: true });
    const audio = audibleClips(sound, frameCount / fps, 0);
    const facts = { renderedFrames: total, segments: { reused: pieces.length - runs.flat().length, total: pieces.length }, hasAudio: audio.length > 0, ...(graphics ? { graphics } : {}) };
    let limiterCeiling, loudnessFilter;
    if (facts.hasAudio) {
      const fitted = await fitSound(audio, frameCount / fps, "mp4", { ...options, audioStart: 0 }, directory, signal, warnings);
      ({ limiterCeiling, loudnessFilter } = fitted);
      if (fitted.loudness) facts.loudness = fitted.loudness;
    }
    report({ stage: "encode", completed: 0, total: 1 });
    const list = join(directory, "segments.txt");
    await writeFile(list, concatList(pieces.map((piece) => piece.path)), { signal });
    const output = join(directory, `result.${info.extension}`);
    const ffmpeg = process.env.KINO_FFMPEG ?? process.env.OPEN_MOTION_FFMPEG ?? "ffmpeg";
    await runProcess(ffmpeg, encodeArgs("mp4", fps, frameCount, directory, output, audio, frameCount / fps,
      { ...options, concatList: list, limiterCeiling, loudnessFilter }), signal, directory);
    report({ stage: "encode", completed: 1, total: 1 });
    if (options.renderQuality === "draft") {
      const { planned, cutTimes } = fileCuts(scene, frameTimes, fps, fonts);
      const motion = await inspectMotion(output, { format: "mp4", fps, frameCount, planned, signal }).catch(() => { aborted(signal); return null; });
      if (motion) facts.motion = { ...motion, cuts: cutTimes };
    }
    const encoderFacts = { mp4Encoder: options.mp4Encoder, videoEncoder: mp4VideoEncoderFacts(options) };
    if (outputPath) {
      await copyFile(output, outputPath);
      aborted(signal);
      return { path: outputPath, mime: info.mime, extension: info.extension, ...encoderFacts, ...warningDetails(), ...facts };
    }
    return { buffer: await readFile(output), mime: info.mime, extension: info.extension, ...encoderFacts, ...warningDetails(), ...facts };
  } finally { await removeTempFolder(directory); }
}

function validateFormatOptions(options, format) {
  if (options.transparent && !["webm", "mov", "gif", "png", "apng", "png-sequence", "lottie"].includes(format))
    throw new Error("This export format does not support transparency.");
  if (options.transparent != null && typeof options.transparent !== "boolean") throw new Error("Export transparency must be true or false.");
  if (options.loop != null && typeof options.loop !== "boolean") throw new Error("Export loop must be true or false.");
  if (options.loop != null && !["gif", "apng"].includes(format)) throw new Error("Loop settings are available for GIF and APNG exports.");
  if (options.quality != null && (!Number.isInteger(options.quality) || options.quality < 1 || options.quality > 100))
    throw new Error(`${format === "jpeg" ? "JPEG" : "GIF"} quality must be an integer between 1 and 100.`);
  if (options.quality != null && format !== "jpeg" && (format !== "gif" || options.transparent || options.gifEncoder === "ffmpeg"))
    throw new Error("Quality is available for JPEG and the standard GIF encoder.");
  if (options.gifEncoder != null && !["gifski", "ffmpeg"].includes(options.gifEncoder)) throw new Error("Unknown GIF encoder.");
  if (options.gifEncoder != null && format !== "gif") throw new Error("GIF encoder settings apply only to GIF exports.");
  if (options.mp4Encoder != null && format !== "mp4") throw new Error("MP4 encoder settings apply only to MP4 exports.");
  if (options.mp4Encoder != null && options.profile === "mp4.alt") throw new Error("The MP4 fallback uses its own encoder settings.");
  checkVideoEncoderOptions(options, format, { draft: true });
  if (options.imageDPIRatio != null && format !== "lottie") throw new Error("Image resolution applies only to Lottie exports.");
  if (options.imageDPIRatio != null && !["1x", "2x", "3x", "original"].includes(options.imageDPIRatio))
    throw new Error("Lottie image resolution must be 1x, 2x, 3x, or original.");
}

function collectFontWarnings(scene, fonts, warnings) {
  const missing = missingDocumentFonts({ scenes: [scene] }, fonts);
  if (missing.length) {
    const names = missing.slice(0, 8).map((entry) =>
      `“${entry.fontFamily.slice(0, 60)}” (${entry.fontWeight} ${entry.fontStyle}) uses ${entry.fallbackFamily.slice(0, 60) || "an available font"}`);
    warnings.push({ code: "missing-font-fallback", message: `Unavailable fonts: ${names.join("; ")}.${missing.length > 8 ? ` ${missing.length - 8} additional font references use fallback faces.` : ""} Replace or upload the originals to restore their appearance.` });
  }
  const glyphProblems = documentGlyphProblems({ scenes: [scene] }, fonts);
  if (glyphProblems.length) warnings.push({
    code: "missing-glyphs",
    message: `Missing characters are shown as boxes in ${glyphProblems.length} text layer(s): ${glyphProblems.slice(0, 8)
      .map((problem) => `“${String(problem.name ?? problem.layerId).slice(0, 60)}” (${problem.glyphs.slice(0, 6).map((glyph) => JSON.stringify(glyph.text.slice(0, 32))).join(", ")})`).join("; ")}. Connect to download fallback fonts or choose a font containing those characters.`,
  });
}

function prepareLottieSceneWarnings(scene, warnings) {
  if (scene.layers.some((layer) => layer.type === "audio")) {
    warnings.push({ code: "lottie-audio-omitted", message: "This file includes audio, but audio can't be exported to Lottie." });
    scene = { ...scene, layers: scene.layers.filter((layer) => layer.type !== "audio") };
  }
  if (hasSceneFinish(scene)) {
    const parts = [scene.finish ? "finish (grain, black lift, halation, vignette)" : "", scene.letterbox ? "letterbox bars" : ""].filter(Boolean).join(" and ");
    warnings.push({ code: "lottie-finish-omitted", message: `This scene's ${parts} are drawn above the layers by kino's own renderer, and Lottie keeps editable vector layers only. They are left out of this file; use video, GIF or PNG to keep them.` });
  }
  const rendered = visibleLayerIds(scene);
  if (scene.layers.some((layer) => rendered.has(layer.id) && layer.blendMode && layer.blendMode !== "normal"))
    warnings.push({ code: "lottie-blend-mode-normalized", message: 'At least one layer uses a blending other than "normal". These layers have been exported with the "normal" blending.' });
  return scene;
}

export async function exportScene(scene, options = {}, context = {}) {
  return withRenderActivity(() => exportSceneNow(scene, options, context));
}

async function exportSceneNow(
  scene,
  options = {},
  { onProgress, signal, mediaRoot, fonts: providedFonts, outputPath, sequenceDirectory, gifSlots, videoLimits, flowCacheDir, rasterWorkers, render, frameRange, silent = false, previewBlur = false, checkCache,
    segmentCache, cacheScope, encoder: chosenEncoder, segmentOutputs, onSegment } = {},
) {
  const requested = options;
  checkScene(scene);
  const machine = renderSettings(render);
  aborted(signal);
  if (options.transparent && (options.profile ? exportProfile(options.profile).format : String(options.format ?? "").toLowerCase()) === "jpeg")
    throw new Error(JPEG_TRANSPARENT_MESSAGE);
  if (options.profile) {
    const profile = exportProfile(options.profile);
    options = { ...options, format: profile.format, transparent: Boolean(profile.transparent) };
  }
  const requestedDuration = options.duration ?? scene.duration ?? 1;
  if (typeof requestedDuration !== "number" || !Number.isFinite(requestedDuration) || requestedDuration <= 0 || requestedDuration > MAX_TIME)
    throw new Error(`Export duration must be greater than zero and at most ${MAX_TIME} seconds.`);
  const format = String(options.format ?? "png").toLowerCase();
  options = { ...options, format, ...normalizeRenderQuality(options), autoMotionSamples: options.motionSamples === undefined };
  const info = FORMAT_INFO[format];
  if (!info) throw new Error(`Unsupported export format “${format}”.`);
  const stillTime = options.time === undefined ? 0 : options.time;
  const still = isStillFormat(format);
  if (still) assertStillFrameTime(stillTime, requestedDuration);
  assertStillDesign(options.design, format);
  const design = options.design === true;
  const draft = options.renderQuality === "draft";
  const warnings = [];
  let exportFacts = {};
  if (format === "lottie") scene = prepareLottieSceneWarnings(scene, warnings);
  if (sequenceDirectory !== undefined) {
    if (format !== "png-sequence") throw new Error("A sequence directory can only be used for PNG sequence exports.");
    if (typeof sequenceDirectory !== "string" || sequenceDirectory.length === 0) throw new TypeError("PNG sequence directory path is required.");
    await validateSequenceDirectory(sequenceDirectory);
  }
  const fonts = providedFonts || await loadBundledFonts();
  collectFontWarnings(scene, fonts, warnings);
  const stoppedWorkers = { count: 0, frames: [], firstReason: "", warning: null };
  const workerStopped = ({ reason, label }) => {
    stoppedWorkers.count += 1;
    if (label && stoppedWorkers.frames.length < 3) stoppedWorkers.frames.push(label);
    if (!stoppedWorkers.warning) {
      stoppedWorkers.firstReason = String(reason?.message ?? "").slice(0, 300);
      warnings.push(stoppedWorkers.warning = { code: "chromium-worker-stopped", message: "" });
    }
    const { count, frames, firstReason, warning } = stoppedWorkers;
    warning.message = `A Chromium export worker stopped ${count === 1 ? "once" : `${count} times`} and the export carried on${frames.length ? `, drawing again ${frames.join("; ")}` : ""}. First reason: ${firstReason}`;
  };
  const warningDetails = () => {
    warnings.sort((a, b) => WARNING_ORDER.indexOf(a.code) - WARNING_ORDER.indexOf(b.code));
    return warnings.length ? { warnings } : {};
  };
  let rasterizer;
  const noteGraphics = async () => {
    if (!rasterizer?.renderers || exportFacts.graphics) return;
    const facts = { setting: machine.graphics, renderers: rasterizer.renderers(), workers: rasterizer.memory?.().workers };
    let { graphics, warning } = graphicsReport(facts);
    if (warning) ({ warning } = graphicsReport({ ...facts, cards: (await listGraphics()).cards }));
    exportFacts = { ...exportFacts, graphics };
    if (warning) warnings.push(warning);
  };
  const finishBuffer = async (buffer) => {
    await noteGraphics();
    const encoder = format === "mp4" ? { mp4Encoder: options.mp4Encoder, videoEncoder: mp4VideoEncoderFacts(options) } : {};
    const details = { ...warningDetails(), ...exportFacts, ...(format === "lottie" ? { gzipSize: gzipSync(buffer).length } : {}) };
    if (outputPath) {
      const temporary = join(dirname(outputPath), `.kino-${randomUUID()}.tmp`);
      try {
        await writeFile(temporary, buffer, { signal, mode: 0o600, flag: "wx" });
        aborted(signal);
        await rename(temporary, outputPath);
      } finally { await rm(temporary, { force: true }); }
      return { path: outputPath, mime: info.mime, extension: info.extension, ...encoder, ...details };
    }
    return { buffer, mime: info.mime, extension: info.extension, ...encoder, ...details };
  };
  validateFormatOptions(options, format);
  if (options.transparent) scene = withoutBackground(scene);
  const dimensions = getOutputSize(scene, options);
  const fps = readFps(options.fps ?? (format === "lottie" ? 60 : 30), (message) => new Error(`Export frame rate: ${message}`));
  if (options.fps != null) options = { ...options, fps };
  if (format === "mp4") {
    const encoder = chosenEncoder ?? (options.profile === "mp4.alt"
      ? await resolveMp4Fallback({ ...dimensions, fps }, { signal })
      : await resolveMp4Encoder(options.mp4Encoder, { ...dimensions, fps }, { signal, videoEncoder: options.videoEncoder ?? "auto" }));
    options = {
      ...options, ...dimensions, mp4Encoder: encoder.id, mp4AacCodec: encoder.aacCodec, mp4Family: encoder.family,
      ...(encoder.device ? { mp4Device: encoder.device } : {}),
      ...(encoder.reason ? { mp4SoftwareReason: encoder.reason } : {}),
      ...(encoder.id === "mp4.alt" ? { profile: "mp4.alt" } : {}),
    };
    chosenEncoder = encoder;
    aborted(signal);
  }
  const report = typeof onProgress === "function" ? onProgress : () => {};
  const duration = Math.max(1 / fps, finite(options.duration, finite(scene.duration, 1)));
  let frameTimes = exportFrameTimes(duration, fps, { format, playbackDirection: options.playbackDirection });
  const requestedRange = renderRange(scene, { ...options, fps, draftFps: undefined });
  if (requestedRange) {
    if (frameRange !== undefined) throw new Error("Use from/to or a frame range, not both.");
    frameRange = requestedRange;
  }
  if (frameRange !== undefined) {
    const { first, count } = frameRange ?? {};
    if (!["mp4", "webm", "mov"].includes(format)) throw new Error("A frame range applies only to video exports.");
    if (!silent && (options.playbackDirection ?? "normal") !== "normal") throw new Error("An audible frame range requires normal playback direction.");
    if (!Number.isInteger(first) || !Number.isInteger(count) || first < 0 || count < 1 || first >= frameTimes.length)
      throw new RangeError("A frame range needs a first frame inside the scene and a count of 1 or more.");
    frameTimes = frameTimes.slice(first, first + count);
  }
  const frameCount = frameTimes.length;
  const audioStart = frameRange === undefined ? 0 : frameRange.first / fps;
  const soundDuration = audioStart + frameCount / fps;
  if (segmentCache && !segmentOutputs && segmentsApply(format, options, { frameRange, still }) && exportSegmentPlan(frameCount, fps).length > 1)
    return await exportSegmentedNow(scene, requested, options, chosenEncoder, {
      fps, duration, frameTimes, dimensions, fonts, mediaRoot, machine, signal, report, warnings, warningDetails, info, outputPath,
      cache: segmentCache, scope: cacheScope ?? "kino-export",
      drawContext: { mediaRoot, fonts, render, gifSlots, videoLimits, flowCacheDir, rasterWorkers },
    });
  if (format === "png-sequence" && !sequenceDirectory && frameCount > PNG_ZIP_MAX_FRAMES)
    throw new RangeError(`A PNG sequence ZIP holds at most ${PNG_ZIP_MAX_FRAMES} frames; ${secondsText(duration)} at ${fps} fps is ${frameCount}. Use at most ${Math.floor(PNG_ZIP_MAX_FRAMES / duration)} fps, a shorter scene, or a video format.`);
  const lottieTimes = format === "lottie" ? Array.from({ length: frameCount + 1 }, (_, index) => Math.min(frameCount / fps, exportFrameTime(index, fps))) : null;
  const effectPlan = format === "lottie" ? planLottieEffects(scene, lottieTimes) : null;
  const particleProblem = format === "lottie" ? lottieParticleProblem(scene, {
    times: lottieTimes, fps, density: options.imageDPIRatio === "original" ? 1 : Number.parseInt(options.imageDPIRatio ?? "3x", 10),
  }) : null;
  if (particleProblem) throw new Error(particleProblem);
  if (effectPlan?.targets.length * frameCount > DEFAULT_RASTER_SEQUENCE_LIMITS.maxSamples) {
    const target = effectPlan.targets[Math.min(effectPlan.targets.length - 1, Math.floor(DEFAULT_RASTER_SEQUENCE_LIMITS.maxSamples / frameCount))];
    throw new Error(`Lottie rasterization of ${target.effects.join(", ")} on layer “${target.name}” exceeds the maxSamples limit (${DEFAULT_RASTER_SEQUENCE_LIMITS.maxSamples}). Reduce duration, frame rate, or the number of affected layers.`);
  }
  const lottieMediaScene = effectPlan?.coveredIds.size ? { ...scene, layers: scene.layers.filter((layer) => !effectPlan.coveredIds.has(layer.id)) } : scene;
  const directory = await makeTempFolder("kino-export-");
  const output = join(directory, `result.${info.extension}`);
  const exportSignal = signal;
  const renderController = new AbortController();
  signal = signal ? AbortSignal.any([signal, renderController.signal]) : renderController.signal;
  let pictureWindows = null;
  try {
    const shownTimes = still ? [stillTime] : frameTimes;
    const samplesFor = (times) => (options.motionBlur && format !== "lottie"
      ? shutterSamples(times, duration, fps, options.motionBlur, (time) => frameMotionSamples(scene, time, { ...options, fps, duration }, dimensions, fonts))
      : times);
    const limits = { ...VIDEO_LIMITS, ...videoLimits };
    const windowed = !still && format !== "lottie" && frameCount > 2 * limits.windowFrames;
    const media = await prepareMedia(lottieMediaScene, options, mediaRoot, {
      directory, format, fps, frameTimes: shownTimes, soundDuration, soundStart: audioStart,
      samples: samplesFor(shownTimes), design, dimensions, signal, warnings, gifSlots, videoLimits: limits,
      flowCacheDir, windowFrames: windowed ? limits.windowFrames : 0, silent, scriptLane: "export",
      ...(still && checkCache ? { checkCache } : {}),
    });
    if (media.videoPlans.length)
      pictureWindows = videoPictureWindows(media, { directory, frameTimes, windowFrames: limits.windowFrames, samplesFor, signal, limits, flowCacheDir });
    exportFacts = {
      ...(format !== "lottie" ? { renderedFrames: still ? 1 : frameCount } : {}),
      hasAudio: ["mp4", "webm", "mov"].includes(format) && audibleClips(media.audio, frameCount / fps, audioStart).length > 0,
    };
    if (format === "lottie") {
      if (options.motionBlur || options.dither) warnings.push({ code: "lottie-quality", message: "Lottie keeps editable vector animation; motion blur and dither apply to raster formats only." });
      const buffer = await exportLottieScene({
        scene, options, media, effectPlan, lottieTimes, frameCount, fps, dimensions, directory, mediaRoot, fonts, machine,
        signal, warnings, report, gifSlots, videoLimits, flowCacheDir, prepareMedia, setRasterizer: (next) => { rasterizer = next; },
      });
      return await finishBuffer(buffer);
    }
    if (sceneNeedsChromium(scene)) {
      if (still) rasterizer = await stillRasterizer({ mediaDirectory: directory, signal, graphics: machine.graphics });
      else {
        const workers = rasterWorkers ?? chooseRasterWorkers({ frames: frameCount, width: dimensions.width, height: dimensions.height, framesAtOnce: machine.framesAtOnce, keepFreePercent: machine.keepFreePercent });
        rasterizer = await createChromiumRasterizer({ directory: join(directory, "chromium"), mediaDirectory: directory, signal, workers, graphics: machine.graphics, claim: claimRasterWorkers(workers), onWorkerStopped: workerStopped });
      }
    }
    if (still) {
      aborted(signal);
      report({ stage: "render", completed: 0, total: 1 });
      const result = await renderQualityFrame(scene, stillTime, media, fonts, dimensions, { ...options, fps, duration }, { design, rasterizer, signal, previewBlur, draft });
      aborted(signal);
      report({ stage: "render", completed: 1, total: 1 });
      if (format === "jpeg") return await finishBuffer(await jpegFromPng(result.buffer, backgroundPaintAt(scene, stillTime, { design }), options.quality ?? 90));
      return await finishBuffer(result.buffer);
    }
    const frameDirectory = sequenceDirectory ?? directory;
    const auditFrames = options.renderQuality === "final" && ["mp4", "webm", "mov", "apng"].includes(format);
    const references = [];
    const useFiles = Boolean(sequenceDirectory) || format === "png-sequence" || (format === "gif" && !options.transparent && options.gifEncoder !== "ffmpeg");
    const rawFrames = !useFiles && (Boolean(rasterizer) || backgroundIsOpaque(scene));
    let renderedBytes = 0;
    const scriptsReady = scriptBatches(media.scripts, frameCount, (index) => frameSampleTimes(scene, frameTimes[index], { ...options, fps, duration }, dimensions, fonts, design), SCRIPT_BATCH, { prefetch: true });
    const frames = (producerSignal) => orderedFrames(frameTimes, async (time, index) => {
      const frameMedia = pictureWindows ? await pictureWindows.picturesFor(index) : media;
      try {
        await scriptsReady?.(index, producerSignal);
        return await renderQualityFrame(scene, time, frameMedia, fonts, dimensions, { ...options, fps, duration },
          { rasterizer, signal: producerSignal, pixels: rawFrames, cache: !rawFrames, label: `frame ${index + 1} of ${frameCount} at ${time.toFixed(3)} s`, previewBlur, draft });
      } finally { pictureWindows?.done(index); }
    }, producerSignal, Math.min(rasterizer ? 1 + rasterizer.workers : RENDER_POOL_SIZE, pictureWindows ? Math.max(2, limits.windowFrames) : Infinity));
    if (useFiles) for await (const result of frames(signal)) {
      const bytes = frameBytes(result, dimensions);
      const framePath = join(frameDirectory, `frame-${String(result.index).padStart(6, "0")}.png`);
      if (sequenceDirectory) await writeRetainedFrame(framePath, bytes);
      else await writeFile(framePath, bytes, { signal });
      renderedBytes += bytes.length;
      if (format === "png-sequence" && !sequenceDirectory && renderedBytes > PNG_ZIP_MAX_BYTES)
        throw new RangeError(`This PNG sequence passed the 4 GiB a ZIP can hold at frame ${result.index + 1} of ${frameCount}. Use a smaller size, a lower frame rate, a shorter scene, or a video format.`);
      report({ stage: "render", completed: result.index + 1, total: frameCount, ...(sequenceDirectory ? { renderedBytes } : {}) });
    }
    aborted(signal);
    if (sequenceDirectory) return { sequence: { directory: sequenceDirectory, frameCount }, size: renderedBytes, mime: "image/png", extension: "png", ...warningDetails() };
    const audio = audibleClips(media.audio, frameCount / fps, audioStart);
    let limiterCeiling, loudnessFilter;
    if (exportFacts.hasAudio) {
      const fitted = await fitSound(audio, frameCount / fps, format, { ...options, audioStart }, directory, signal, warnings);
      ({ limiterCeiling, loudnessFilter } = fitted);
      if (fitted.loudness) exportFacts.loudness = fitted.loudness;
    }
    report(useFiles ? { stage: "encode", completed: 0, total: 1 } : { stage: "render", completed: 0, total: frameCount });
    const ffmpeg = process.env.KINO_FFMPEG ?? process.env.OPEN_MOTION_FFMPEG ?? "ffmpeg";
    if (format === "png-sequence") {
      await archivePngSequence(directory, frameCount, output, { signal });
    } else if (format === "gif" && !options.transparent && options.gifEncoder !== "ffmpeg") {
      const gifski = process.env.KINO_GIFSKI ?? "gifski";
      try {
        await runProcess(gifski, [
          "--quiet", "--fps", String(fps), "--quality", String(options.quality ?? 95),
          "--width", String(dimensions.width), "--height", String(dimensions.height),
          "--repeat", options.loop === false ? "-1" : "0", "--output", output,
          ...frameTimes.map((_, index) => `frame-${String(index).padStart(6, "0")}.png`),
        ], signal, directory);
      } catch (error) {
        if (error.code === "ENOENT") throw new Error("GIF export requires gifski. Install gifski or configure KINO_GIFSKI.");
        throw error;
      }
    } else if (segmentOutputs) {
      const produced = frames(signal);
      const kept = [];
      let fed = Promise.resolve();
      try {
        for (const piece of segmentOutputs) {
          const turn = fed;
          let release;
          fed = new Promise((resolve) => { release = resolve; });
          const encoding = runExportStream(ffmpeg, encodeArgs(format, fps, piece.count, directory, piece.path, [], piece.count / fps, {
            ...options, pipeInput: true, rawFrameSize: rawFrames ? `${dimensions.width}x${dimensions.height}` : null, opaqueFrames: backgroundIsOpaque(scene),
          }), {
            signal: exportSignal,
            input: async function* (encoderSignal) {
              const cancel = () => renderController.abort();
              encoderSignal.addEventListener("abort", cancel, { once: true });
              try {
                await turn;
                for (let written = 0; written < piece.count; written += 1) {
                  const { value: result, done } = await produced.next();
                  if (done) throw new Error("The export ran out of frames before its last segment.");
                  const bytes = frameBytes(result, dimensions);
                  report({ stage: "render", completed: result.index + 1, total: frameCount });
                  yield bytes;
                }
              } finally { encoderSignal.removeEventListener("abort", cancel); release(); }
            },
          });
          const keep = Promise.all([encoding, kept.at(-1)]).then(async () => {
            aborted(signal);
            await noteGraphics();
            await onSegment?.(piece, { graphics: exportFacts.graphics ?? null, warnings: [...warnings] });
          });
          keep.catch(() => {});
          kept.push(keep);
          if (kept.length > 1) await kept.at(-2);
        }
        await Promise.all(kept);
      } catch (error) {
        renderController.abort();
        throw error;
      } finally {
        await Promise.allSettled(kept);
        await produced.return();
      }
      return { renderedFrames: frameCount, ...(exportFacts.graphics ? { graphics: exportFacts.graphics } : {}), ...warningDetails() };
    } else await runExportStream(ffmpeg, encodeArgs(format, fps, frameCount, directory, output, audio, frameCount / fps, {
      ...options, audioStart, pipeInput: true, rawFrameSize: rawFrames ? `${dimensions.width}x${dimensions.height}` : null,
      opaqueFrames: backgroundIsOpaque(scene), limiterCeiling, loudnessFilter,
    }), {
      signal: exportSignal,
      input: async function* (encoderSignal) {
        const cancel = () => renderController.abort();
        encoderSignal.addEventListener("abort", cancel, { once: true });
        try {
          for await (const result of frames(signal)) {
            const bytes = frameBytes(result, dimensions);
            if (auditFrames) references.push(await referenceForFrame(result));
            report({ stage: "render", completed: result.index + 1, total: frameCount });
            yield bytes;
          }
          report({ stage: "encode", completed: 0, total: 1 });
        } finally { encoderSignal.removeEventListener("abort", cancel); }
      },
    });
    aborted(signal);
    report({ stage: "encode", completed: 1, total: 1 });
    let planned = null, cutTimes = [];
    if (auditFrames || (draft && ["mp4", "webm", "mov"].includes(format))) ({ planned, cutTimes } = fileCuts(scene, frameTimes, fps, fonts));
    if (!auditFrames && draft && ["mp4", "webm", "mov"].includes(format)) {
      const motion = await inspectMotion(output, { format, fps, frameCount, planned, signal }).catch(() => { aborted(signal); return null; });
      if (motion) exportFacts.motion = { ...motion, cuts: cutTimes };
    }
    if (auditFrames) {
      report({ stage: "verify", completed: 0, total: 1 });
      const { motion, ...audit } = await inspectRenderedOutput(output, {
        format, fps, references, hasAudio: exportFacts.hasAudio, planned,
        ...(exportFacts.loudness ? { targetLufs: exportFacts.loudness.targetLufs } : {}),
        ...(exportFacts.loudness?.held && exportFacts.loudness.loudestAt !== null ? { heldAt: exportFacts.loudness.loudestAt } : {}),
        ...(exportFacts.loudness?.held && exportFacts.loudness.heldBy ? { heldBy: exportFacts.loudness.heldBy } : {}),
        ...(format === "mp4" ? { videoEncoder: mp4VideoEncoderFacts(options) } : {}),
      }, { signal });
      exportFacts.outputAudit = audit;
      if (motion) exportFacts.motion = { ...motion, cuts: cutTimes };
      if (!exportFacts.outputAudit.ok) {
        const failures = Object.entries(exportFacts.outputAudit.checks).filter(([, check]) => check.status === "fail");
        const details = failures.map(([, check]) => check.detail).filter(Boolean).join(" ");
        throw new Error(`Rendered file differs from its intended frames: ${failures.map(([name]) => name).join(", ")}.${details ? ` ${details}` : ""}`);
      }
      for (const message of exportFacts.outputAudit.warnings ?? []) warnings.push({ code: "output-audit", message });
      report({ stage: "verify", completed: 1, total: 1 });
    }
    if (outputPath) {
      await copyFile(output, outputPath);
      aborted(signal);
      await noteGraphics();
      return {
        path: outputPath, mime: info.mime, extension: info.extension,
        ...(format === "mp4" ? { mp4Encoder: options.mp4Encoder, videoEncoder: mp4VideoEncoderFacts(options) } : {}),
        ...warningDetails(), ...exportFacts,
      };
    }
    return await finishBuffer(await readFile(output));
  } finally {
    renderController.abort();
    try { await pictureWindows?.close(); await rasterizer?.close(); }
    finally { await removeTempFolder(directory); }
  }
}
