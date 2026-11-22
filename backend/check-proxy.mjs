// Check and look proxies: a small copy of a video that check and look read their pictures from.
// A pixel check seeks a 1080p clip once a shot, and each seek decodes from the key frame before it
// (VP9 1080p: about 0.15 s a seek). The proxy is PROXY_WIDTH wide, H.264 with a key frame every
// KEY_INTERVAL frames, no sound, with the file's own frame times and color tags, so a seek decodes
// a few small frames. It is made once per file in the background (one at a time, low priority, once
// renders and calls pause: render-activity.mjs backgroundStep), after import or the first time check
// or look needs it; until it is ready they read the file. A render never reads it (export.mjs uses
// it only for check and look pictures that fit inside it).
// Kept in the data folder's cache/check-proxy, named by the file's path, size and modified time (a
// changed file gets a new proxy), within PROXY_CACHE_BYTES: the ones used longest ago go first
// (media-remap.mjs trimFlowCache).
import { mkdir, rename, rm, stat, utimes } from "node:fs/promises";
import { join } from "node:path";
import { createHash } from "node:crypto";
import { ffmpegCommand, ffprobeCommand } from "./media-probe.mjs";
import { runExportProcess as runProcess } from "./export-process.mjs";
import { backgroundStep } from "./render-activity.mjs";
import { trimFlowCache } from "./media-remap.mjs";

export const PROXY_WIDTH = 480;
const KEY_INTERVAL = 6;
// 70 s of 1080p footage makes 11 to 17 MB: 1 GB holds about 70 such clips.
export const PROXY_CACHE_BYTES = 1024 ** 3;
// Files whose proxy failed (HDR, 10-bit, a broken file), by name: at most this many remembered.
const REMEMBERED = 512;
// Bump when a proxy made from the same file would change.
const VERSION = 1;

const known = new Map();
let queue = Promise.resolve();
const queued = new Set();
// The server sets it to the data folder's cache/check-proxy (index.mjs); without one (a test that
// calls export.mjs directly) check and look always read the file.
let cacheFolder = null;

/** Sets the folder proxies are kept in; null turns proxies off. */
export function setProxyCacheDir(folder) {
  cacheFolder = folder;
}

export function proxyCacheDir() {
  return cacheFolder;
}

function remember(name, value) {
  known.delete(name);
  known.set(name, value);
  if (known.size > REMEMBERED) known.delete(known.keys().next().value);
}

async function proxyName(videoPath) {
  const info = await stat(videoPath);
  const hash = createHash("sha256").update(videoPath).digest("hex").slice(0, 16);
  return `${hash}-${info.size}-${Math.round(info.mtimeMs)}-v${VERSION}.mp4`;
}

/**
 * The proxy of `videoPath` when it is ready and a picture of `width` x `height` fits inside it, or
 * null (then the caller reads the file). A missing proxy is started in the background. `probe`
 * (probeMedia) gives the file's size; `decoderArgs` non-empty (WebM with alpha) never uses one.
 */
export async function checkProxy(videoPath, { probe, width, height, decoderArgs = [], cacheDir = proxyCacheDir() } = {}) {
  if (!cacheDir || decoderArgs.length || !(probe?.width > PROXY_WIDTH) || !(probe?.height > 0)) return null;
  const proxyHeight = 2 * Math.round((PROXY_WIDTH * probe.height) / probe.width / 2);
  if (width > PROXY_WIDTH || height > proxyHeight) return null;
  let name;
  try { name = await proxyName(videoPath); } catch { return null; }
  const path = join(cacheDir, name);
  if (known.get(name) === "failed") return null;
  // Looked for each time: the trim may have deleted it since.
  if (await stat(path).then(() => true, () => false)) {
    // Used now: the trim deletes the ones used longest ago.
    const now = new Date();
    await utimes(path, now, now).catch(() => {});
    return path;
  }
  startProxy(videoPath, { cacheDir });
  return null;
}

/** Starts making the proxy of `videoPath` in the background, once; resolves when it is made or failed. */
export function startProxy(videoPath, { cacheDir = proxyCacheDir() } = {}) {
  if (!cacheDir || queued.has(videoPath)) return queue;
  queued.add(videoPath);
  // Each waits until no render or call has run for a moment (at most a minute), as other
  // background work does.
  queue = queue.then(() => backgroundStep(() => makeProxy(videoPath, cacheDir))).catch(() => {}).finally(() => queued.delete(videoPath));
  return queue;
}

async function probeStream(videoPath) {
  const printed = await runProcess(ffprobeCommand(), ["-v", "error", "-select_streams", "v:0", "-show_entries",
    "stream=width,height,pix_fmt,time_base,color_space,color_transfer,color_primaries,color_range", "-of", "json", videoPath]);
  return JSON.parse(printed).streams?.[0] ?? null;
}

async function makeProxy(videoPath, cacheDir) {
  const name = await proxyName(videoPath);
  const path = join(cacheDir, name);
  if (await stat(path).then(() => true, () => false)) return;
  const stream = await probeStream(videoPath);
  // 8-bit SDR pictures only: the proxy keeps their chroma and colors as tagged.
  const sdr = (value) => !value || ["bt709", "bt470bg", "smpte170m", "unknown", "unspecified"].includes(value);
  if (!stream || !(stream.width > PROXY_WIDTH) || !["yuv420p", "yuvj420p", "yuv422p", "yuv444p"].includes(stream.pix_fmt)
    || !sdr(stream.color_transfer) || !sdr(stream.color_primaries)) { remember(name, "failed"); return; }
  const timescale = /^1\/(\d+)$/.exec(stream.time_base ?? "")?.[1];
  const tag = (flag, value) => value && value !== "unknown" ? [flag, value] : [];
  await mkdir(cacheDir, { recursive: true, mode: 0o700 });
  const part = `${path}.part`;
  try {
    // One thread each for the decode, the scale and the encode: with 2 each (render-activity.mjs
    // BACKGROUND_THREADS) a 70 s clip took 2 s at 3.6 cores; x264 alone would take every core.
    const threads = "1";
    await runProcess(ffmpegCommand(), ["-hide_banner", "-loglevel", "error", "-nostdin", "-y",
      "-threads", threads, "-filter_threads", threads, "-i", videoPath, "-threads", threads,
      "-map", "0:v:0", "-an", "-sn", "-dn",
      // The same scaler flags as the pictures check draws (media-probe.mjs pictureScale).
      "-vf", `scale=${PROXY_WIDTH}:-2:flags=bicubic+accurate_rnd+full_chroma_int`,
      "-c:v", "libx264", "-preset", "veryfast", "-crf", "14", "-g", String(KEY_INTERVAL), "-keyint_min", String(KEY_INTERVAL),
      "-sc_threshold", "0", "-bf", "0", "-pix_fmt", stream.pix_fmt,
      ...tag("-colorspace", stream.color_space), ...tag("-color_primaries", stream.color_primaries),
      ...tag("-color_trc", stream.color_transfer), ...tag("-color_range", stream.color_range),
      // Each frame keeps the file's own time, so a seek lands on the same frame.
      "-fps_mode", "passthrough", ...(timescale ? ["-video_track_timescale", timescale] : []),
      "-f", "mp4", part]);
    await rename(part, path);
  } catch {
    await rm(part, { force: true });
    remember(name, "failed");
    return;
  }
  // A proxy read in the last 10 minutes stays (a check may still read it).
  await trimFlowCache(cacheDir, { maxBytes: PROXY_CACHE_BYTES, extension: ".mp4", keepMs: 10 * 60 * 1000 }).catch(() => {});
}
