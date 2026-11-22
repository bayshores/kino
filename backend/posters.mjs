// Small pictures of what kino already made, for the dashboard: a finished render's poster (the
// render's done card, frontend/dashboard/live.jsx) and a project card's poster (the projects
// screen, frontend/dashboard/screens.jsx). Nothing is rendered for them: a render's poster is one
// frame of its file; a project's is its newest finished render's, else the newest single frame an
// agent looked at (look mode "frame", agent/out/<project>/frame-*.png). Each is made once, a
// 320 px JPEG kept by its key (the render id, or the project and its revision) in
// <data>/cache/posters, one at a time, FFmpeg at low priority, under POSTER_CACHE_BYTES, the ones
// used longest ago deleted first. A card off screen asks for none (the page loads them lazily).
import { mkdir, readFile, readdir, rename, rm, stat, utimes } from "node:fs/promises";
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

/** The newest single look frame in `folder` (agent/out/<project>), or null. */
export async function newestLookFrame(folder) {
  let names;
  try { names = (await readdir(folder)).filter((name) => LOOK_FRAME.test(name)); } catch { return null; }
  let best = null;
  for (const name of names) {
    const info = await stat(path.join(folder, name)).catch(() => null);
    if (info && (!best || info.mtimeMs > best.time)) best = { file: path.join(folder, name), time: info.mtimeMs };
  }
  return best?.file ?? null;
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
        jobs = (JSON.parse(await readFile(file, "utf8")).jobs ?? []).map((job) => ({ id: job.id, projectId: job.projectId, status: job.status, format: job.format,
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

  const fileOf = (key) => path.join(directory, `${key}.jpg`);

  // One picture from `source` (a video at `at` seconds, or a still), 320 px wide, as `key`.
  async function make(key, source, at = null) {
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
      const part = `${target}.${process.pid}.part.jpg`;
      try {
        await run(ffmpegCommand(), ["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-threads", "1",
          ...(at != null ? ["-ss", String(Math.max(0, at))] : []), "-i", source, "-frames:v", "1", "-an",
          "-vf", `scale=${POSTER_WIDTH}:-2`, "-q:v", "5", part]);
        await rename(part, target);
      } catch {
        await rm(part, { force: true });
        return null;
      }
      await trimFlowCache(directory, { maxBytes, extension: ".jpg", keepMs: 0 }).catch(() => {});
      return target;
    });
    chain = job.catch(() => {});
    making.set(key, job);
    try { return await job; } finally { making.delete(key); }
  }

  // A video render's file and the moment its poster shows (a fifth in, past a fade from black).
  const renderSource = (job) => (job?.status === "done" && job.path && VIDEO.has(job.format) ? { file: job.path, at: Math.max(0, Math.min(2, (Number(job.duration) || 0) / 5)) } : null);

  /** The poster of finished render `id` (R3), or null when it has no video file. */
  async function render(id) {
    if (!/^R\d{1,9}$/.test(String(id))) return null;
    const job = (await allJobs()).find((entry) => entry.id === id);
    const source = renderSource(job);
    if (!source || !(await stat(source.file).catch(() => null))) return null;
    return make(`render-${id}`, source.file, source.at);
  }

  /** The poster of `projectId` at `revision`: its newest finished render's frame, else its newest look frame, else null. */
  async function project(projectId, revision) {
    const key = `project-${encodeURIComponent(projectId)}-r${Number(revision) || 0}`;
    const kept = await make(key, null);
    if (kept) return kept;
    const jobs = (await allJobs()).filter((job) => job.projectId === projectId && renderSource(job));
    for (const job of jobs.reverse()) {
      const source = renderSource(job);
      if (await stat(source.file).catch(() => null)) return make(key, source.file, source.at);
    }
    const frame = await newestLookFrame(path.join(agentDirectory, "out", encodeURIComponent(projectId)));
    return frame ? make(key, frame) : null;
  }

  return { render, project };
}
