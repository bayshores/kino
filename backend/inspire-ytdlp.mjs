// YouTube and yt-dlp discovery, URL/id parsing, live frame helpers, and real tool wiring for Inspire.
import { spawn as nodeSpawn } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { open, readdir } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { endWithService } from "./child-exit.mjs";
import { readReplay } from "./measure/replay-graph.mjs";
import { BOT_CHECK, BOT_CHECK_PAUSE_MS, botCheckError } from "./process-slots.mjs";
import { lowerIfBackground } from "./render-activity.mjs";
import { MAX_SOUND_SECONDS, SHORT_SECONDS, doubtOf, dropNonEdits, rankResults, round } from "./inspire-vetting.mjs";

export { BOT_CHECK, BOT_CHECK_PAUSE_MS };

/** Results a search asks for, unless told otherwise, and the most it may ask for. */
export const SEARCH_COUNT = 8;
export const MAX_SEARCH_COUNT = 20;
/** The part of each video kino measures, and the tallest picture it downloads. */
export const MEASURE_SECONDS = 90;
export const MAX_HEIGHT = 360;
/** The longest query kept. */
export const MAX_QUERY_LENGTH = 120;
/** Live frames: width (px). */
export const LIVE_WIDTH = 320;
export const THUMB_HOST = "i.ytimg.com";

const VIDEO_ID = /^[A-Za-z0-9_-]{11}$/;
const FILE_ID = /^file:[0-9a-f]{16}$/i;
const watchUrl = (videoId) => `https://www.youtube.com/watch?v=${videoId}`;
const shortsUrl = (videoId) => `https://www.youtube.com/shorts/${videoId}`;

/** The id of a local video file, file:<16 hex>, hashed from its size and first/last MiB. */
export async function fileRefId(file) {
  const handle = await open(file, "r");
  try {
    const { size } = await handle.stat();
    const hash = createHash("sha256").update(String(size));
    const edge = Buffer.alloc(Math.min(size, 1 << 20));
    for (const at of size > edge.length * 2 ? [0, size - edge.length] : [0]) {
      const { bytesRead } = await handle.read(edge, 0, edge.length, at);
      hash.update(edge.subarray(0, bytesRead));
    }
    return `file:${hash.digest("hex").slice(0, 16)}`;
  } finally { await handle.close(); }
}

/** The yt-dlp kino runs: KINO_YTDLP, else Homebrew's, else the one on the PATH. */
export function ytDlpCommand(env = process.env, exists = existsSync) {
  if (env.KINO_YTDLP) return env.KINO_YTDLP;
  return ["/opt/homebrew/bin/yt-dlp", "/usr/local/bin/yt-dlp"].find((candidate) => exists(candidate)) ?? "yt-dlp";
}

const TOOL_FOLDERS = ["/opt/homebrew/bin", "/usr/local/bin", path.join(os.homedir(), ".deno/bin"), path.join(os.homedir(), ".bun/bin"), path.join(os.homedir(), ".local/bin")];
/** yt-dlp's JavaScript runtimes kino uses, in its order: deno, else node, else bun. */
export const JS_RUNTIMES = ["deno", "node", "bun"];

/** The PATH yt-dlp runs with: kino's own, then the usual install folders. */
export function toolPath(env = process.env) {
  return [...new Set([...(env.PATH ?? "").split(path.delimiter).filter(Boolean), ...TOOL_FOLDERS])].join(path.delimiter);
}

/** The JavaScript runtime yt-dlp needs to answer YouTube's challenge: {name, path}, or null. */
export function jsRuntime(env = process.env, exists = existsSync, ownNode = process.versions.electron ? null : process.execPath) {
  const wanted = env.KINO_YTDLP_JS;
  if (wanted) {
    const named = /^(deno|node|bun|quickjs):(.+)$/.exec(wanted);
    if (named) return { name: named[1], path: named[2] };
    return { name: JS_RUNTIMES.find((name) => path.basename(wanted).startsWith(name)) ?? "node", path: wanted };
  }
  const folders = toolPath(env).split(path.delimiter);
  for (const name of JS_RUNTIMES) {
    for (const folder of folders) {
      const candidate = path.join(folder, name);
      if (exists(candidate)) return { name, path: candidate };
    }
  }
  return ownNode ? { name: "node", path: ownNode } : null;
}

