// Measurement pipeline for Inspire: downloading small copies, shot/beat/voice/fingerprint/strip/still
// analysis, clip retention, thumbnail fetching, live preview frames, and bounded still-contrast cache.
import { randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { mkdir, rename, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { cutFacts } from "../engine/cutFacts.js";
import { keyframeStills, sameFrames, shotMiddles } from "./look-embed.mjs";
import { trimFlowCache } from "./media-remap.mjs";
import { botCheckError } from "./process-slots.mjs";
import { measureNumbers, round, soundShape } from "./inspire-vetting.mjs";
import { MEASURE_SECONDS, THUMB_HOST, liveFlow } from "./inspire-ytdlp.mjs";

const MAX_THUMB_BYTES = 2 * 1024 * 1024;
const MAX_STILL_CONTRASTS = 512;

export function createInspireMeasurer({
  deps, heavy, directory, workRoot, clipsRoot, youtube, now,
  forced, heardOnly, voiceWanted, paths, getRunning, setPhase,
  load, save, changed, isSound, unmeasured, start, publish,
  constants: { CLIPS_KEPT_BYTES, INSPIRE_VERSION, LIVE_EVERY_MS, REFERENCE_MIN_SHOT_FRAMES, STILLS_EACH },
}) {
  const { keyOf, fileOf, stripsOf, stillsOf, soundOf, clipOf } = paths;

  async function keepClip(record, file) {
    const ext = path.extname(file).slice(1).toLowerCase();
    if (!["mp4", "webm"].includes(ext)) return null;
    await mkdir(clipsRoot, { recursive: true, mode: 0o700 });
    await rename(file, clipOf(record.id, ext));
    for (const extension of [".mp4", ".webm"]) await trimFlowCache(clipsRoot, { maxBytes: CLIPS_KEPT_BYTES, extension, keepMs: 0 }).catch(() => {});
    return ext;
  }

  let lastLive = 0;
  function liveFrame(record, frame) {
    const running = getRunning();
    if (running?.id !== record.id || now() - lastLive < LIVE_EVERY_MS) return;
    lastLive = now();
    let image = null;
    try {
      const bytes = frame.bgra && deps.encodeFrame ? deps.encodeFrame(frame) : null;
      if (bytes?.length) image = `data:image/jpeg;base64,${Buffer.from(bytes).toString("base64")}`;
    } catch { /* no picture this time */ }
    const live = {
      id: record.id, t: round(frame.t, 2), seconds: round(frame.seconds, 2), image, flow: liveFlow(frame.flow, frame.width, frame.height),
      text: (frame.text ?? []).filter((line) => Array.isArray(line.box)).slice(0, 12).map((line) => ({ box: line.box, s: String(line.s ?? "").slice(0, 80) })),
    };
    running.live = live;
    try { publish({ type: "inspire-live", live }); } catch { /* the dashboard may be gone */ }
  }

  async function measureHeard(record, signal) {
    const folder = path.join(workRoot, `${keyOf(record.id)}-heard-${randomUUID().slice(0, 8)}`);
    const local = record.local?.path ?? null;
    try {
      if (local ? !existsSync(local) : youtube.paused()) return;
      await mkdir(folder, { recursive: true, mode: 0o700 });
      const file = local ?? await heavy.download(record.id.slice(3), folder, { signal });
      const heard = await heavy.heard(file, { seconds: record.seconds, bpm: record.bpm ?? null, signal, voice: true });
      if (heard) { record.heard = heard; await save(record); }
    } catch { /* left out */ } finally {
      await rm(folder, { recursive: true, force: true }).catch(() => {});
    }
  }

  async function measureSound(record, signal) {
    const folder = path.join(workRoot, `${record.id.slice(3)}-${randomUUID().slice(0, 8)}`);
    const force = forced.delete(record.id);
    try {
      if (!deps.downloadSound || !deps.decodeSound || !deps.soundPreview) throw new Error("kino cannot measure sound effects here.");
      if (!force && youtube.paused()) throw botCheckError();
      await mkdir(folder, { recursive: true, mode: 0o700 });
      const file = await heavy.downloadSound(record.id.slice(3), folder, { signal, force });
      setPhase(record, "reading the sound");
      const { samples, sampleRate } = await heavy.decodeSound(file, { signal });
      const shape = soundShape(samples, sampleRate);
      setPhase(record, "keeping a preview");
      await mkdir(path.join(directory, "sounds"), { recursive: true, mode: 0o700 });
      const temporary = path.join(folder, "preview.m4a");
      await heavy.soundPreview(file, temporary, { start: shape.start, end: shape.end, signal });
      let loudness = null;
      try { loudness = await heavy.soundLoudness?.(temporary, { signal }) ?? null; }
      catch (error) { if (signal.aborted) throw error; }
      await rename(temporary, soundOf(record.id));
      let embedding = null;
      if (deps.embedSound) {
        try { embedding = await deps.embedSound(samples.subarray(Math.round(shape.start * sampleRate), Math.round(shape.end * sampleRate)), sampleRate); }
        catch { /* ranked by words alone */ }
      }
      Object.assign(record, { state: "measured", sound: { ...shape, loudness: Number.isFinite(loudness) ? round(loudness, 1) : null, ...(embedding ? { embedding } : {}) }, error: null, measuredAt: new Date(now()).toISOString() });
    } catch (error) {
      if (signal.aborted) record.state = record.sound ? "measured" : "found";
      else Object.assign(record, { state: "failed", error: String(error?.message ?? error).split("\n")[0].slice(0, 200) });
    } finally {
      await rm(folder, { recursive: true, force: true }).catch(() => {});
    }
    await save(record).catch(() => {});
  }

  async function measure(id, signal) {
    const record = await load(id);
    if (!record) return;
    changed(record);
    await start();
    if (heardOnly.delete(id) && !forced.has(id) && !isSound(record) && !unmeasured(record)) return measureHeard(record, signal);
    if (isSound(record)) return measureSound(record, signal);
    const folder = path.join(workRoot, `${keyOf(record.id)}-${randomUUID().slice(0, 8)}`);
    const force = forced.delete(id);
    const local = record.local?.path ?? null;
    try {
      if (local) { if (!existsSync(local)) throw new Error(`${local} is not there any more.`); }
      else if (!force && youtube.paused()) throw botCheckError();
      await mkdir(folder, { recursive: true, mode: 0o700 });
      const file = local ?? await heavy.download(record.id.slice(3), folder, { signal, force });
      setPhase(record, "reading cuts");
      const probed = await heavy.probe(file, { signal });
      if (probed.width > 0 && probed.height > 0) record.vertical = probed.height > probed.width;
      const seconds = Math.min(MEASURE_SECONDS, probed.duration || record.duration || 0);
      if (!(seconds > 0)) throw new Error("The download has no length.");
      const { shots, flashes, fps, levels } = await heavy.findShots(file, { duration: seconds, signal, minShotFrames: REFERENCE_MIN_SHOT_FRAMES, levels: true });
      const read = { seconds, fps: fps ?? undefined, flashes: (flashes ?? []).filter((flash) => flash.start < seconds).length };
      const runningAtCuts = getRunning();
      if (runningAtCuts?.id === record.id) runningAtCuts.partial = measureNumbers({ cuts: shots.slice(1).map((shot) => shot.start), beats: [], ...read });
      setPhase(record, "finding the beat");
      let beat = null;
      try { beat = await heavy.findBeats(file, { signal }); }
      catch (error) { if (signal.aborted) throw error; /* no sound: no beat to measure */ }
      const numbers = measureNumbers({ cuts: shots.slice(1).map((shot) => shot.start), beats: beat?.beats ?? [], steady: beat?.steady !== false, ...read });
      const runningAtBeats = getRunning();
      if (runningAtBeats?.id === record.id) runningAtBeats.partial = { ...numbers, ...(beat?.bpm ? { bpm: beat.bpm } : {}) };
      let heard = null;
      if (heavy.heard) {
        try { heard = await heavy.heard(file, { seconds, bpm: beat?.bpm ?? null, signal, voice: voiceWanted.has(id) }); }
        catch (error) { if (signal.aborted) throw error; }
      }
      if (levels?.length) numbers.picture = cutFacts({ cuts: numbers.cuts, levels, turn: heard?.change?.at ?? null, seconds });
      let fingerprint = null, strips = [], fingerprintError = null;
      if (deps.fingerprint) {
        setPhase(record, "reading motion and text");
        try {
          const measured = await heavy.fingerprint(file, { seconds, cuts: numbers.cuts, signal, onFrame: (frame) => liveFrame(record, frame) });
          fingerprint = measured.fingerprint;
          await writeFile(fileOf(record.id, "prints.json"), JSON.stringify(measured.prints ?? []), { mode: 0o600 });
          if (deps.strips) {
            setPhase(record, "keeping frame strips");
            await mkdir(path.join(directory, "strips"), { recursive: true, mode: 0o700 });
            const { stripMoments } = await import("./measure/strips.mjs");
            strips = await heavy.strips(file, stripMoments(fingerprint, numbers.cuts), stripsOf(record.id), { signal });
          }
        } catch (error) {
          if (signal.aborted) throw error;
          fingerprintError = String(error?.message ?? error).split("\n")[0].slice(0, 200);
        }
      }
      let stills = [];
      if (deps.stills) {
        setPhase(record, "keeping stills");
        try { stills = await heavy.stills(file, seconds, stillsOf(record.id), { signal }); }
        catch (error) { if (signal.aborted) throw error; }
      }
      let look = null;
      if (deps.look && stills.length) {
        setPhase(record, "looking at shots");
        try {
          const frames = keyframeStills(stills, shotMiddles(numbers.cuts, seconds));
          const embedded = await deps.look.images(frames.map((still) => path.join(stillsOf(record.id), still.file)));
          if (embedded) look = { ...embedded, at: frames.map((still) => still.at) };
        } catch (error) { if (signal.aborted) throw error; }
      }
      Object.assign(record, {
        state: "measured", numbers, bpm: beat?.bpm ?? null, error: null, measuredAt: new Date(now()).toISOString(), version: INSPIRE_VERSION,
        fingerprint, strips, fingerprintError, stills, stillsEach: STILLS_EACH, seconds,
        ...(heard ? { heard } : {}),
        ...(look ? { look, same: sameFrames(look) } : {}),
      });
      if (!local) { try { const ext = await keepClip(record, file); if (ext) record.clip = ext; } catch { /* played on its page only */ } }
    } catch (error) {
      if (signal.aborted) record.state = "found";
      else Object.assign(record, { state: "failed", error: String(error?.message ?? error).split("\n")[0].slice(0, 200) });
    } finally {
      await rm(folder, { recursive: true, force: true }).catch(() => {});
    }
    await save(record).catch(() => {});
  }

  async function fetchThumb(record, signal) {
    if (record.thumb) return;
    try {
      const url = new URL(record.thumbnail);
      if (url.protocol !== "https:" || url.hostname !== THUMB_HOST) return;
      const bytes = await deps.fetchThumb(url.href, { signal });
      if (!bytes?.length || bytes.length > MAX_THUMB_BYTES) return;
      await writeFile(fileOf(record.id, "jpg"), bytes, { mode: 0o600 });
      record.thumb = true;
      await save(record);
      changed(record);
    } catch { /* the tile shows its ASCII stand-in */ }
  }

  // Bounded LRU cache of median still contrasts per reference + stills set.
  const stillContrasts = new Map();
  async function withStillContrast(record, id) {
    const fingerprint = record.fingerprint;
    if (!fingerprint.look || Number.isFinite(fingerprint.look.contrast) || !record.stills?.length) return fingerprint;
    const key = `${id}:${record.stills.length}:${record.stills.at(-1)?.file}`;
    let contrast;
    if (stillContrasts.has(key)) {
      contrast = stillContrasts.get(key);
      stillContrasts.delete(key);
      stillContrasts.set(key, contrast);
    } else {
      const { imageContrast } = await import("./agent/versus.mjs");
      const values = [];
      for (const still of record.stills) {
        const value = await imageContrast(path.join(stillsOf(id), still.file));
        if (Number.isFinite(value)) values.push(value);
      }
      values.sort((a, b) => a - b);
      const middle = Math.floor(values.length / 2);
      contrast = !values.length ? null : Math.round((values.length % 2 ? values[middle] : (values[middle - 1] + values[middle]) / 2) * 100) / 100;
      stillContrasts.set(key, contrast);
      while (stillContrasts.size > MAX_STILL_CONTRASTS) stillContrasts.delete(stillContrasts.keys().next().value);
    }
    return contrast === null ? fingerprint : { ...fingerprint, look: { ...fingerprint.look, contrast, contrastFrom: "stills" } };
  }

  return { measure, fetchThumb, withStillContrast };
}
