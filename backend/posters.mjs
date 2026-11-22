// Small pictures of what kino already made, for the dashboard: a finished render's poster (the
// render's done card, frontend/dashboard/live.jsx) and a project card's poster (the projects
// screen, frontend/dashboard/screens.jsx). Nothing is rendered for them: a render's poster is one
// frame of its file; a project's is its newest finished render's (the highest revision: a saved
// render job, or a render its own call log names, for a project made in another data folder),
// else the newest single frame an agent looked at (look mode "frame", agent/out/<project>/
// frame-*.png). A video's frame is picked from SAMPLES moments across its middle third: the one
// nearest the median brightness and color, leaving out near-black and near-white frames, so a
// fade, a black gap or a flash is not the poster. Each is made once, a 320 px JPEG kept by its key
// (the render id, or the project and its revision) in <data>/cache/posters, one at a time, FFmpeg
// at low priority, under POSTER_CACHE_BYTES, the ones used longest ago deleted first. A card off
// screen asks for none (the page loads them lazily).
import { mkdir, open, readFile, readdir, rename, rm, stat, utimes } from "node:fs/promises";
import path from "node:path";
import { ffmpegCommand } from "./media-probe.mjs";
import { runExportProcess } from "./export-process.mjs";
import { inBackground } from "./render-activity.mjs";
import { trimFlowCache } from "./media-remap.mjs";