export const NO_JS_RUNTIME = "yt-dlp needs a JavaScript runtime (deno, node or bun) to download from YouTube, and kino found none. Install deno (brew install deno) or set KINO_YTDLP_JS to one.";
export const NO_YTDLP = "yt-dlp is not installed, so kino cannot search YouTube. Install it (brew install yt-dlp) or set KINO_YTDLP to its path.";
export const CLOSED_PLATFORM = "TikTok and Instagram need a faked browser or a login to read, which kino never does; paste a YouTube Shorts link instead, or search with kind:\"shorts\".";

/** A reference id ("yt:<11>" or "file:<16>") from an id or YouTube URL, or null. */
export function refId(text) {
  const value = String(text ?? "").trim();
  if (FILE_ID.test(value)) return value.toLowerCase();
  if (VIDEO_ID.test(value)) return `yt:${value}`;
  if (value.startsWith("yt:") && VIDEO_ID.test(value.slice(3))) return value;
  let url;
  try { url = new URL(value); } catch { return null; }
  if (!isYouTubeUrl(url.href)) return null;
  const id = (url.hostname === "youtu.be" ? url.pathname.slice(1)
    : url.pathname.startsWith("/shorts/") ? url.pathname.slice(8)
      : url.searchParams.get("v"))?.replace(/\/$/, "");
  return VIDEO_ID.test(id ?? "") ? `yt:${id}` : null;
}

/** True for an https link to youtube.com or youtu.be. */
export function isYouTubeUrl(text) {
  let url;
  try { url = new URL(String(text)); } catch { return false; }
  return url.protocol === "https:" && ["youtube.com", "www.youtube.com", "m.youtube.com", "youtu.be"].includes(url.hostname) && !url.username && !url.password;
}

/** True when the text holds a TikTok, Instagram or Douyin link. */
export function closedPlatform(text) {
  const value = String(text ?? "");
  const host = String.raw`(?:[\w-]+\.)*(?:tiktok\.com|instagram\.com|instagr\.am|douyin\.com)(?::\d+)?`;
  return new RegExp(String.raw`\bhttps?:\/\/${host}(?:[/?#]|\s|$)`, "i").test(value)
    || new RegExp(String.raw`(?:^|[\s(])${host}\/\S`, "i").test(value);
}

function isVertical(entry) {
  try { if (new URL(entry.url).pathname.startsWith("/shorts/")) return true; } catch { /* no link */ }
  if (entry.media_type === "short") return true;
  return Number(entry.height) > 0 && Number(entry.width) > 0 && Number(entry.height) > Number(entry.width);
}

function thumbnailUrl(entry, vertical = false) {
  if (vertical) return `https://${THUMB_HOST}/vi/${entry.id}/frame0.jpg`;
  const list = (Array.isArray(entry.thumbnails) ? entry.thumbnails : [])
    .filter((thumb) => { try { return new URL(thumb.url).hostname === THUMB_HOST; } catch { return false; } })
    .filter((thumb) => !thumb.width || thumb.width <= 720)
    .sort((a, b) => (b.width ?? 0) - (a.width ?? 0));
  return list[0]?.url ?? `https://${THUMB_HOST}/vi/${entry.id}/hqdefault.jpg`;
}

