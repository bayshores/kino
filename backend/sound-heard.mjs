// What each sound effect sounds like, in words, with no model at edit time.
//
// scripts/hear-sounds.mjs (hand-run) describes every library sound and every edit-kit cut alone:
// a local audio model names it, CLAP labels it, soundFeatures measures it (engine/sfxFeatures.js:
// facts, family, heardText). The records ship with kino: a library sound's in assets/sound-library.json
// (`heard`), an edit-kit cut's in assets/sound-kit-heard.json, found again by its pack and where it
// was cut (a user's own download of the same pack cuts the same places).
//
// A sound with no record (a person's own file, a cut from a changed pack) gets facts and CLAP labels
// here, when it is asked for: CLAP's text vectors for the labels ship in assets/sound-label-vectors.json
// (the text half of the model never loads), and each answer is kept by the file's size and modified
// time, SOUND_HEARD_LIMIT files at most (the oldest goes first).
import { readFileSync, statSync } from "node:fs";
import { stat } from "node:fs/promises";
import { createHash } from "node:crypto";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { classifyEffect, factsOf, soundFamily, soundFeatures, SOUND_LABELS } from "../engine/sfxFeatures.js";
import { CLAP_MODEL, decodeVector, dot } from "./music-embed.mjs";

const ASSETS = path.join(path.dirname(fileURLToPath(import.meta.url)), "..", "assets");
export const KIT_HEARD_FILE = path.join(ASSETS, "sound-kit-heard.json");
export const LABEL_VECTORS_FILE = path.join(ASSETS, "sound-label-vectors.json");
export const SOUND_HEARD_LIMIT = 64;
// A file this long or longer is music or a voice, not an effect: it is not measured here.
export const HEARD_MAX_SECONDS = 10;

/** The key of an edit-kit cut: its pack, then where it starts and ends in the pack's audio (ms). */
export const kitHeardKey = (pack, cut) => `${pack}:${Math.round(cut.from * 1000)}:${Math.round((cut.from + cut.seconds) * 1000)}`;
/** A short hash of a cut's decoded 16-bit samples (the WAV's data chunk): the same cut hashes the same. */
export const samplesHash = (wav) => createHash("sha256").update(wav.subarray(44)).digest("hex").slice(0, 12);

// A JSON file in assets/, read again only when its size or modified time changes.
function fileReader(file, empty) {
  let kept = null;
  return () => {
    let stamp;
    try { const info = statSync(file); stamp = `${info.size}:${info.mtimeMs}`; } catch { return empty; }
    if (kept?.stamp !== stamp) {
      let data = empty;
      try { data = JSON.parse(readFileSync(file, "utf8")); } catch { /* unreadable: no records */ }
      kept = { stamp, data };
    }
    return kept.data;
  };
}
const kitTable = fileReader(KIT_HEARD_FILE, { cuts: {} });
const vectorTable = fileReader(LABEL_VECTORS_FILE, { model: null, labels: {} });

// Another download of the same pack can decode a few ms apart: the AMV pack's cuts on a fresh data
// folder started 95 ms after the shipped records (one 10 ms before), each the same length. A record
// in the same pack starting within KIT_HEARD_SLACK seconds and as long within KIT_HEARD_LENGTH is
// the same cut (cuts sit 0.25 s of silence or more apart, so no two are that close).
const KIT_HEARD_SLACK = 0.15;
const KIT_HEARD_LENGTH = 0.03;
let packIndex = null;
// The shipped records by pack, [{from, seconds, record}], built once per read of the table.
function recordsOf(pack) {
  const table = kitTable();
  if (packIndex?.table !== table) {
    const byPack = new Map();
    for (const [key, record] of Object.entries(table.cuts ?? {})) {
      const [id, from, to] = key.split(":");
      if (!byPack.has(id)) byPack.set(id, []);
      byPack.get(id).push({ from: Number(from) / 1000, seconds: (Number(to) - Number(from)) / 1000, record });
    }
    packIndex = { table, byPack };
  }
  return packIndex.byPack.get(pack) ?? [];
}

/** The stored record of an edit-kit cut (`cut` as kit.json keeps it: from, seconds), or null: the same key, else the nearest within a few ms. */
export function kitHeardFor(pack, cut) {
  const exact = kitTable().cuts?.[kitHeardKey(pack, cut)];
  if (exact) return exact;
  let best = null;
  for (const entry of recordsOf(pack)) {
    const apart = Math.abs(entry.from - cut.from);
    if (apart <= KIT_HEARD_SLACK && Math.abs(entry.seconds - cut.seconds) <= KIT_HEARD_LENGTH && (!best || apart < best.apart)) best = { apart, record: entry.record };
  }
  return best?.record ?? null;
}

let vectors = null;
/** SOUND_LABELS' CLAP vectors as [[label, Float32Array]] (shipped), or null when the file is missing or another model's. */
function labelVectors() {
  const table = vectorTable();
  if (table.model !== CLAP_MODEL || vectors?.source !== table) {
    vectors = { source: table, list: table.model === CLAP_MODEL ? SOUND_LABELS.map(([label]) => [label, decodeVector(table.labels?.[label])]).filter(([, vector]) => vector) : [] };
  }
  return vectors.list.length ? vectors.list : null;
}

/** The three labels nearest a sound's CLAP vector, [[label, score]], or [] when the label vectors are not shipped. */
export function topLabels(vector) {
  const list = labelVectors();
  const sound = typeof vector === "string" ? decodeVector(vector) : vector;
  if (!list || !sound) return [];
  return list.map(([label, own]) => [label, Math.round(dot(sound, own) * 100) / 100]).sort((a, b) => b[1] - a[1]).slice(0, 3);
}

/**
 * A record from samples alone: measured facts, CLAP's labels (`embed(samples, rate)` →
 * {vector} | null), and the family those make. Its words are CLAP's best label.
 */
export async function measuredHeard(samples, sampleRate, embed = null) {
  const features = soundFeatures(samples, sampleRate);
  if (!features) return null;
  const facts = factsOf(features, classifyEffect(features));
  const embedded = await embed?.(samples, sampleRate).catch(() => null);
  const clap = embedded?.vector ? topLabels(embedded.vector) : [];
  return { words: clap[0]?.[0] ?? "", family: soundFamily({ clap, facts }), clap, facts };
}

/**
 * deps: embed(samples, rate) (CLAP's audio half), decode(file, {sampleRate}) → {samples, sampleRate}.
 * get(file) → the record of a file on disk, measured once per size and modified time.
 */
export function createHeardCache({ embed, decode, limit = SOUND_HEARD_LIMIT } = {}) {
  const kept = new Map();
  async function get(file) {
    const { size, mtimeMs } = await stat(file);
    const key = `${file}:${size}:${mtimeMs}`;
    if (!kept.has(key)) {
      if (kept.size >= limit) kept.delete(kept.keys().next().value);
      kept.set(key, decode(file, { sampleRate: 44100 }).then(({ samples, sampleRate }) => measuredHeard(samples, sampleRate, embed)).catch(() => { kept.delete(key); return null; }));
    }
    return kept.get(key);
  }
  return { get };
}
