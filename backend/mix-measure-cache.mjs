// The mix measure (export.mjs measureMixPeaks: check's "mix:" line and its readout, look's sound
// readout), kept by what is heard.
//
// The measure decodes and meters a scene's whole mix with FFmpeg: 4 s on a 24 s trailer, 16 s on a
// 60 s one. Its answer depends only on the sound, so it is kept under a key made of the sound alone
// (mixSoundKey). An edit that moves a picture, or an agent's rebuild that deletes every layer and
// adds it again with new ids, finds the measure it already has. The answer names layers by id; it
// is kept with each id turned into the layer's place in the scene's list of sound layers
// (portableMix) and named again from the scene asked about (placedMix). Same key, same list.
//
// On disk (createMixMeasureStore), one JSON file per key under the agent folder, so a restarted
// kino reads it instead of running FFmpeg again: at most MIX_MEASURES_KEPT files and
// MIX_MEASURE_BYTES in all, the least recently used deleted first.
import { createHash } from "node:crypto";
import { mkdir, readFile, readdir, rename, rm, stat, utimes, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { flattenAnimations } from "../engine/animationTree.js";
import { isVisibilityOperation } from "../engine/visibilityOps.js";
import { mediaIdFromSource } from "../engine/replaceMedia.js";
import { isSoundEffect } from "./audio-analysis.mjs";

// Raise it when measureMixPeaks, sceneSoundClips or what they read gives another answer for the
// same sound. The source of export.mjs and audio-levels.mjs (where they live) is in the key too.
export const MIX_MEASURE_VERSION = 1;
export const MIX_MEASURES_KEPT = 128;
// A 24 s scene's measure is about 30 KB, a 10 minute one about 600 KB.
export const MIX_MEASURE_BYTES = 32 * 1024 * 1024;

// The layer fields that change what is heard (sceneSoundClips and what it calls read them):
// - type: an audio layer's file is analyzed for a beat, a video's sound stops while it is hidden.
// - media*: when and how the file plays (mediaStart, mediaDuration, mediaOffset, mediaSourceDuration,
//   mediaSpeed, mediaReverse, mediaFreeze, mediaFrameRate: playback.js mediaPlaybackRange and
//   mediaTime.js). The prefix keeps a new timing field in the key; the two picture-only ones it also
//   takes (mediaInterpolation, mediaMotionBlur) cost a measure, never a wrong one.
// - volume: the clip's level; 0 is how kino mutes a clip (there is no mute field).
// - voice*: keep_line's leveling (voiceLevel, voiceLift, voiceShift) and the voice cleanup chain
//   (voiceCleanup): mixLevels.js, voice-chain.mjs.
// - lowpass, highpass: the audio effects (lowpass-track.mjs).
// - visible, playbackWindows: a clip is heard only while it and its groups are drawn
//   (videoSound.js audibleRanges, export.mjs visibleLayerIds); groups are keyed by these too.
// - fitMusic: fit_music's pieces of one song (keepLine.js), as the head's place (an id otherwise).
const SOUND_FIELD = /^(?:type|media[A-Z]\w*|volume|voice[A-Z]\w*|lowpass|highpass|visible|playbackWindows|fitMusic)$/;
// The animated properties that change what is heard: Volume (fades, ducking, keep_line's marks),
// clip Speed, and the two filters' cutoffs. Hide and Show cut a video's sound (isVisibilityOperation).
const SOUND_PROPERTY = /"(?:volume|speed|lowpass|highpass)"/;
// The files beside a media file that the measure reads: its saved beat grid (.beats: a song leads
// "auto" loudness) and its saved words (.words-*: a spoken line is leveled over them). Its record
// (.json) counts only as whether it is a sound effect (never a song): kino rewrites the record for
// other reasons (a check saved new footage facts into 11 of trailer-v4's). Others (.lufs, .peaks)
// are made from the file itself.
const SOUND_SIDECAR = /^\.(?:beats|words-.+)$/;

/** The layers whose sound a scene's mix plays (sceneSoundClips reads these), in scene order. */
export function soundLayersOf(scene) {
  return (scene?.layers ?? []).filter((layer) => (layer.type === "audio" || layer.type === "video") && layer.src);
}

// An animation is in the key when it, or one it holds (a Composed group), changes what is heard;
// whole, without ids (a rebuild gives every animation a new one).
function soundAnimations(layer) {
  return (layer.animations ?? []).filter((animation) => flattenAnimations([animation])
    .some((part) => isVisibilityOperation(part) || SOUND_PROPERTY.test(JSON.stringify(part))));
}

function soundView(layer, places) {
  const view = {};
  for (const [field, value] of Object.entries(layer)) {
    if (!SOUND_FIELD.test(field)) continue;
    view[field] = field === "fitMusic" && places.has(value) ? { place: places.get(value) } : value;
  }
  const animations = soundAnimations(layer);
  if (animations.length) view.animations = animations;
  return view;
}

// The groups around a layer, from the inside out (a hidden group silences the video in it).
function groupsAround(layer, byId) {
  const groups = [];
  const seen = new Set([layer.id]);
  for (let parent = byId.get(layer.parentId); parent && !seen.has(parent.id); parent = byId.get(parent.parentId)) {
    seen.add(parent.id);
    groups.push(parent);
  }
  return groups;
}

// The names in a folder, read again only when the folder changed (an entry added, removed or
// renamed changes its time). A few folders: in practice only the media folder.
const listings = new Map();
async function namesIn(directory) {
  const info = await stat(directory).catch(() => null);
  if (!info) return [];
  const kept = listings.get(directory);
  if (kept?.mtimeMs === info.mtimeMs) return kept.names;
  const names = await readdir(directory).catch(() => []);
  listings.delete(directory);
  listings.set(directory, { mtimeMs: info.mtimeMs, names });
  if (listings.size > 8) listings.delete(listings.keys().next().value);
  return names;
}

// Whether a file is a sound effect (audio-analysis.mjs isSoundEffect), read again only when its
// record changed: the newest 512 files.
const soundEffects = new Map();
async function soundEffectOf(file) {
  const record = await stat(`${file}.json`).catch(() => null);
  if (!record) return false;
  const key = `${file}\n${record.size}\n${record.mtimeMs}`;
  if (!soundEffects.has(key)) {
    soundEffects.set(key, isSoundEffect(file));
    if (soundEffects.size > 512) soundEffects.delete(soundEffects.keys().next().value);
  }
  return soundEffects.get(key);
}

// A file as the measure hears it: where it is (inside the media folder: its name there, so the
// key survives a moved data folder), its size and modified time, whether it is a sound effect, and
// the size and modified time of its sound sidecars.
async function fileIdentity(src, mediaRoot) {
  const id = mediaIdFromSource(src);
  const file = id && mediaRoot ? path.join(mediaRoot, id) : String(src);
  const own = await stat(file).catch(() => null);
  const base = path.basename(file);
  const sidecars = [];
  for (const name of await namesIn(path.dirname(file))) {
    if (!name.startsWith(`${base}.`) || !SOUND_SIDECAR.test(name.slice(base.length)) || name.endsWith(".tmp")) continue;
    const info = await stat(path.join(path.dirname(file), name)).catch(() => null);
    if (info) sidecars.push([name.slice(base.length), info.size, info.mtimeMs]);
  }
  return [id ?? file, own?.size ?? null, own?.mtimeMs ?? null, await soundEffectOf(file), sidecars.sort((a, b) => (a[0] < b[0] ? -1 : 1))];
}

// The source of the modules that measure, read once: a kino with other measuring code keys anew.
let codeStamp = null;
function measuringCode() {
  codeStamp ??= Promise.all(["export.mjs", "audio-levels.mjs"].map((name) => readFile(fileURLToPath(new URL(`./${name}`, import.meta.url)), "utf8").catch(() => "")))
    .then((sources) => createHash("sha1").update(sources.join("\n")).digest("hex").slice(0, 16));
  return codeStamp;
}

/**
 * The key of `scene`'s mix measure: the scene's length, the measure's options (perLayer, heard and
 * the saved references' loudness, which "auto" follows), and for each sound layer in order its file
 * (fileIdentity), the fields and animations that change what is heard, and the same of every group
 * around it. Ids and names are left out: placedMix names the answer's layers from the scene asked about.
 */
export async function mixSoundKey(scene, { mediaRoot, options = {} } = {}) {
  const sounds = soundLayersOf(scene);
  const byId = new Map(scene.layers.map((layer) => [layer.id, layer]));
  const places = new Map(sounds.map((layer, place) => [layer.id, place]));
  const files = new Map();
  const layers = [];
  for (const layer of sounds) {
    if (!files.has(layer.src)) files.set(layer.src, await fileIdentity(layer.src, mediaRoot));
    layers.push({ file: files.get(layer.src), ...soundView(layer, places), groups: groupsAround(layer, byId).map((group) => soundView(group, places)) });
  }
  // The replacer writes each object's fields in name order (a rebuilt layer may list them in
  // another) and drops every "id" inside the layers' animations. The options keep theirs: the
  // references' ids are named in the answer ("auto" follows the median of ...).
  const sound = JSON.stringify(layers, (key, value) => (value && typeof value === "object" && !Array.isArray(value)
    ? Object.fromEntries(Object.keys(value).filter((field) => field !== "id").sort().map((field) => [field, value[field]])) : value));
  const text = JSON.stringify([MIX_MEASURE_VERSION, await measuringCode(), scene.duration, options]);
  return createHash("sha1").update(`${text}\n${sound}`).digest("hex");
}

/** The measure with each layer id turned into its place in `sounds` (soundLayersOf of the scene measured). */
export function portableMix(mix, sounds) {
  if (!mix) return mix ?? null;
  const places = new Map(sounds.map((layer, place) => [layer.id, place]));
  return { ...mix, places: mix.places.map((place) => ({ ...place,
    playing: place.playing.map((clip) => {
      if (!places.has(clip.layerId)) return clip;
      const { name, layerId, ...rest } = clip;
      return { sound: places.get(layerId), ...rest };
    }) })) };
}

/** A portableMix answer named from `sounds` (soundLayersOf of the scene asked about): as measureMixPeaks names it. */
export function placedMix(mix, sounds) {
  if (!mix) return mix ?? null;
  return { ...mix, places: mix.places.map((place) => ({ ...place,
    playing: place.playing.map((clip) => {
      if (clip.sound === undefined) return clip;
      const { sound, ...rest } = clip;
      const layer = sounds[sound];
      return { name: layer.name ?? layer.id, layerId: layer.id, ...rest };
    }) })) };
}

// JSON keeps no -Infinity or NaN (a silent stretch's peak): they are written as {"$number": "..."}.
const writeNumber = (key, value) => (typeof value === "number" && !Number.isFinite(value) ? { $number: String(value) } : value);
const readNumber = (key, value) => (value && typeof value === "object" && typeof value.$number === "string" && Object.keys(value).length === 1 ? Number(value.$number) : value);

/**
 * Mix measures on disk in `directory` (no directory: nothing is kept): get(key) gives { mix } or
 * null, set(key, mix) writes one and deletes the least recently used past `entries` files or `bytes`.
 */
export function createMixMeasureStore(directory, { entries = MIX_MEASURES_KEPT, bytes = MIX_MEASURE_BYTES } = {}) {
  const file = (key) => path.join(directory, `${key}.json`);

  async function get(key) {
    if (!directory) return null;
    try {
      const saved = JSON.parse(await readFile(file(key), "utf8"), readNumber);
      if (saved?.key !== key) return null;
      // Read again: it counts as newly used, so the oldest-first deletion keeps it.
      const now = new Date();
      await utimes(file(key), now, now).catch(() => {});
      return { mix: saved.mix ?? null };
    } catch { return null; }
  }

  async function set(key, mix) {
    if (!directory) return;
    await mkdir(directory, { recursive: true, mode: 0o700 });
    const temporary = `${file(key)}.${process.pid}.tmp`;
    await writeFile(temporary, JSON.stringify({ key, mix }, writeNumber), { mode: 0o600 });
    await rename(temporary, file(key));
    await prune();
  }

  // Keeps the most recently used files: at most `entries` and `bytes` in all.
  async function prune() {
    const names = (await readdir(directory).catch(() => [])).filter((name) => name.endsWith(".json"));
    const dated = await Promise.all(names.map(async (name) => {
      const info = await stat(path.join(directory, name)).catch(() => null);
      return { name, time: info?.mtimeMs ?? 0, size: info?.size ?? 0 };
    }));
    dated.sort((a, b) => a.time - b.time);
    let count = dated.length;
    let total = dated.reduce((sum, entry) => sum + entry.size, 0);
    for (const entry of dated) {
      if (count <= entries && total <= bytes) break;
      await rm(path.join(directory, entry.name), { force: true });
      count -= 1;
      total -= entry.size;
    }
  }

  return { get, set, prune };
}