/** Parses newline-delimited JSON output from `yt-dlp --flat-playlist --dump-json`. */
export function parseSearchLines(text) {
  const results = [];
  const seen = new Set();
  for (const line of String(text ?? "").split("\n")) {
    if (!line.trim()) continue;
    let entry;
    try { entry = JSON.parse(line); } catch { continue; }
    if (!entry || !VIDEO_ID.test(String(entry.id ?? "")) || seen.has(entry.id)) continue;
    if (["is_live", "is_upcoming", "post_live"].includes(entry.live_status)) continue;
    const duration = Number(entry.duration);
    if (!Number.isFinite(duration) || duration <= 0) continue;
    if (entry.url && !isYouTubeUrl(entry.url)) continue;
    seen.add(entry.id);
    const vertical = isVertical(entry);
    const title = String(entry.title ?? "").slice(0, 200);
    const views = entry.view_count == null || !Number.isFinite(Number(entry.view_count)) ? undefined : Math.max(0, Math.round(Number(entry.view_count)));
    const verified = entry.channel_is_verified === true;
    const doubt = doubtOf({ title, description: String(entry.description ?? "").slice(0, 2000), views, verified, duration });
    const followers = Number(entry.channel_follower_count);
    results.push({
      id: `yt:${entry.id}`,
      videoId: entry.id,
      title,
      channel: String(entry.channel ?? entry.uploader ?? "").slice(0, 100),
      duration: Math.round(duration),
      url: vertical ? shortsUrl(entry.id) : watchUrl(entry.id),
      thumbnail: thumbnailUrl(entry, vertical),
      ...(vertical ? { vertical: true } : {}),
      ...(views !== undefined ? { views } : {}),
      ...(verified ? { verified: true } : {}),
      ...(entry.channel_follower_count != null && Number.isFinite(followers) ? { followers: Math.round(followers) } : {}),
      ...(doubt ? { doubt } : {}),
    });
  }
  return results;
}

const PRIVATE_ARGS = ["--ignore-config", "--no-cookies", "--no-cache-dir", "--no-warnings", "--no-color"];

function abortError() {
  const error = new Error("Cancelled.");
  error.name = "AbortError";
  return error;
}

/** Why yt-dlp can never play a video from here, or null. */
export function cannotPlayReason(line) {
  const text = String(line ?? "");
  if (/in your country|from your location|geo.?restrict/i.test(text)) return "region";
  if (/members[- ]only|channel's members|join this channel/i.test(text)) return "members only";
  if (/confirm your age|age.?restrict|inappropriate for some users/i.test(text)) return "age";
  if (/private video/i.test(text)) return "private";
  return null;
}

/** The agent's line for a found clip that cannot play. */
export function cannotPlayLine(code, reason, next) {
  return `${code} cannot play from here (${reason}). Dropped${next ? `; ${next} is next` : ""}.`;
}

const spawn = (...args) => endWithService(nodeSpawn(...args));

/** Runs yt-dlp; resolves with its standard output. Rejects with a plain reason. */
export function runYtDlp(args, { command = ytDlpCommand(), signal, timeoutMs = 60_000 } = {}) {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(abortError());
    const child = spawn(command, [...PRIVATE_ARGS, ...args], { shell: false, stdio: ["ignore", "pipe", "pipe"], env: { ...process.env, PATH: toolPath() } });
    lowerIfBackground(child);
    let stdout = "";
    let stderr = "";
    let timedOut = false;
    const timer = setTimeout(() => { timedOut = true; child.kill("SIGKILL"); }, timeoutMs);
    timer.unref?.();
    const onAbort = () => child.kill("SIGTERM");
    signal?.addEventListener("abort", onAbort, { once: true });
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk) => { stdout += chunk; if (stdout.length > 4_000_000) child.kill("SIGKILL"); });
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (chunk) => { stderr = `${stderr}${chunk}`.slice(-4000); });
    const finish = () => { clearTimeout(timer); signal?.removeEventListener("abort", onAbort); };
    child.once("error", (error) => {
      finish();
      reject(error.code === "ENOENT" ? Object.assign(new Error(NO_YTDLP), { code: "NO_YTDLP" }) : new Error(`yt-dlp could not start: ${error.message}`));
    });
    child.once("close", (code) => {
      finish();
      if (signal?.aborted) return reject(abortError());
      if (timedOut) return reject(new Error(`yt-dlp took longer than ${Math.round(timeoutMs / 1000)} s.`));
      if (code !== 0) {
        const line = stderr.split("\n").map((text) => text.trim()).filter(Boolean).find((text) => text.startsWith("ERROR")) ?? stderr.trim().split("\n").at(-1) ?? "";
        const unplayable = cannotPlayReason(line);
        if (unplayable) return reject(Object.assign(new Error(`yt-dlp cannot play this video from here (${unplayable}).`), { code: "UNPLAYABLE", reason: unplayable }));
        if (/sign in to confirm/i.test(line)) return reject(botCheckError());
        return reject(new Error(`yt-dlp failed: ${line.replace(/^ERROR:\s*/, "").slice(0, 200) || `exit code ${code}`}`));
      }
      resolve(stdout);
    });
  });
}

