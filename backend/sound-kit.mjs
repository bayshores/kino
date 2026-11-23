// The edit kit: the sound effects video editors use (whooshes, impacts, hits, shutters, glitches,
// risers), fetched in the background on first use from free edit sound effect pack videos, never bundled. Each pack's
// first 4 minutes download as audio only (yt-dlp), are cut at their silences, measured and
// classified (engine/sfxFeatures.js), and kept as 16-bit mono WAV cuts in <data>/sound-kit with a
// kit.json index. The automatic sound pass (place_sounds at:"all") picks from these first.
//
// Limits: at most KIT_LIMITS.cutsPerPack cuts a pack, each KIT_LIMITS.maxSeconds long at most, and
// KIT_LIMITS.bytes on disk: past it the pack fetched longest ago is deleted first. kit.json is read
// once per size and modified time. Nothing about the project is sent: only fixed video ids.
import { existsSync, readFileSync, statSync } from "node:fs";
import { mkdir, rename, rm, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import { classifyEffect, isVoiceHeard, soundFeatures, voiceWords } from "../engine/sfxFeatures.js";
import { makeTempFolder, removeTempFolder } from "./temp-folders.mjs";
import { kitHeardFor } from "./sound-heard.mjs";

// The packs, from the study (.scratch/sfx-kit/STUDY.md, 2026-11-22): popular free edit packs whose
// sounds sit between silences (packs with music under the effects cut as one long sound and are
// left out), 6 to 330 s in all. key: the short name in each cut's id (sfx:kit-<kind>-<key>-<n>).
export const KIT_PACKS = Object.freeze([
  { id: "b9hBHt317mw", key: "swoosh", title: "Swoosh Pack (travel-film swooshes)", channel: "Haseeb Ahsan" },
  { id: "9gvwhl505-o", key: "whoosh", title: "Popular whoosh for edits", channel: "editaudios4u" },
  { id: "Hq_E6lm0WKw", key: "boom", title: "20 Cinematic Booms", channel: "StlabStudioMusic" },
  { id: "R24UqkKj90w", key: "shutter", title: "5 Camera Shutters", channel: "Sound Effects Treasure" },
  { id: "8zFB-ki2Gk4", key: "glitch", title: "10 Cinematic Glitch", channel: "from cut to creatives" },
  { id: "eCs8w3aAdSg", key: "amv", title: "12 SFX for AMV edits", channel: "Rasmx AMV" },
].map(Object.freeze));
// keepSeconds: a longer sound (a boom rings 4 to 13 s) is kept to its first 2.5 s, faded over the last 0.3 s.
// downloadBytes: one pack's audio download at most (the studied ones are 0.1 to 2.4 MB); fetchSeconds:
// no new pack starts after this long in one background fetch.
export const KIT_LIMITS = Object.freeze({ bytes: 40 * 1024 * 1024, cutsPerPack: 60, minSeconds: 0.04, maxSeconds: 15, keepSeconds: 2.5, downloadBytes: 30 * 1024 * 1024, fetchSeconds: 600 });
// After a fetch fails, the next one waits this long (a pass every few seconds would retry YouTube each time).
const RETRY_MS = 30 * 60 * 1000;
const TRIM_FADE = 0.3;
const RATE = 44100;
// A silence: 0.25 s or more at least 40 dB under the pack's loudest 5 ms window.
const SILENT_DB = 40;
const SILENT_SECONDS = 0.25;
const WINDOW = 0.005;
// Each cut keeps 10 ms before its first sound and 40 ms after its last, fading out over the last 10 ms.
const LEAD = 0.01, TAIL = 0.04, FADE = 0.01;
// The words each effect kind is found by (library sounds search, offerSounds).
export const KIT_WORDS = Object.freeze({
  whoosh: "whoosh swoosh swish transition edit", impact: "impact boom hit bass edit", hit: "hit punch snap edit",
  click: "click shutter snap edit", glitch: "glitch stutter digital edit", riser: "riser rise build swell transition edit", tone: "tone pitched",
  voice: "voice vocal",
});

export class SoundKitError extends Error {
  constructor(code, message) { super(message); this.code = code; }
}

/**
 * The sounding stretches of `samples` (mono, `sampleRate`) between silences: [{start, end}] in
 * seconds, each padded by LEAD and TAIL, from minSeconds to maxSeconds long.
 */
export function cutAtSilences(samples, sampleRate, { minSeconds = KIT_LIMITS.minSeconds, maxSeconds = KIT_LIMITS.maxSeconds } = {}) {
  const width = Math.max(1, Math.round(sampleRate * WINDOW));
  const db = [];
  for (let start = 0; start < samples.length; start += width) {
    let sum = 0;
    const end = Math.min(samples.length, start + width);
    for (let i = start; i < end; i += 1) sum += samples[i] * samples[i];
    db.push(10 * Math.log10(sum / Math.max(1, end - start) + 1e-12));
  }
  const floor = Math.max(...db) - SILENT_DB;
  const gap = Math.round(SILENT_SECONDS / WINDOW);
  const cuts = [];
  let open = -1, quiet = 0, lastLoud = -1;
  for (let i = 0; i <= db.length; i += 1) {
    const loud = i < db.length && db[i] >= floor;
    if (loud) { if (open < 0) open = i; lastLoud = i; quiet = 0; continue; }
    if (open < 0) continue;
    quiet += 1;
    if (quiet >= gap || i === db.length) {
      const start = Math.max(0, open * WINDOW - LEAD), end = Math.min(samples.length / sampleRate, (lastLoud + 1) * WINDOW + TAIL);
      if (end - start >= minSeconds && end - start <= maxSeconds) cuts.push({ start: Math.round(start * 1000) / 1000, end: Math.round(end * 1000) / 1000 });
      open = -1;
      quiet = 0;
    }
  }
  return cuts;
}

// A kept cut plays with its sample peak here (dBFS); a cut this many dB under the pack's loudest is dropped.
const PEAK_DBFS = -1;
const QUIET_DB = 24;

/** A 16-bit PCM mono WAV of `samples` times `level` (faded out over its last `fadeSeconds`). */
export function monoWav(samples, sampleRate, fadeSeconds = FADE, level = 1) {
  const body = Buffer.alloc(samples.length * 2);
  const fade = Math.max(1, Math.min(samples.length, Math.round(fadeSeconds * sampleRate)));
  for (let i = 0; i < samples.length; i += 1) {
    const gain = (i >= samples.length - fade ? (samples.length - i) / fade : 1) * level;
    body.writeInt16LE(Math.max(-32768, Math.min(32767, Math.round(samples[i] * gain * 32767))), i * 2);
  }
  const header = Buffer.alloc(44);
  header.write("RIFF", 0, "ascii"); header.writeUInt32LE(36 + body.length, 4); header.write("WAVEfmt ", 8, "ascii");
  header.writeUInt32LE(16, 16); header.writeUInt16LE(1, 20); header.writeUInt16LE(1, 22); header.writeUInt32LE(sampleRate, 24);
  header.writeUInt32LE(sampleRate * 2, 28); header.writeUInt16LE(2, 32); header.writeUInt16LE(16, 34);
  header.write("data", 36, "ascii"); header.writeUInt32LE(body.length, 40);
  return Buffer.concat([header, body]);
}

/**
 * deps: directory (<data>/sound-kit), downloadAudio(videoId, folder) → file (inspire's audio-only
 * download), decode(file, {sampleRate}) → {samples, sampleRate}, packs, limits, now, heardFor(pack, cut)
 * → a heard record or null (kitHeardFor, the shipped records).
 * entries(): the kit's cuts as library sounds; ensure(): fetches the packs not yet kept (one at a
 * time) and answers {fetched, failed}; file(id): a cut's WAV path.
 */
export function createSoundKit({ directory, downloadAudio, decode, packs = KIT_PACKS, limits = KIT_LIMITS, now = () => Date.now(), heardFor = kitHeardFor } = {}) {
  const index = path.join(directory, "kit.json");
  let cached = null;
  // kit.json, read once per size and modified time.
  function read() {
    let stamp = null;
    try { const info = statSync(index); stamp = `${info.size}:${info.mtimeMs}`; } catch { return { version: 1, packs: {} }; }
    if (cached?.stamp === stamp) return cached.data;
    let data = { version: 1, packs: {} };
    try { data = JSON.parse(readFileSync(index, "utf8")); } catch { /* unreadable: fetched again */ }
    cached = { stamp, data };
    return data;
  }
  async function save(data) {
    await mkdir(directory, { recursive: true });
    await writeFile(`${index}.part`, JSON.stringify(data), { mode: 0o600 });
    await rename(`${index}.part`, index);
  }

  function entries() {
    const data = read();
    return packs.flatMap((pack) => {
      let voices = 0;
      return (data.packs?.[pack.id]?.cuts ?? []).map((cut) => {
        // What the cut sounds like, from the shipped record of the same cut of the same pack (sound-heard.mjs).
        const heard = heardFor(pack.id, cut);
        // A cut heard as a voice (a laugh, words, a scream) is no effect whatever its shape measured:
        // kind "voice" (no move's EDIT_KINDS has it, so the automatic pass never places it), named
        // kit-voice-<pack>-<n> and found by what it is ("laugh"), not by the kind it measured as.
        if (isVoiceHeard(heard)) {
          voices += 1;
          return { id: `kit-voice-${pack.key}-${voices}`, words: voiceWords(heard), seconds: cut.seconds, lufs: -70, peak: cut.peak, source: "edit-kit", kit: { pack: pack.id, file: cut.file, cut: cut.id },
            fx: { ...cut.fx, kind: "voice" }, heard: { ...heard, family: "voice" } };
        }
        return { id: cut.id, words: KIT_WORDS[cut.kind] ?? cut.kind, seconds: cut.seconds, lufs: -70, peak: cut.peak, source: "edit-kit", kit: { pack: pack.id, file: cut.file }, fx: { kind: cut.kind, ...cut.fx },
          ...(heard ? { heard } : {}) };
      });
    });
  }
  // A kept cut by its id in entries() (a voice's kit-voice id) or in kit.json: { pack, cut } or null.
  function cutOf(id) {
    const data = read();
    const listed = entries().find((entry) => entry.id === id);
    const cutId = listed?.kit.cut ?? id;
    for (const pack of packs) {
      const cut = data.packs?.[pack.id]?.cuts?.find((item) => item.id === cutId);
      if (cut) return { pack, cut };
    }
    return null;
  }

  async function fetchPack(pack) {
    const folder = await makeTempFolder("kino-sound-");
    try {
      const file = await downloadAudio(pack.id, folder);
      if ((await stat(file)).size > limits.downloadBytes) throw new SoundKitError("too_big", `the pack's audio is over ${Math.round(limits.downloadBytes / 1048576)} MB`);
      const { samples, sampleRate } = await decode(file, { sampleRate: RATE });
      const counts = {}, cuts = [];
      let bytes = 0;
      await mkdir(path.join(directory, pack.key), { recursive: true });
      // Each kept part is measured as it plays (trimmed to keepSeconds).
      const measured = cutAtSilences(samples, sampleRate, limits).map(({ start, end }) => {
        const part = samples.subarray(Math.round(start * sampleRate), Math.round(Math.min(end, start + limits.keepSeconds) * sampleRate));
        const fx = soundFeatures(part, sampleRate);
        return { start, trimmed: end - start > limits.keepSeconds, part, fx, kind: classifyEffect(fx) };
      }).filter((cut) => cut.kind);
      // A cut QUIET_DB or more under the pack's loudest is a tail or a fragment (one boom, 40 dB
      // under its pack, sat 38 LU short of its aim at the volume limit). The rest play at PEAK_DBFS.
      const loudest = Math.max(...measured.map((cut) => cut.fx.peakDb));
      for (const { start, trimmed, part, fx, kind } of measured.filter((cut) => cut.fx.peakDb > loudest - QUIET_DB).slice(0, limits.cutsPerPack)) {
        counts[kind] = (counts[kind] ?? 0) + 1;
        const id = `kit-${kind}-${pack.key}-${counts[kind]}`;
        const wav = monoWav(part, sampleRate, trimmed ? TRIM_FADE : FADE, 10 ** ((PEAK_DBFS - fx.peakDb) / 20));
        await writeFile(path.join(directory, pack.key, `${id}.wav`), wav, { mode: 0o600 });
        bytes += wav.length;
        const rest = { ...fx };
        delete rest.peakDb;
        cuts.push({ id, kind, file: `${pack.key}/${id}.wav`, seconds: Math.round((part.length / sampleRate) * 1000) / 1000, peak: PEAK_DBFS, from: start, fx: rest });
      }
      return { title: pack.title, channel: pack.channel, fetchedAt: now(), bytes, cuts };
    } finally {
      await removeTempFolder(folder);
    }
  }

  // Past the byte limit: the pack fetched longest ago goes first (its folder and its index entry).
  async function trim(data) {
    const kept = Object.entries(data.packs).sort((a, b) => a[1].fetchedAt - b[1].fetchedAt);
    let total = kept.reduce((sum, [, pack]) => sum + (pack.bytes ?? 0), 0);
    while (total > limits.bytes && kept.length > 1) {
      const [id, pack] = kept.shift();
      total -= pack.bytes ?? 0;
      delete data.packs[id];
      const key = packs.find((item) => item.id === id)?.key;
      if (key) await rm(path.join(directory, key), { recursive: true, force: true });
    }
  }

  let pending = null, failure = null;
  // A pack trimmed for the byte limit stays out (data.dropped), so a full kit is not fetched again and again.
  const missingPacks = (data) => packs.filter((pack) => !data.packs?.[pack.id] && !(data.dropped ?? []).includes(pack.id));
  async function ensureNow() {
    const data = read();
    const missing = missingPacks(data);
    if (!missing.length) return { fetched: 0, failed: [] };
    if (!downloadAudio || !decode) throw new SoundKitError("unavailable", "kino cannot fetch its edit sound kit here (no downloader).");
    const failed = [];
    let fetched = 0;
    const started = Date.now();
    for (const pack of missing) {
      // The time cap: no new pack starts after limits.fetchSeconds; the rest wait for the next pass.
      if (Date.now() - started > limits.fetchSeconds * 1000) { failed.push({ id: pack.id, reason: `stopped after ${limits.fetchSeconds} s` }); continue; }
      try {
        data.packs = { ...(data.packs ?? {}), [pack.id]: await fetchPack(pack) };
        fetched += 1;
        // Saved after each pack, so the next pass uses what is on disk while the rest download.
        const before = Object.keys(data.packs);
        await trim(data);
        data.dropped = [...new Set([...(data.dropped ?? []), ...before.filter((id) => !data.packs[id])])];
        await save(data);
      } catch (error) { failed.push({ id: pack.id, reason: String(error?.message ?? error).split("\n")[0].slice(0, 160) }); }
    }
    if (failed.length) failure = { at: now(), reason: failed[0].reason, fetched };
    if (!fetched && failed.length === missing.length) throw new SoundKitError("offline", `kino could not fetch its edit sound kit (${failed[0].reason}); until it can, the pass places only the library sounds that measure edit-grade (key clicks: the CC0 swishes measure as pitched blips), so most moves stay silent.`);
    return { fetched, failed };
  }
  // One fetch at a time: a second caller waits for the first (scripts and tests await it).
  const ensure = () => (pending ??= ensureNow().finally(() => { pending = null; }));
  const ready = () => packs.length > 0 && !missingPacks(read()).length;
  const onDisk = () => packs.filter((pack) => read().packs?.[pack.id]).length;
  /**
   * The call path's way in: never waits. The first need starts one background fetch (one pack at a
   * time through the shared YouTube gate, each download capped at limits.downloadBytes, no new pack
   * after limits.fetchSeconds) and answers at once with what is on disk now: {state: "ready"} or
   * {state: "downloading" | "failed", have, of, reason?}. After a failure the next fetch waits RETRY_MS.
   */
  function start() {
    if (ready()) return { state: "ready" };
    const status = { have: onDisk(), of: packs.length };
    if (pending) return { state: "downloading", ...status };
    if (failure && now() - failure.at < RETRY_MS) return { state: "failed", ...status, reason: failure.reason };
    ensure().catch(() => { /* kept in failure; the receipt names it on the next pass */ });
    return { state: "downloading", ...status };
  }

  function file(id) {
    const found = cutOf(id);
    if (!found) return null;
    const full = path.join(directory, found.cut.file);
    return existsSync(full) ? full : null;
  }
  function credit(id) {
    const found = cutOf(id)?.pack;
    if (!found) return null;
    const page = `https://www.youtube.com/watch?v=${found.id}`;
    return { source: "kino edit kit", id: `sfx:${id}`, title: id, creator: found.channel, page, license: "unknown (YouTube)", licenseUrl: "",
      line: `"${id}" cut from "${found.title}" by ${found.channel} (${page}), license unknown (YouTube)` };
  }
  return { entries, ensure, start, ready, file, credit, packs };
}
