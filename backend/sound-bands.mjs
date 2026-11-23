// The audio behavior's band levels and hits (engine/audioLevels.js) of a sound file: decoded like
// the beat analysis (decodeMono, one decode at a time), measured once and kept beside the file as
// <file>.bands with the file's size and modified time (a changed file is measured again; the
// sidecar is deleted with its media, project-media-retention.mjs). soundLevelsFor gives
// applyOperations its soundLevels context; saved() is check's read (music_follow), never a measure.
import { readFile, rename, rm, stat, writeFile } from "node:fs/promises";
import { randomUUID } from "node:crypto";
import path from "node:path";
import { existsSync } from "node:fs";
import { AUDIO_LEVELS_VERSION, measureAudioLevels } from "../engine/audioLevels.js";
import { mediaIdFromSource } from "../engine/replaceMedia.js";
import { decodeMono } from "./audio-analysis.mjs";

export async function measureSoundBands(filename) {
  const { samples, sampleRate } = await decodeMono(filename);
  return measureAudioLevels(samples, sampleRate);
}

// Parsed sidecars kept in memory, keyed by the file and its size and modified time.
const KEPT_BANDS = 8;

/** {get(file), saved(file)}: the band levels, measured once and kept as <file>.bands. */
export function createSoundBandsCache({ measure = measureSoundBands } = {}) {
  const pending = new Map();
  const kept = new Map();
  const stampOf = async (file) => {
    try { const info = await stat(file); return `${info.size}:${Math.round(info.mtimeMs)}`; } catch { return null; }
  };
  async function readSaved(file, stamp) {
    if (stamp && kept.get(file)?.stamp === stamp) return kept.get(file).bands;
    try {
      const saved = JSON.parse(await readFile(`${file}.bands`, "utf8"));
      // An older sidecar without the file's stamp still counts when its version is current.
      if (saved?.version === AUDIO_LEVELS_VERSION && Array.isArray(saved.all) && (!saved.stamp || saved.stamp === stamp)) {
        kept.delete(file);
        kept.set(file, { stamp, bands: saved });
        if (kept.size > KEPT_BANDS) kept.delete(kept.keys().next().value);
        return saved;
      }
    } catch { /* missing or old */ }
    return null;
  }
  async function readOrMeasure(file) {
    const stamp = await stampOf(file);
    const saved = await readSaved(file, stamp);
    if (saved) return saved;
    const result = { ...(await measure(file)), ...(stamp ? { stamp } : {}) };
    const sidecar = `${file}.bands`;
    const temporary = `${sidecar}.${randomUUID()}.tmp`;
    try {
      await writeFile(temporary, JSON.stringify(result), { mode: 0o600, flag: "wx" });
      await rename(temporary, sidecar);
    } catch { /* the result still counts when the folder cannot be written */ }
    finally { await rm(temporary, { force: true }).catch(() => {}); }
    return result;
  }
  function get(file) {
    if (!pending.has(file)) pending.set(file, readOrMeasure(file).finally(() => pending.delete(file)));
    return pending.get(file);
  }
  /** The kept bands of `file`, or null when it has none current (nothing is measured). */
  async function saved(file) {
    return readSaved(file, await stampOf(file));
  }
  return { get, saved };
}

// The layer names or IDs that audio behaviors in `value` (operations) read.
function audioRefs(value, refs = new Set(), depth = 0) {
  if (!value || typeof value !== "object" || depth > 12) return refs;
  if (typeof value.behavior?.audio?.layer === "string") refs.add(value.behavior.audio.layer);
  for (const entry of Array.isArray(value) ? value : Object.values(value)) audioRefs(entry, refs, depth + 1);
  return refs;
}

/**
 * src -> band levels for each sound an audio behavior in `operations` names (a layer of
 * `document`, or one an operation adds with that name), or undefined when none does. A sound
 * that can't be measured is left out, so the engine refuses the edit with its own message.
 */
export async function soundLevelsFor(document, operations, { mediaRoot, cache }) {
  const refs = audioRefs(operations);
  if (!refs.size || !mediaRoot) return undefined;
  const sources = new Set();
  for (const layer of (document?.scenes ?? []).flatMap((scene) => scene.layers ?? []))
    if ((refs.has(layer.id) || refs.has(layer.name)) && typeof layer.src === "string") sources.add(layer.src);
  for (const operation of operations ?? []) {
    const properties = operation?.properties ?? operation?.layer;
    if (properties && refs.has(properties.name) && typeof properties.src === "string") sources.add(properties.src);
  }
  const levels = new Map();
  for (const src of sources) {
    const id = mediaIdFromSource(src);
    const file = id ? path.join(mediaRoot, id) : null;
    if (!file || !existsSync(file)) continue;
    try { levels.set(src, await cache.get(file)); } catch { /* left out: refused by the engine */ }
  }
  return levels;
}