/** YouTube's search page with its Shorts filter on, for these words. */
export const shortsSearchUrl = (words) => `https://www.youtube.com/results?search_query=${encodeURIComponent(words)}&sp=EgIQCQ%3D%3D`;

/** Searches YouTube: up to `count` results, metadata only (nothing is downloaded). */
export async function searchYouTube(query, { count = SEARCH_COUNT, command, signal, shorts = false, vet = false, dropped, droppedItems, seconds } = {}) {
  const words = String(query ?? "").replace(/\s+/g, " ").trim().slice(0, MAX_QUERY_LENGTH);
  if (!words) throw new Error("A search needs words, such as walking tour edit.");
  const wanted = Math.max(1, Math.min(MAX_SEARCH_COUNT, Math.round(count) || SEARCH_COUNT));
  const asked = vet ? Math.min(MAX_SEARCH_COUNT, wanted * 2) : wanted;
  const split = (text) => (dropped ? dropNonEdits(parseSearchLines(text), { seconds }) : { kept: parseSearchLines(text), dropped: {}, items: [] });
  const parse = (found) => {
    Object.assign(dropped ?? {}, found.dropped);
    droppedItems?.push(...found.items);
    return found.kept;
  };
  const keep = (results) => (vet ? rankResults(results, wanted) : results.slice(0, wanted));
  if (!shorts) {
    const run = async (n) => split(await runYtDlp(["--flat-playlist", "--dump-json", `ytsearch${n}:${words}`], { command, signal }));
    let found = await run(asked);
    if (dropped && found.kept.length < wanted && found.items.length && asked < MAX_SEARCH_COUNT) found = await run(MAX_SEARCH_COUNT);
    return keep(parse(found));
  }
  const [grid, plain] = await Promise.allSettled([
    runYtDlp(["--flat-playlist", "--dump-json", "--playlist-end", String(asked), shortsSearchUrl(words)], { command, signal }),
    runYtDlp(["--flat-playlist", "--dump-json", `ytsearch${Math.min(MAX_SEARCH_COUNT, asked * 2)}:${words} shorts`], { command, signal }),
  ]);
  if (grid.status === "rejected" && plain.status === "rejected") throw grid.reason;
  const text = [grid, plain].map((answer) => (answer.status === "fulfilled" ? answer.value : "")).join("\n");
  const found = keep(parse(split(text)).filter((result) => result.vertical || result.duration <= SHORT_SECONDS));
  const failed = [grid, plain].find((answer) => answer.status === "rejected");
  if (!found.length && failed) throw failed.reason;
  return found;
}

/** YouTube's own mix for one video (songs like it): up to `count` results, metadata only. */
export async function mixYouTube(videoId, { count = MAX_SEARCH_COUNT, command, signal } = {}) {
  if (!VIDEO_ID.test(String(videoId ?? ""))) throw new Error(`"${videoId}" is not a YouTube video id.`);
  const wanted = Math.max(1, Math.min(50, Math.round(count) || MAX_SEARCH_COUNT));
  const text = await runYtDlp(["--flat-playlist", "--dump-json", "--playlist-end", String(wanted), `${watchUrl(videoId)}&list=RD${videoId}`], { command, signal });
  return parseSearchLines(text);
}

