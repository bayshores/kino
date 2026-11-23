// Footage motion blur and in-between frames made once per clip (mediaMotionBlur, and
// mediaInterpolation "flow"; engine/mediaTime.js). The kino-frames helper (frames/kino-frames.swift)
// runs Apple's VideoToolbox frame processor: motion blur from the footage's own motion vectors,
// and new frames between two file frames. FFmpeg decodes the file into it and writes what it
// gives back as a proxy video (every frame a key frame), kept in the flow cache folder under a
// name made from the file's size and modified time and the settings, within the flow cache's
// byte limit (media-remap.mjs trimFlowCache). An export reads its frames from the proxy as from
// a flow proxy; the live preview never makes one (it shows the clip without blur).
//
// Without the helper (not a Mac, macOS before 15.4, or a Mac without the frame processor), motion
// blur is a blend of each frame with its neighbors (FFmpeg tmix), and in-between frames are
// FFmpeg's motion interpolation (media-remap.mjs flowProxy).
import { spawn, spawnSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { chmod, lstat, mkdir, readFile, rename, rm, stat, utimes } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { ffmpegCommand, videoGridArgs } from "./media-probe.mjs";
import { runExportProcess as runProcess } from "./export-process.mjs";
import { launchPath } from "./launch-files.mjs";

const ROOT = path.resolve(path.dirname(new URL(import.meta.url).pathname), "..");
// The source as the server started with it (launch-files.mjs), so a build after a pull still
// speaks this server's protocol.
const source = () => launchPath("backend/frames/kino-frames.swift");
const HELPER_OFF = "none";
// Bump when a proxy made from the same input would change.
export const FRAMES_FORMAT = 1;

/**
 * The kino-frames helper, or null. KINO_FRAMES_HELPER names one ("none" turns it off); then the
 * Mac app's bundled one; then one built by npm run desktop:tools; then, on a Mac with the Swift
 * compiler, one built once from the source into the temporary folder (named by its hash).
 */
export async function framesHelperPath() {
  if (process.env.KINO_FRAMES_HELPER === HELPER_OFF) return null;
  const candidates = [
    process.env.KINO_FRAMES_HELPER,
    process.resourcesPath && path.join(process.resourcesPath, "bin", "kino-frames"),
    path.join(ROOT, ".local", "macos-tools", "dist", "bin", "kino-frames"),
  ];
  const found = candidates.find((candidate) => candidate && existsSync(candidate));
  if (found || process.platform !== "darwin" || !existsSync(source())) return found ?? null;
  return buildFromSource();
}

let building = null;
function buildFromSource() {
  building ??= (async () => {
    if (spawnSync("xcrun", ["--find", "swiftc"], { stdio: "ignore" }).status !== 0) return null;
    const hash = createHash("sha256").update(await readFile(source())).digest("hex").slice(0, 16);
    const folder = path.join(os.tmpdir(), `kino-frames-helper-${hash}`);
    const binary = path.join(folder, "kino-frames");
    if (existsSync(binary)) return binary;
    await mkdir(folder, { recursive: true });
    const partial = `${binary}.${process.pid}`;
    const target = `${process.arch === "arm64" ? "arm64" : "x86_64"}-apple-macos13.0`;
    const made = spawnSync("xcrun", ["swiftc", "-O", "-target", target, source(), "-o", partial], { stdio: "ignore" });
    if (made.status !== 0) return null;
    await chmod(partial, 0o755);
    await rename(partial, binary);
    return binary;
  })();
  return building;
}

const abilityCache = new Map();
/** What this Mac's frame processor can do: {blur, inbetween} (booleans) and {helper} when it ran. */
export async function framesAbilities() {
  const helper = await framesHelperPath();
  if (!helper) return { blur: false, inbetween: false };
  if (!abilityCache.has(helper)) {
    abilityCache.set(helper, new Promise((resolve) => {
      const child = spawn(helper, ["--abilities"], { stdio: ["ignore", "pipe", "ignore"] });
      let text = "";
      child.stdout.setEncoding("utf8").on("data", (chunk) => { text += chunk; });
      child.once("error", () => resolve({}));
      child.once("close", (code) => { try { resolve(code === 0 ? JSON.parse(text) : {}); } catch { resolve({}); } });
    }));
  }
  const info = await abilityCache.get(helper);
  return { blur: info.blur === true, inbetween: info.inbetween === true, helper };
}

/**
 * The cache name of a proxy: the file's size and modified time (a changed file gets a new name)
 * and every setting that changes the pictures.
 */
export function framesKey({ size, mtimeMs, first, last, fileFps, factor, strengths, width, height, engine }) {
  return createHash("sha256").update(JSON.stringify([FRAMES_FORMAT, engine, size, Math.round(mtimeMs), first, last, fileFps, factor, strengths, width, height])).digest("hex");
}

// The blend FFmpeg uses for motion blur without the helper: a frame with its two neighbors,
// weighted by the strongest blur asked for (strength 100 weighs them as much as the frame).
function blendFilter(strengths) {
  const strongest = Math.max(0, ...strengths);
  const side = Math.max(1, Math.round(strongest / 10));
  return `tmix=frames=3:weights='${side} 10 ${side}'`;
}

/**
 * The proxy for file frames `first` … `last` sized width × height (even numbers): each frame with
 * motion blur of strengths[i] (0 to 100, one a file frame; 0 none) and `factor` frames per file
 * frame (factor - 1 new ones between each two). Frame j of the proxy shows the file at
 * first / fileFps + j / (fileFps × factor) seconds. Written to a temporary name and renamed when
 * finished. Returns {path, built, seconds, engine: "videotoolbox" | "ffmpeg"}.
 */
export async function framesProxy(videoPath, { first, last, fileFps, factor = 1, strengths = [], width, height, signal, cacheDir }) {
  const abilities = await framesAbilities();
  const blurs = strengths.some((value) => value > 0);
  const native = (!blurs || abilities.blur) && (factor === 1 || abilities.inbetween) && Boolean(abilities.helper);
  const engine = native ? "videotoolbox" : "ffmpeg";
  const info = await stat(videoPath);
  const key = framesKey({ size: info.size, mtimeMs: info.mtimeMs, first, last, fileFps, factor, strengths, width, height, engine });
  const file = path.join(cacheDir, `${key}.mkv`);
  try {
    await lstat(file);
    const now = new Date();
    await utimes(file, now, now).catch(() => {});
    return { path: file, built: false, seconds: 0, engine };
  } catch {}
  await mkdir(cacheDir, { recursive: true, mode: 0o700 });
  const partial = path.join(cacheDir, `${key}.${randomUUID()}.part.mkv`);
  const started = performance.now();
  const count = last - first + 1;
  const encodeArgs = ["-an", "-sn", "-dn", "-c:v", "mjpeg", "-q:v", "2", "-pix_fmt", "yuvj444p", "-f", "matroska"];
  try {
    if (native) await nativeProxy(videoPath, abilities.helper, { first, count, fileFps, factor, strengths, width, height, partial, encodeArgs, signal });
    else {
      // FFmpeg alone: blur by blending neighbors; in-betweens are not made here (flow's minterpolate does those).
      await runProcess(ffmpegCommand(), videoGridArgs({
        input: videoPath, output: partial, firstTime: first / fileFps, fps: fileFps, count,
        filters: [`scale=${width}:${height}`, ...(blurs ? [blendFilter(strengths)] : [])],
        outputArgs: encodeArgs,
      }), signal);
    }
    await rename(partial, file);
  } catch (error) {
    await rm(partial, { force: true });
    throw error;
  }
  return { path: file, built: true, seconds: (performance.now() - started) / 1000, engine };
}

// FFmpeg decodes BGRA pictures into the helper, and a second FFmpeg writes what it gives back.
// All three run at low priority (background work, AGENTS.md).
function nativeProxy(videoPath, helper, { first, count, fileFps, factor, strengths, width, height, partial, encodeArgs, signal }) {
  const ffmpeg = ffmpegCommand();
  const decodeArgs = videoGridArgs({
    input: videoPath, output: "pipe:1", firstTime: first / fileFps, fps: fileFps, count,
    filters: [`scale=${width}:${height}`],
    outputArgs: ["-an", "-sn", "-dn", "-pix_fmt", "bgra", "-f", "rawvideo"],
  });
  const helperArgs = ["--width", String(width), "--height", String(height), "--count", String(count), "--factor", String(factor),
    ...(strengths.some((value) => value > 0) ? ["--strengths", strengths.join(",")] : [])];
  const encode = ["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-f", "rawvideo", "-pix_fmt", "bgra", "-s", `${width}x${height}`,
    "-r", String(fileFps * factor), "-i", "pipe:0", ...encodeArgs, partial];
  return new Promise((resolve, reject) => {
    const children = [
      spawn(ffmpeg, decodeArgs, { stdio: ["ignore", "pipe", "pipe"] }),
      spawn(helper, helperArgs, { stdio: ["pipe", "pipe", "pipe"] }),
      spawn(ffmpeg, encode, { stdio: ["pipe", "ignore", "pipe"] }),
    ];
    const [decoder, frames, encoder] = children;
    for (const child of children) try { os.setPriority(child.pid, 10); } catch {}
    decoder.stdout.pipe(frames.stdin);
    frames.stdout.pipe(encoder.stdin);
    const errors = children.map(() => "");
    children.forEach((child, index) => child.stderr.setEncoding("utf8").on("data", (chunk) => { errors[index] = (errors[index] + chunk).slice(-2000); }));
    // A pipe closed early (one process stopped) is reported by that process's exit code.
    frames.stdin.on("error", () => {});
    encoder.stdin.on("error", () => {});
    let left = children.length;
    let failed = null;
    const stop = () => { for (const child of children) child.kill("SIGKILL"); };
    const onAbort = () => { failed ??= new Error("The export was stopped."); stop(); };
    signal?.addEventListener("abort", onAbort, { once: true });
    children.forEach((child, index) => {
      child.once("error", (error) => { failed ??= error; stop(); });
      child.once("close", (code) => {
        if (code !== 0 && !failed) { failed = new Error(`${["FFmpeg (decode)", "kino-frames", "FFmpeg (encode)"][index]} stopped: ${errors[index].trim() || `exit ${code}`}`); stop(); }
        if (--left === 0) {
          signal?.removeEventListener("abort", onAbort);
          failed ? reject(failed) : resolve();
        }
      });
    });
  });
}
