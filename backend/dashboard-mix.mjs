// Live-playback WAV sound mix cache and route handler for the dashboard (/api/dashboard/mix).
import { createHash } from "node:crypto";
import { readFile, stat } from "node:fs/promises";
import path from "node:path";
import { FPS_HELP, parseFps } from "../engine/frameRate.js";
import { sceneSoundClips, soundMixArgs, soundMixDuration } from "./export.mjs";
import { runExportProcess } from "./export-process.mjs";
import { httpError, requestAbort } from "./http-utils.mjs";
import { makeTempFolder, removeTempFolder } from "./temp-folders.mjs";

// Bounded WAV cache: 256 MB holds two 10-minute 48 kHz stereo mixes, oldest dropped first.
const MIX_BYTES_KEPT = 256 * 1024 * 1024;
const MIX_ENTRIES_KEPT = 128;
const MIX_KEYS_KEPT = 64;
const MIX_TIMEOUT_MS = 120_000;

export function createDashboardMix({ mediaRoot, projectRecord, revisionDocument, preparedScene, preview, mixTimeoutMs, NODE_ID }) {
  const mixes = new Map();
  const mixKeys = new Map();
  const mixing = new Map();

  function keepMix(key, wav) {
    mixes.delete(key);
    mixes.set(key, wav);
    let bytes = 0;
    for (const value of mixes.values()) bytes += value?.length ?? 0;
    for (const [oldKey, value] of mixes) {
      if ((bytes <= MIX_BYTES_KEPT && mixes.size <= MIX_ENTRIES_KEPT) || oldKey === key) break;
      mixes.delete(oldKey);
      bytes -= value?.length ?? 0;
    }
  }

  async function mixKey(clips, duration) {
    const parts = await Promise.all(clips.map(async (clip) => {
      const file = await stat(clip.source?.path ?? clip.path);
      const track = clip.volumeTrack;
      return [clip.source?.path ?? clip.path, file.size, file.mtimeMs, clip.source?.timing ?? null, clip.channels, clip.start, clip.source?.offset ?? clip.offset ?? 0, clip.duration ?? null, clip.end ?? null, clip.volume,
        track ? [track.sampleRate, createHash("sha256").update(await readFile(track.path)).digest("hex")] : null,
        clip.lowpass ? [clip.lowpass.cutoff, clip.lowpass.commands ?? null] : null,
        clip.highpass ? [clip.highpass.cutoff, clip.highpass.commands ?? null] : null, clip.levelDb ?? null, clip.levelLines ?? null, clip.voiceChain ?? false];
    }));
    return createHash("sha256").update(JSON.stringify([duration, parts])).digest("hex").slice(0, 32);
  }

  function joinMix(entry, signal) {
    if (signal?.aborted) return Promise.reject(Object.assign(new Error("Sound mix was cancelled."), { name: "AbortError" }));
    const token = Symbol("mix-waiter");
    entry.waiters.add(token);
    return new Promise((resolve, reject) => {
      let settled = false;
      const finish = (fn, value) => {
        if (settled) return;
        settled = true;
        signal?.removeEventListener("abort", onAbort);
        entry.waiters.delete(token);
        fn(value);
      };
      const onAbort = () => {
        if (settled) return;
        settled = true;
        entry.waiters.delete(token);
        if (entry.waiters.size === 0) entry.controller.abort();
        reject(Object.assign(new Error("Sound mix was cancelled."), { name: "AbortError" }));
      };
      signal?.addEventListener("abort", onAbort, { once: true });
      entry.task.then((value) => finish(resolve, value), (error) => finish(reject, error));
    });
  }

  function sceneMix(scene, fps, { signal } = {}) {
    const sceneKey = `${scene.key}\n${fps}`;
    const known = mixKeys.get(sceneKey);
    if (known !== undefined && mixes.has(known)) {
      keepMix(known, mixes.get(known));
      return Promise.resolve({ key: known, wav: mixes.get(known) });
    }
    if (mixing.has(sceneKey)) return joinMix(mixing.get(sceneKey), signal);
    const controller = new AbortController();
    const runSignal = AbortSignal.any([controller.signal, AbortSignal.timeout(mixTimeoutMs ?? MIX_TIMEOUT_MS)]);
    const waiters = new Set();
    const task = (async () => {
      const duration = soundMixDuration(scene.scene, fps);
      const directory = await makeTempFolder("kino-mix-");
      try {
        let clips;
        try {
          clips = await sceneSoundClips(scene.scene, { mediaRoot, directory, duration, signal: runSignal });
        } catch (error) {
          if (runSignal.aborted) throw error;
          const reason = error.syscall || error.path ? "a sound file this scene uses could not be read" : error.message.replace(/\.$/, "");
          throw httpError(422, `The sound could not be mixed: ${reason}. A render would stop here too.`);
        }
        const key = await mixKey(clips, duration);
        if (!mixes.has(key)) {
          const output = path.join(directory, "mix.wav");
          const args = soundMixArgs(clips, duration, output);
          if (args) await runExportProcess(process.env.KINO_FFMPEG ?? process.env.OPEN_MOTION_FFMPEG ?? "ffmpeg", args, runSignal);
          keepMix(key, args ? await readFile(output) : null);
        }
        mixKeys.delete(sceneKey);
        mixKeys.set(sceneKey, key);
        while (mixKeys.size > MIX_KEYS_KEPT) mixKeys.delete(mixKeys.keys().next().value);
        return { key, wav: mixes.get(key) };
      } finally {
        mixing.delete(sceneKey);
        await removeTempFolder(directory);
      }
    })();
    task.catch(() => {});
    const entry = { task, controller, waiters };
    mixing.set(sceneKey, entry);
    return joinMix(entry, signal);
  }

  async function mix(req, res, url) {
    const gone = requestAbort(res);
    try {
      const projectId = url.searchParams.get("project");
      const record = await projectRecord(projectId);
      const sceneId = url.searchParams.get("scene");
      const fps = parseFps(url.searchParams.get("fps") ?? "30");
      if (!sceneId || !NODE_ID.test(sceneId)) throw httpError(400, "Choose a scene.");
      if (fps === null) throw httpError(400, `${FPS_HELP}.`);
      const { revision, document } = await revisionDocument(url, projectId, record, sceneId);
      const started = Date.now();
      const scene = await preparedScene(projectId, revision, document, sceneId);
      if (gone.signal.aborted || req.destroyed || res.destroyed) return;
      preview?.touch();
      let result;
      try { result = await sceneMix(scene, fps, { signal: gone.signal }); }
      catch (error) { if (gone.signal.aborted) return; throw error; }
      if (gone.signal.aborted || req.destroyed || res.destroyed) return;
      const { key, wav } = result;
      const etag = `"${key}"`;
      const headers = {
        ETag: etag,
        "Cache-Control": "no-cache",
        "X-Content-Type-Options": "nosniff",
        "X-Mix-Rev": String(revision),
        "X-Mix-Ms": String(Date.now() - started),
      };
      if (req.headers["if-none-match"] === etag) { res.writeHead(304, headers); res.end(); return; }
      if (!wav) { res.writeHead(204, headers); res.end(); return; }
      res.writeHead(200, { ...headers, "Content-Type": "audio/wav", "Content-Length": wav.length });
      res.end(req.method === "HEAD" ? undefined : wav);
    } finally {
      gone.dispose();
    }
  }

  function clear() {
    mixes.clear();
    mixKeys.clear();
  }

  return { mix, clear };
}