/** Parses one video's metadata from `yt-dlp --dump-json`. */
export function parseVideoInfo(text, videoId) {
  let entry;
  try { entry = JSON.parse(String(text ?? "").trim().split("\n").at(-1)); }
  catch { throw new Error(`yt-dlp did not describe yt:${videoId}.`); }
  const [result] = parseSearchLines(JSON.stringify({ ...entry, url: undefined }));
  if (result?.videoId !== videoId) throw new Error(`yt:${videoId} has no length yet (a live stream or premiere), so kino cannot measure it.`);
  const replay = readReplay(entry.heatmap);
  return replay ? { ...result, replay } : result;
}

/** Reads one video's metadata from its page (nothing is downloaded), as a search result. */
export async function lookupYouTube(videoId, { command, signal } = {}) {
  if (!VIDEO_ID.test(String(videoId ?? ""))) throw new Error(`"${videoId}" is not a YouTube video id.`);
  const text = await runYtDlp(["--no-playlist", "--skip-download", "--dump-json", "--ignore-no-formats-error", watchUrl(videoId)], { command, signal });
  return parseVideoInfo(text, videoId);
}

/** The yt-dlp arguments that download a sound effect's audio into `folder`. */
export function soundDownloadArgs(videoId, folder, { ffmpeg } = {}) {
  return [
    "--no-playlist", "--no-part", "--no-mtime", "--no-write-thumbnail", "--no-write-info-json",
    "-f", "ba[abr<=160]/ba/wa",
    "--download-sections", `*0-${MAX_SOUND_SECONDS}`,
    ...(ffmpeg ? ["--ffmpeg-location", ffmpeg] : []),
    "-o", path.join(folder, "sound.%(ext)s"),
    watchUrl(videoId),
  ];
}

/** The yt-dlp arguments that download the small copy kino measures into `folder`. */
export function downloadArgs(videoId, folder, { ffmpeg } = {}) {
  return [
    "--no-playlist", "--no-part", "--no-mtime", "--no-write-thumbnail", "--no-write-info-json",
    "-f", "b/bv*+ba/w", "-S", `res:${MAX_HEIGHT}`,
    "--download-sections", `*0-${MEASURE_SECONDS}`,
    ...(ffmpeg ? ["--ffmpeg-location", ffmpeg] : []),
    "--merge-output-format", "mp4",
    "-o", path.join(folder, "clip.%(ext)s"),
    watchUrl(videoId),
  ];
}

/** The flow arrows of a live frame as fractions of the picture per sample (1/12 s). */
export function liveFlow(flow, width, height) {
  if (!flow?.cols || !flow?.rows || !Array.isArray(flow.u) || !Array.isArray(flow.v) || !(width > 0 && height > 0)) return null;
  const count = flow.cols * flow.rows;
  if (flow.u.length < count || flow.v.length < count) return null;
  return { cols: flow.cols, rows: flow.rows, u: flow.u.slice(0, count).map((value) => round((Number(value) || 0) / width, 3)), v: flow.v.slice(0, count).map((value) => round((Number(value) || 0) / height, 3)) };
}

/** A live frame's BGRA bytes as a JPEG LIVE_WIDTH wide (createCanvas from @napi-rs/canvas). */
export function encodeLiveFrame({ bgra, width, height }, createCanvas) {
  const full = createCanvas(width, height);
  const image = full.getContext("2d").createImageData(width, height);
  for (let index = 0; index < image.data.length; index += 4) {
    image.data[index] = bgra[index + 2]; image.data[index + 1] = bgra[index + 1]; image.data[index + 2] = bgra[index]; image.data[index + 3] = 255;
  }
  full.getContext("2d").putImageData(image, 0, 0);
  const outWidth = Math.min(LIVE_WIDTH, width), outHeight = Math.max(2, Math.round((height * outWidth) / width));
  const small = createCanvas(outWidth, outHeight);
  small.getContext("2d").drawImage(full, 0, 0, outWidth, outHeight);
  return small.encodeSync("jpeg", 70);
}