export const POSTER_WIDTH = 320;
// A 320 px JPEG is 10 to 30 KB: 16 MB holds hundreds.
export const POSTER_CACHE_BYTES = 16 * 1024 * 1024;
const VIDEO = new Set(["mp4", "webm", "mov", "gif"]);
const LOOK_FRAME = /^frame-[0-9a-f]{6,40}\.png$/;
// A video's poster is picked from this many moments.
export const SAMPLES = 5;
// Average luma (0 to 255) at or under DARK, or at or over LIGHT, is a blank frame.
const DARK = 28;
const LIGHT = 228;
// "R4 final done rev 20 1920×1080 30fps 15s · rendered <scene>: /…/x-r20-final-R4.mp4 (45…": a
// render call's summary in the project's call log.
const LOGGED_RENDER = /^(R\d{1,9}) \w+ done rev (\d{1,9})\b[^:]*: (\/.+?\.(mp4|webm|mov|gif)) \(/;
const LOGGED_SECONDS = /\s(\d+(?:\.\d+)?)s\s·/;
const CALL_LOGS_KEPT = 32;

/** The moments a video of `duration` seconds is sampled at: SAMPLES even steps across its middle third. */
export function middleTimes(duration, samples = SAMPLES) {
  const length = Number(duration) || 0;
  if (length <= 0) return [0];
  const step = length / 3 / samples;
  return Array.from({ length: samples }, (_, index) => Math.round((length / 3 + step * (index + 0.5)) * 1000) / 1000);
}

/**
 * The candidate ({luma, color}) to keep: near-black and near-white ones are left out (unless all
 * are), then the one nearest the median luma and color of the rest; a flash or a color card is far
 * from it. The earlier one wins a tie. Null for none.
 */
export function pickRepresentative(candidates) {
  const measured = candidates.filter((entry) => Number.isFinite(entry.luma));
  if (!measured.length) return candidates[Math.floor((candidates.length - 1) / 2)] ?? null;
  const plain = measured.filter((entry) => entry.luma > DARK && entry.luma < LIGHT);
  const pool = plain.length ? plain : measured;
  const median = (values) => [...values].sort((a, b) => a - b)[Math.floor((values.length - 1) / 2)];
  const luma = median(pool.map((entry) => entry.luma));
  const color = median(pool.map((entry) => entry.color ?? 0));
  const away = (entry) => Math.abs(entry.luma - luma) + Math.abs((entry.color ?? 0) - color);
  return pool.reduce((best, entry) => (away(entry) < away(best) ? entry : best));
}

// The first frame's average luma and saturation in FFmpeg's signalstats print.
function frameStats(printed) {
  const value = (key) => Number(String(printed ?? "").match(new RegExp(`lavfi\\.signalstats\\.${key}=([0-9.]+)`))?.[1]);
  return { luma: value("YAVG"), color: value("SATAVG") };
}

// A PNG's width and height from its header, or null.
async function pngSize(file) {
  let handle;
  try {
    handle = await open(file, "r");
    const { buffer, bytesRead } = await handle.read(Buffer.alloc(24), 0, 24, 0);
    if (bytesRead < 24 || buffer.toString("latin1", 12, 16) !== "IHDR") return null;
    return { width: buffer.readUInt32BE(16), height: buffer.readUInt32BE(20) };
  } catch { return null; } finally { await handle?.close(); }
}

/**
 * The newest single look frame in `folder` (agent/out/<project>), or null. A look at several
 * moments side by side (a strip far wider than tall) is not one frame.
 */
export async function newestLookFrame(folder) {
  let names;
  try { names = (await readdir(folder)).filter((name) => LOOK_FRAME.test(name)); } catch { return null; }
  const found = [];
  for (const name of names) {
    const info = await stat(path.join(folder, name)).catch(() => null);
    if (info) found.push({ file: path.join(folder, name), time: info.mtimeMs });
  }
  for (const entry of found.sort((a, b) => b.time - a.time)) {
    const size = await pngSize(entry.file);
    if (!size || (size.width <= size.height * 2.5 && size.height <= size.width * 2.5)) return entry.file;
  }
  return null;
}

/**
 * The finished renders a project's call log names ({id, rev, path, duration, format}), from the
 * render calls' summaries: a project made in another data folder keeps its calls, not its jobs.
 */
export function loggedRenders(text) {
  const renders = [];
  for (const line of String(text ?? "").split("\n")) {
    if (!line.includes('"verb":"render"') || !line.includes(" done rev ")) continue;
    let call;
    try { call = JSON.parse(line); } catch { continue; }
    const summary = String(call.summary ?? "");
    const found = call.isError ? null : summary.match(LOGGED_RENDER);
    if (found) renders.push({ id: found[1], rev: Number(found[2]), duration: Number(summary.match(LOGGED_SECONDS)?.[1]) || null, path: found[3], format: found[4], status: "done" });
  }
  return renders;
}

/**
 * The poster maker. `agentDirectory` holds the look frames (out/<project>) and the saved render
 * jobs (render-jobs.json: the service lists jobs of earlier runs only once a render is asked for),
 * `renderJobs()` lists this run's jobs ({id, projectId, status, format, path, duration}),
 * `run(command, args)` runs FFmpeg.
 */
export function createPosters({ directory, agentDirectory, renderJobs, run = (command, args) => inBackground(() => runExportProcess(command, args)), maxBytes = POSTER_CACHE_BYTES }) {
  const making = new Map(); // key → promise of the file or null
  let chain = Promise.resolve();
  // The saved jobs, read once for each size and modified time of the file.
  let saved = { stamp: null, jobs: [] };

  async function savedJobs() {
    const file = path.join(agentDirectory, "render-jobs.json");
    const info = await stat(file).catch(() => null);
    if (!info) return [];
    const stamp = `${info.size}:${info.mtimeMs}`;
    if (saved.stamp !== stamp) {
      let jobs = [];
      try {
        jobs = (JSON.parse(await readFile(file, "utf8")).jobs ?? []).map((job) => ({ id: job.id, projectId: job.projectId, rev: job.rev, status: job.status, format: job.format,
          path: job.path ?? job.files?.[0]?.path ?? null, duration: job.duration }));
      } catch { /* a broken file has no jobs */ }
      saved = { stamp, jobs };
    }
    return saved.jobs;
  }

  // This run's jobs and the saved ones, oldest first (this run's answer wins for the same id).
  async function allJobs() {
    const live = await renderJobs();
    const ids = new Set(live.map((job) => job.id));
    return [...(await savedJobs()).filter((job) => !ids.has(job.id)), ...live];
  }

  // The renders each project's call log names, read once for each size and modified time of the
  // log, at most CALL_LOGS_KEPT projects (the one read longest ago goes first).
  const logged = new Map();
  async function loggedJobs(projectId) {
    const file = path.join(agentDirectory, "projects", `${encodeURIComponent(projectId)}.events.jsonl`);
    const info = await stat(file).catch(() => null);
    if (!info) return [];
    const stamp = `${info.size}:${info.mtimeMs}`;
    let entry = logged.get(projectId);
    if (entry?.stamp !== stamp) {
      entry = { stamp, jobs: loggedRenders(await readFile(file, "utf8").catch(() => "")).map((job) => ({ ...job, projectId })) };
    }
    logged.delete(projectId);
    logged.set(projectId, entry);
    while (logged.size > CALL_LOGS_KEPT) logged.delete(logged.keys().next().value);
    return entry.jobs;
  }

  const fileOf = (key) => path.join(directory, `${key}.jpg`);
  const frameArgs = (at, source, part) => ["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-threads", "1",
    ...(at != null ? ["-ss", String(Math.max(0, at))] : []), "-i", source, "-frames:v", "1", "-an",
    // signalstats prints the frame's brightness and color for the pick (on stdout).
    "-vf", `scale=${POSTER_WIDTH}:-2${at != null ? ",signalstats,metadata=mode=print:file=-" : ""}`, "-q:v", "5", part];

  // One picture from `source`, 320 px wide, as `key`: a still as it is; a video's frame picked
  // (pickRepresentative) among the ones at `times` seconds.
  async function make(key, source, times = null) {
    const target = fileOf(key);
    const kept = await stat(target).catch(() => null);
    if (kept) {
      // Used now: the trim deletes the ones used longest ago.
      const now = new Date();
      await utimes(target, now, now).catch(() => {});
      return target;
    }
    if (!source) return null;
    if (making.has(key)) return making.get(key);
    // One at a time: a screen of cards asks for several at once.
    const job = chain.then(async () => {
      await mkdir(directory, { recursive: true, mode: 0o700 });
      const candidates = [];
      const parts = [];
      try {
        for (const [index, at] of (times ?? [null]).entries()) {
          const part = `${target}.${process.pid}.${index}.part.jpg`;
          parts.push(part);
          const printed = await run(ffmpegCommand(), frameArgs(at, source, part)).catch(() => null);
          // A moment past the file's end writes no picture.
          if (printed !== null && await stat(part).catch(() => null)) candidates.push({ part, at, ...frameStats(printed) });
        }
        const chosen = pickRepresentative(candidates);
        if (!chosen) return null;
        await rename(chosen.part, target);
      } catch {
        return null;
      } finally {
        await Promise.all(parts.map((part) => rm(part, { force: true })));
      }
      await trimFlowCache(directory, { maxBytes, extension: ".jpg", keepMs: 0 }).catch(() => {});
      return target;
    });
    chain = job.catch(() => {});
    making.set(key, job);
    try { return await job; } finally { making.delete(key); }
  }

  // A video render's file and the moments its poster is picked from (its middle third).
  const renderSource = (job) => (job?.status === "done" && job.path && VIDEO.has(job.format) ? { file: job.path, times: middleTimes(job.duration) } : null);
  const newer = (a, b) => (Number(a.rev) || 0) - (Number(b.rev) || 0) || Number(String(a.id).slice(1)) - Number(String(b.id).slice(1));

  /** The poster of finished render `id` (R3), or null when it has no video file. */
  async function render(id) {
    if (!/^R\d{1,9}$/.test(String(id))) return null;
    const job = (await allJobs()).find((entry) => entry.id === id);
    const source = renderSource(job);
    if (!source || !(await stat(source.file).catch(() => null))) return null;
    return make(`render-${id}-mid`, source.file, source.times);
  }

  /**
   * The poster of `projectId` at `revision`: a frame of its finished render of the highest
   * revision (a saved job or one its call log names), else its newest look frame, else null.
   */
  async function project(projectId, revision) {
    const key = `project-${encodeURIComponent(projectId)}-r${Number(revision) || 0}-mid`;
    const kept = await make(key, null);
    if (kept) return kept;
    const jobs = [...(await allJobs()).filter((job) => job.projectId === projectId), ...(await loggedJobs(projectId))].filter((job) => renderSource(job));
    for (const job of jobs.sort(newer).reverse()) {
      const source = renderSource(job);
      if (await stat(source.file).catch(() => null)) return make(key, source.file, source.times);
    }
    const frame = await newestLookFrame(path.join(agentDirectory, "out", encodeURIComponent(projectId)));
    return frame ? make(key, frame) : null;
  }

  return { render, project };
}
