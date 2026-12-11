// Export segments: an MP4 export cut into 2 s pieces on its frame grid. Each piece is encoded on
// its own (it starts on a key frame) and kept in the render cache under a key of everything that
// decides its pixels and its encoding, so the render after a small edit draws only the pieces the
// edit reaches and joins the others as they are (FFmpeg's concat demuxer with stream copy: no
// encode-then-decode). The sound is mixed once for the whole file (export.mjs).
//
// A piece's key (renderContentKey adds the renderer's code, FFmpeg, fonts and media files by their
// bytes): the scene's own settings, the layers that may show in its frames (segmentLayers, with
// their parents, masks and the layers they name), its frame times and shutter samples, and every
// export option but the sound's. When unsure, a layer counts as shown: a wrong reuse is worse
// than a piece drawn again. Only MP4 (H.264) is cut: its pieces join exactly. GIF and APNG keep
// one palette or stream, Lottie is one JSON file, and WebM and MOV are drawn whole.
import { createHash } from "node:crypto";
import { platform, release } from "node:os";
import { hasEcho } from "../engine/effects/echo.js";
import { layerClocks } from "../engine/render.js";
import { hiddenThroughout, segmentLayers } from "./preview-segments.mjs";
import { renderContentKey } from "./render-segment-cache.mjs";

export const EXPORT_SEGMENT_SECONDS = 2;
// Raise when what a piece's pixels depend on changes in a way its key does not see.
const KEY_VERSION = 1;
// Options that only set the sound: pieces are silent.
const SOUND_OPTIONS = new Set(["loudness", "referenceLoudness"]);

/**
 * Whether an export with these (normalized) options is drawn in pieces: an MP4 of the whole scene,
 * played forward, that is not a final render (a final compares every frame of the file with the
 * frame it drew, so it draws them all) and not the fallback encoder.
 */
export function segmentsApply(format, options, { frameRange, still } = {}) {
  return format === "mp4" && !still && frameRange === undefined && options.profile !== "mp4.alt" &&
    options.renderQuality !== "final" && !options.transparent && (options.playbackDirection ?? "normal") === "normal";
}

/** The pieces of `frameCount` frames at `fps`: [{index, first, count}]; the last may be shorter. */
export function exportSegmentPlan(frameCount, fps) {
  const per = Math.max(1, Math.round(EXPORT_SEGMENT_SECONDS * fps));
  const plan = [];
  for (let first = 0, index = 0; first < frameCount; first += per, index += 1)
    plan.push({ index, first, count: Math.min(per, frameCount - first) });
  return plan;
}

// hiddenThroughout's answers by the layer's JSON and every time asked about, kept across renders:
// after an edit only the layers it changed are evaluated again.
const HIDDEN_KEPT = 20_000;
const hiddenAnswers = new Map();
function digest(text) { return createHash("sha1").update(text).digest("base64"); }

/**
 * Each piece's key and the ids of the layers in it, in plan order: [{key, layerIds}].
 * `frameTimes` are the export's frame times, `samplesAt(time)` the shutter sample times of a
 * frame (null without motion blur), `options` the export's normalized options with the encoder
 * it uses. `fonts`, `mediaRoot`, `graphics` and `scope` are as for renderContentKey.
 */
export async function exportSegmentKeys(scene, plan, { fps, frameTimes, samplesAt = null, options, fonts, mediaRoot, graphics, scope }) {
  const { layers: _layers, name: _name, ...settings } = scene;
  const layerText = new WeakMap();
  const timesText = new WeakMap();
  // A layer that draws other moments than the frame's never counts as hidden: an echo draws its
  // earlier states, and a layer on a held clock (frameRate) draws an earlier time.
  const hidden = (layer, times) => {
    if (hasEcho(layer) || layerClocks(scene.layers, layer).length) return false;
    if (!layerText.has(layer)) layerText.set(layer, digest(JSON.stringify(layer)));
    if (!timesText.has(times)) timesText.set(times, digest(times.join(",")));
    const key = `${layerText.get(layer)}|${timesText.get(times)}`;
    if (hiddenAnswers.has(key)) {
      const answer = hiddenAnswers.get(key);
      hiddenAnswers.delete(key);
      hiddenAnswers.set(key, answer);
      return answer;
    }
    const answer = hiddenThroughout(layer, times);
    hiddenAnswers.set(key, answer);
    if (hiddenAnswers.size > HIDDEN_KEPT) hiddenAnswers.delete(hiddenAnswers.keys().next().value);
    return answer;
  };
  const exportOptions = Object.fromEntries(Object.entries(options).filter(([name]) => !SOUND_OPTIONS.has(name)));
  const step = 1 / fps;
  const keys = [];
  for (const piece of plan) {
    const times = frameTimes.slice(piece.first, piece.first + piece.count);
    const samples = samplesAt ? times.map((time) => samplesAt(time)) : null;
    // The frames, a frame either side (a shutter opens across the frame's edges) and every sample.
    const checked = [...new Set([times[0] - step, ...times, times.at(-1) + step, ...(samples?.flat() ?? [])])]
      .filter((time) => time >= 0).sort((left, right) => left - right);
    const layers = segmentLayers(scene, checked, { hidden });
    const key = await renderContentKey({ ...settings, layers }, {
      kinoExportSegment: KEY_VERSION, system: `${platform()} ${release()}`, ...exportOptions,
      first: piece.first, count: piece.count, times, ...(samples ? { samples } : {}),
    }, { fonts, mediaRoot, graphics, scope });
    keys.push({ key, layerIds: layers.map((layer) => layer.id) });
  }
  return keys;
}

/** Consecutive pieces not reused, as runs: [[piece, ...], ...]. */
export function missingRuns(pieces) {
  const runs = [];
  let run = null;
  for (const piece of pieces) {
    if (piece.reused) { run = null; continue; }
    if (!run) runs.push(run = []);
    run.push(piece);
  }
  return runs;
}

/** FFmpeg concat demuxer list of `paths` (absolute). */
export function concatList(paths) {
  return `ffconcat version 1.0\n${paths.map((path) => `file '${path.replaceAll("'", "'\\''")}'`).join("\n")}\n`;
}

// What a reused piece repeats from when it was drawn: the warnings about its own layers or none
// in particular (a missing image is in its key, so it is still missing), but not a drawing worker
// that stopped then, nor the font warnings the whole export finds again.
const NOT_REPEATED = new Set(["chromium-worker-stopped", "missing-font-fallback", "missing-glyphs"]);
export function keptWarnings(warnings, layerIds) {
  const own = new Set(layerIds);
  return (warnings ?? []).filter((warning) => !NOT_REPEATED.has(warning?.code) &&
    (warning?.layerId === undefined || own.has(warning.layerId))).slice(0, 20);
}

/** `extra` warnings added to `warnings` (in place), each once. */
export function addWarnings(warnings, extra) {
  const known = new Set(warnings.map((warning) => JSON.stringify(warning)));
  for (const warning of extra ?? []) {
    const text = JSON.stringify(warning);
    if (known.has(text)) continue;
    known.add(text);
    warnings.push(warning);
  }
}