/** The few fingerprint numbers the inspire screen shows on a reference. */
export function screenNumbers(fp) {
  if (!fp) return null;
  const counts = fp.text?.counts;
  const total = counts ? Object.values(counts).reduce((sum, value) => sum + value, 0) : 0;
  return {
    still: fp.motion?.stillShare ?? null,
    camera: fp.camera?.moving ?? null,
    text: fp.text?.share ?? null,
    lowercase: fp.text?.lowercase ?? null,
    words: total >= 3 ? Math.round((counts.words / total) * 100) / 100 : null,
    blurDips: fp.transitions?.blurDips?.length ?? null,
  };
}

/** The real tools behind createInspire: yt-dlp, FFmpeg's shot and beat finders, fetch, and Vision. */
export async function inspireTools({ command, heardLinesKept = 12 } = {}) {
  const [{ findShots }, { analyzeAudioFile, decodeMono, steadyBeat }, { probeMedia, ffmpegCommand }, { measureVideo }, { makeStrips }, { makeStills }, { createCanvas }, { runExportProcess }, { measureFileLevels }] = await Promise.all([
    import("./shot-detection.mjs"), import("./audio-analysis.mjs"), import("./media-probe.mjs"), import("./measure/measure.mjs"), import("./measure/strips.mjs"),
    import("./measure/stills.mjs"), import("@napi-rs/canvas"), import("./export-process.mjs"), import("./audio-levels.mjs"),
  ]);

  async function runDownload(folder, buildArgs, { timeoutMs, match, signal }) {
    const ffmpeg = ffmpegCommand();
    const runtime = jsRuntime();
    if (!runtime) throw Object.assign(new Error(NO_JS_RUNTIME), { code: "NO_JS_RUNTIME" });
    await runYtDlp(["--js-runtimes", `${runtime.name}:${runtime.path}`, ...buildArgs(ffmpeg.includes("/") ? ffmpeg : undefined)],
      { command: command ?? ytDlpCommand(), signal, timeoutMs });
    const files = (await readdir(folder)).filter(match);
    if (!files.length) throw new Error("yt-dlp downloaded nothing.");
    return path.join(folder, files[0]);
  }

  async function renderAudioPreview(file, target, { start, end, signal, channels, formatArgs = [] }) {
    await runExportProcess(ffmpegCommand(), [
      "-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-ss", String(start), "-t", String(Math.max(0.05, end - start)), "-i", file,
      "-map", "0:a:0", "-vn", "-sn", "-dn", "-ac", String(channels), "-map_metadata", "-1", "-c:a", "aac", "-b:a", "96k", ...formatArgs, "-movflags", "+faststart", target,
    ], signal);
  }

  return {
    search: (query, options) => searchYouTube(query, { ...options, command: command ?? ytDlpCommand() }),
    mix: (videoId, options) => mixYouTube(videoId, { ...options, command: command ?? ytDlpCommand() }),
    lookup: (videoId, options) => lookupYouTube(videoId, { ...options, command: command ?? ytDlpCommand() }),
    replay: async (videoId, options) => (await lookupYouTube(videoId, { ...options, command: command ?? ytDlpCommand() })).replay ?? null,
    download: (videoId, folder, { signal } = {}) => runDownload(
      folder,
      (ffmpeg) => downloadArgs(videoId, folder, { ffmpeg }),
      { timeoutMs: 180_000, match: (name) => name.startsWith("clip."), signal },
    ),
    downloadAudio(videoId, folder, { signal, whole = false } = {}) {
      if (!VIDEO_ID.test(String(videoId ?? ""))) throw new Error(`"${videoId}" is not a YouTube video id.`);
      return runDownload(
        folder,
        (ffmpeg) => [
          "--no-playlist", "--no-part", "--no-mtime",
          ...(whole ? ["-f", "ba", "-x", "--audio-format", "wav"] : ["-f", "wa/ba", "--download-sections", "*0-240"]),
          ...(ffmpeg ? ["--ffmpeg-location", ffmpeg] : []),
          "-o", path.join(folder, "song.%(ext)s"),
          watchUrl(videoId),
        ],
        { timeoutMs: whole ? 600_000 : 180_000, match: (name) => name.startsWith("song.") && (!whole || name.endsWith(".wav")), signal },
      );
    },
    downloadSound(videoId, folder, { signal } = {}) {
      if (!VIDEO_ID.test(String(videoId ?? ""))) throw new Error(`"${videoId}" is not a YouTube video id.`);
      return runDownload(
        folder,
        (ffmpeg) => soundDownloadArgs(videoId, folder, { ffmpeg }),
        { timeoutMs: 120_000, match: (name) => name.startsWith("sound."), signal },
      );
    },
    decodeSound: (file) => decodeMono(file),
    soundPreview: (file, target, { start, end, signal } = {}) => renderAudioPreview(file, target, { start, end, signal, channels: 1 }),
    songPreview: (file, target, { start, end, signal } = {}) => renderAudioPreview(file, target, { start, end, signal, channels: 2, formatArgs: ["-f", "mp4"] }),
    soundLoudness: async (file, { signal } = {}) => (await measureFileLevels(file, signal)).integratedLufs,
    findShots: (file, options) => findShots(file, options),
    fingerprint: (file, { seconds, cuts, signal, onFrame } = {}) => measureVideo(file, { seconds, cuts, signal, onFrame }),
    encodeFrame: (frame) => encodeLiveFrame(frame, createCanvas),
    strips: (file, moments, folder, options) => makeStrips(file, moments, folder, options),
    stills: (file, seconds, folder, options) => makeStills(file, seconds, folder, options),
    async heard(file, { seconds, bpm, signal, voice: listen = true } = {}) {
      const { songShape, songVoice, whisperModelReady } = await import("./song-shape.mjs");
      const { samples, sampleRate } = await decodeMono(file);
      const top = songShape(samples, sampleRate, { bpm }).sections.filter((part) => part.kind !== "intro" && part.kind !== "outro" && Number.isFinite(part.weight))
        .sort((a, b) => b.weight - a.weight || a.at - b.at)[0];
      let voice = null;
      let lines = [];
      const later = !listen && whisperModelReady();
      if (listen && whisperModelReady()) { try { ({ spans: voice, lines } = await songVoice(file, { seconds })); } catch { voice = null; } }
      const lufs = await measureFileLevels(file, signal).then((levels) => levels.integratedLufs, () => null);
      return {
        change: top ? { at: top.at, kind: top.kind } : null, voice, by: voice ? "whisper" : "none",
        ...(later ? { voiceLater: true } : {}),
        ...(lines.length ? { lines: lines.slice(0, heardLinesKept) } : {}),
        ...(Number.isFinite(lufs) ? { lufs } : {}),
      };
    },
    findBeats: async (file) => { const analysis = await analyzeAudioFile(file); return { ...analysis, steady: steadyBeat(analysis) }; },
    probe: (file, options) => probeMedia(file, options),
    async fetchThumb(url, { signal } = {}) {
      if (process.env.KINO_INSPIRE_THUMBS === "off") return null;
      const response = await fetch(url, { signal, redirect: "error", credentials: "omit", referrerPolicy: "no-referrer" });
      if (!response.ok) throw new Error(`thumbnail ${response.status}`);
      return Buffer.from(await response.arrayBuffer());
    },
  };
}
