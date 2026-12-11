// Writes cutout outputs (transparent subject WebM, H.264 matte MP4, silhouette WebM, or still PNG)
// from a cached matte built by backend/cutout/cutout.mjs.
import { spawn as nodeSpawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { endWithService } from "../child-exit.mjs";
import { ffmpegCommand, parseFrameRate } from "../media-probe.mjs";
import { createEdgeRefiner, createPlateBuilder } from "./edges.mjs";
import { DEFAULT_OPEN_EDGES, DRAWN_HELD, crispenMatte, extendOpenEdges, fadeOpenEdges, finishMatte, heldShare, refineEdges } from "./matte.mjs";

const spawn = (...args) => endWithService(nodeSpawn(...args));
const FILE_OUTPUTS = Object.freeze(["subject", "matte", "silhouette"]);

// A matte this much smaller than the last good one is a frame where Vision lost the subject.
const LOST_SHARE = 0.35;
// How many lost frames wait for the next good one (each is a full frame in memory).
const HOLD = 12;

/** "#ff8800" or "#f80" -> "0xff8800" for FFmpeg's color source; RGB bytes for stills. */
function colorParts(color) {
  const match = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(String(color ?? ""));
  if (!match) throw new RangeError('color must be a hex colour such as "#ffffff".');
  const hex = match[1].length === 3 ? [...match[1]].map((c) => c + c).join("") : match[1];
  return { ffmpeg: `0x${hex.toLowerCase()}`, rgb: [0, 2, 4].map((at) => parseInt(hex.slice(at, at + 2), 16)) };
}

/** Bilinear scaling of a one-byte-a-pixel matte (pixel centers line up, as in FFmpeg and browsers). */
export function scaleMatte(matte, width, height, toWidth, toHeight) {
  if (width === toWidth && height === toHeight) return matte;
  const out = new Uint8Array(toWidth * toHeight);
  const sx = width / toWidth, sy = height / toHeight;
  for (let y = 0; y < toHeight; y += 1) {
    const fy = Math.max(0, Math.min(height - 1, (y + 0.5) * sy - 0.5));
    const y0 = Math.floor(fy), y1 = Math.min(height - 1, y0 + 1), wy = fy - y0;
    for (let x = 0; x < toWidth; x += 1) {
      const fx = Math.max(0, Math.min(width - 1, (x + 0.5) * sx - 0.5));
      const x0 = Math.floor(fx), x1 = Math.min(width - 1, x0 + 1), wx = fx - x0;
      const top = matte[y0 * width + x0] * (1 - wx) + matte[y0 * width + x1] * wx;
      const bottom = matte[y1 * width + x0] * (1 - wx) + matte[y1 * width + x1] * wx;
      out[y * toWidth + x] = Math.round(top * (1 - wy) + bottom * wy);
    }
  }
  return out;
}

/**
 * The FFmpeg arguments that encode the output kind from filter output [out]. A key frame every
 * second (`keyEvery` frames): the dashboard seeks the clip and its cut-out separately to keep them
 * in step, and a seek decodes from the key frame before it (VP9 makes one in 128 frames or more).
 */
function encoderArgs(output, colour, keyEvery) {
  const tags = Object.entries(colour ?? {}).flat();
  const keys = ["-g", String(keyEvery), "-keyint_min", String(keyEvery)];
  if (output === "matte")
    return ["-c:v", "libx264", "-preset", "veryfast", "-crf", "14", ...keys, "-pix_fmt", "yuv420p", "-movflags", "+faststart", "-f", "mp4"];
  // VP9 keeps transparency in WebM (alpha_mode 1); browsers, Electron and kino's export read it.
  return ["-c:v", "libvpx-vp9", "-pix_fmt", "yuva420p", "-crf", "18", "-b:v", "0", "-deadline", "realtime", "-cpu-used", "8",
    "-row-mt", "1", "-auto-alt-ref", "0", ...keys, ...(output === "subject" ? tags : []), "-f", "webm"];
}

/**
 * The filter that puts a cut-out's frames at the times its file shows them: `frames` copies of the
 * first picture from 0 s, then picture k at exactly lead + k / rate. Returns
 * { pad, frames, encoder }.
 */
export function leadPad(lead, rate) {
  const fps = parseFrameRate(rate);
  if (!(lead > 0.0005) || !(fps > 0)) return { pad: "", frames: 0, encoder: [] };
  const frames = Math.max(1, Math.ceil(lead * fps - 0.001));
  const at = Math.round(lead * 1e6) / 1e6;
  return { pad: `,tpad=start=${frames}:start_mode=clone,settb=1/1000,setpts=round(if(lt(N\\,${frames})\\,N/(${rate})\\,${at}+(N-${frames})/(${rate}))/TB)`,
    frames, encoder: ["-enc_time_base:v", "1:1000"] };
}

/**
 * The border treatment in the file's pixels: "fade" (the default) is DEFAULT_OPEN_EDGES of the
 * short side, "keep" or 0 none, a number that many pixels; "extend" is the same width as a negative
 * number: the subject is carried out to the border over it (matte.mjs extendOpenEdges).
 */
export function openEdgePixels(openEdges = "fade", { width, height }) {
  if (openEdges === "keep" || openEdges === false) return 0;
  if (typeof openEdges === "number") return Math.max(0, openEdges);
  const pixels = Math.round(DEFAULT_OPEN_EDGES * Math.min(width, height));
  return openEdges === "extend" ? -pixels : pixels;
}

async function runChildren(children, signal, { track, killAll }) {
  const onAbort = () => killAll(children);
  signal?.addEventListener("abort", onAbort, { once: true });
  try {
    await Promise.all(children.map((child) => track(child, "FFmpeg", signal)));
  } catch (error) {
    killAll(children);
    throw error;
  } finally {
    signal?.removeEventListener("abort", onAbort);
  }
}

/**
 * Runs `children` (already spawned) and reads two raw frame streams in step: frame n of `a`
 * (`aSize` bytes) and frame n of `b` go to onPair(aFrame, bFrame, n), which may return false to
 * hold both streams until `resume` is called. Resolves when all exit.
 */
async function pairFrames({ a, aSize, b, bSize, children, signal, onPair }, runtime) {
  const queues = [[], []];
  const ended = [false, false];
  let index = 0;
  let held = false;
  const resume = () => { held = false; drain(); };
  const drain = () => {
    while (!held && queues[0].length && queues[1].length) {
      if (onPair(queues[0].shift(), queues[1].shift(), index++, resume) === false) held = true;
    }
    // Neither side runs far ahead of the other; once one side has ended, frames the other has
    // beyond it have no partner and are let go, so its program can finish.
    const over = ended.some((done, side) => done && !queues[side].length);
    if (over) { queues[0].length = 0; queues[1].length = 0; }
    for (const [side, stream] of [[0, a.stdout], [1, b.stdout]]) {
      if (!over && (held || queues[side].length > 4)) stream.pause(); else stream.resume();
    }
  };
  a.stdout.once("end", () => { ended[0] = true; drain(); });
  b.stdout.once("end", () => { ended[1] = true; drain(); });
  a.stdout.on("data", runtime.frameCollector(aSize, (frame) => { queues[0].push(frame); drain(); }));
  b.stdout.on("data", runtime.frameCollector(bSize, (frame) => { queues[1].push(frame); drain(); }));
  for (const stream of [a.stdout, b.stdout]) stream.on("error", () => {});
  await runChildren(children, signal, runtime);
  return index;
}

// Whether a clip is drawn footage: its first 48 frames, as decoded, at 96x54 gray, hold drawings
// between moves (matte.mjs heldShare). A failed read counts as not drawn, so the edge stays soft.
async function looksDrawn(source, signal) {
  const size = 96 * 54;
  const child = spawn(ffmpegCommand(), ["-hide_banner", "-nostdin", "-v", "error", "-i", source, "-map", "0:V:0", "-an", "-sn", "-dn", "-frames:v", "48",
    "-vf", "scale=96:54:flags=area", "-f", "rawvideo", "-pix_fmt", "gray", "pipe:1"], { stdio: ["ignore", "pipe", "ignore"], signal });
  const parts = [];
  child.stdout.on("data", (part) => parts.push(part));
  const ok = await new Promise((resolve) => { child.on("error", () => resolve(false)); child.on("close", (code) => resolve(code === 0)); });
  return ok && heldShare(Buffer.concat(parts), size) >= DRAWN_HELD;
}

/** Writes matte or silhouette video output from a cached video matte to `target`. */
async function writeVideoOutput({ source, folder, info, output, grow = 0, feather = 0, openEdges = 0, edge, color, invert, target, signal, onFraction }, runtime) {
  if (output === "subject") return writeSubjectVideo({ source, folder, info, grow, feather, openEdges, edge, target, signal, onFraction }, runtime);
  const { width, height, rate, lead } = info.source;
  const scale = info.width / width;
  const growBy = grow * scale, featherBy = feather * scale, openBy = openEdges * scale;
  const finishing = growBy !== 0 || featherBy !== 0 || openBy !== 0;
  const matteFile = join(folder, info.file);
  // H.264 needs an even size; the matte is stretched by at most one pixel to get one.
  const outWidth = output === "matte" ? width + (width % 2) : width, outHeight = output === "matte" ? height + (height % 2) : height;
  const frameTimes = `setpts=N/(${rate})/TB`;
  const matteChain = `${frameTimes},format=gray,scale=${outWidth}:${outHeight}:flags=bicubic${invert ? ",negate" : ""}`;
  const { pad, frames: leadFrames, encoder: leadTimes } = leadPad(lead, rate);
  // Exactly one output frame for each matte frame: alphamerge would otherwise repeat the last one.
  const total = info.frames + leadFrames;
  const inputs = finishing ? ["-f", "rawvideo", "-pix_fmt", "gray", "-s", `${info.width}x${info.height}`, "-r", rate, "-i", "pipe:0"] : ["-i", matteFile];
  const graph = [`[0:v]${matteChain}[matte]`];
  if (output === "matte") graph.push(`[matte]format=yuv420p${pad}[out]`);
  else {
    graph.push(`color=c=${colorParts(color).ffmpeg}:s=${width}x${height}:r=${rate}[paint]`);
    graph.push(`[paint][matte]alphamerge,format=yuva420p${pad}[out]`);
  }
  const encode = spawn(ffmpegCommand(), ["-hide_banner", "-nostdin", "-v", "error", "-y", ...inputs, "-filter_complex", graph.join(";"),
    "-map", "[out]", "-an", "-sn", "-fps_mode", "passthrough", ...leadTimes, "-frames:v", String(total), ...encoderArgs(output, info.source.colour, Math.max(1, Math.round(parseFrameRate(rate)))), target],
  { stdio: [finishing ? "pipe" : "ignore", "ignore", "pipe"] });
  const children = [encode];
  if (finishing) {
    const decode = spawn(ffmpegCommand(), ["-hide_banner", "-nostdin", "-v", "error", "-i", matteFile, "-f", "rawvideo", "-pix_fmt", "gray", "pipe:1"],
      { stdio: ["ignore", "pipe", "pipe"] });
    children.push(decode);
    encode.stdin.on("error", () => {});
    decode.stdout.on("error", () => {});
    let done = 0;
    const collect = runtime.frameCollector(info.width * info.height, (matte) => {
      const finished = finishMatte(matte, info.width, info.height, { grow: growBy, feather: featherBy, openEdges: openBy });
      done += 1;
      onFraction?.(Math.min(1, done / info.frames));
      if (!encode.stdin.write(finished)) {
        decode.stdout.pause();
        encode.stdin.once("drain", () => decode.stdout.resume());
      }
    });
    decode.stdout.on("data", collect);
    decode.stdout.once("end", () => encode.stdin.end());
  }
  await runChildren(children, signal, runtime);
  onFraction?.(1);
  return output === "matte" ? { extension: "mp4", mime: "video/mp4" } : { extension: "webm", mime: "video/webm" };
}

/**
 * The subject on a transparent background (VP9 WebM): picture and matte are read frame by frame,
 * the matte grown or feathered and scaled to the picture, and the edge cleaned (edges.mjs).
 */
async function writeSubjectVideo({ source, folder, info, grow = 0, feather = 0, openEdges = 0, edge = "soft", target, signal, onFraction }, runtime) {
  const { width, height, rate, lead } = info.source;
  const scale = info.width / width;
  const growBy = grow * scale;
  const matteFile = join(folder, info.file);
  const frameTimes = `setpts=N/(${rate})/TB`;
  const picture = (extra) => spawn(ffmpegCommand(), ["-hide_banner", "-nostdin", "-v", "error", "-i", source, "-map", "0:V:0", "-an", "-sn", "-dn",
    "-vf", `fps=fps=${rate}:round=near,${frameTimes}${extra}`, "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "yuv444p", "pipe:1"], { stdio: ["ignore", "pipe", "pipe"] });
  const matte = (extra) => spawn(ffmpegCommand(), ["-hide_banner", "-nostdin", "-v", "error", "-i", matteFile,
    "-vf", `${frameTimes}${extra}`, "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "gray", "pipe:1"], { stdio: ["ignore", "pipe", "pipe"] });
  // 1. The empty background of a still shot, from up to 24 frames spread over the clip, small.
  const plateWidth = Math.min(width, 384), plateHeight = Math.max(2, Math.round((height * plateWidth) / width));
  const every = Math.max(1, Math.floor(info.frames / 24));
  const pick = `,select='not(mod(n\\,${every}))',scale=${plateWidth}:${plateHeight}:flags=area`;
  const builder = createPlateBuilder({ width: plateWidth, height: plateHeight });
  const smallPicture = picture(pick), smallMatte = matte(pick);
  await pairFrames({ a: smallPicture, aSize: plateWidth * plateHeight * 3, b: smallMatte, bSize: plateWidth * plateHeight,
    children: [smallPicture, smallMatte], signal, onPair: (yuv, mask) => { builder.add(yuv, mask); } }, runtime);
  const plate = builder.finish();
  // 2. Every frame, cleaned, into the encoder.
  const { pad, frames: leadFrames, encoder: leadTimes } = leadPad(lead, rate);
  const total = info.frames + leadFrames;
  const encode = spawn(ffmpegCommand(), ["-hide_banner", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "yuva444p", "-s", `${width}x${height}`, "-r", rate, "-i", "pipe:0",
    "-filter_complex", `[0:v]format=yuva420p${pad}[out]`, "-map", "[out]", "-an", "-sn", "-fps_mode", "passthrough", ...leadTimes, "-frames:v", String(total),
    ...encoderArgs("subject", info.source.colour, Math.max(1, Math.round(parseFrameRate(rate)))), target], { stdio: ["pipe", "ignore", "pipe"] });
  encode.stdin.on("error", () => {});
  const refiner = createEdgeRefiner({ width, height, plate: plate.steady ? plate : null });
  const pixels = width * height;
  const full = picture(""), mattes = matte("");
  const area = (mask) => { let sum = 0; for (let i = 0; i < mask.length; i += 1) sum += mask[i]; return sum / 255; };
  let last = null;
  const waiting = [];
  let done = 0;
  let ok = true;
  const smooth = info.clean?.refine > 0 && plate.steady
    ? (yuv, mask) => refineEdges(mask, yuv.subarray(0, pixels), width, height, { radius: info.clean.refine / scale }) : (yuv, mask) => mask;
  const crisp = edge === "crisp" || edge === "auto" && await looksDrawn(source, signal);
  const finish = (mask) => {
    const sharp = crisp ? crispenMatte(mask) : mask;
    const soft = feather > 0 ? finishMatte(sharp, width, height, { feather }) : sharp;
    if (openEdges < 0) return extendOpenEdges(soft, width, height, -openEdges);
    return openEdges > 0 ? fadeOpenEdges(soft, width, height, openEdges, Math.max(0, grow) + feather) : soft;
  };
  const write = (yuv, raw) => {
    const mask = finish(smooth(yuv, raw));
    const out = Buffer.allocUnsafe(pixels * 4);
    out.set(yuv, 0);
    out.set(mask, pixels * 3);
    done += 1;
    onFraction?.(Math.min(1, done / info.frames));
    ok = encode.stdin.write(out) && ok;
  };
  const release = (next) => {
    while (waiting.length) {
      const held = waiting.shift();
      const gate = !last ? next?.mask : !next ? last.mask : held.index - last.index <= next.index - held.index ? last.mask : next.mask;
      refiner.refine(held.yuv, held.mask, gate ? { gate } : {});
      write(held.yuv, held.mask);
    }
  };
  await pairFrames({ a: full, aSize: pixels * 3, b: mattes, bSize: info.width * info.height, children: [full, mattes, encode], signal,
    onPair: (yuv, raw, index, resume) => {
      if (index >= info.frames) return true;
      let mask = finishMatte(raw, info.width, info.height, { grow: growBy });
      if (info.width !== width || info.height !== height) mask = scaleMatte(mask, info.width, info.height, width, height);
      else if (mask === raw) mask = Uint8Array.from(raw);
      const size = area(mask);
      if (last && size < last.area * LOST_SHARE || !last && size < pixels * 0.002) {
        waiting.push({ yuv, mask, index });
        if (waiting.length > HOLD) { const oldest = waiting.shift(); refiner.refine(oldest.yuv, oldest.mask, last ? { gate: last.mask } : {}); write(oldest.yuv, oldest.mask); }
      } else {
        const good = { mask: Uint8Array.from(mask), area: size, index };
        release(good);
        refiner.refine(yuv, mask);
        write(yuv, mask);
        last = good;
      }
      if (index === info.frames - 1) { release(null); encode.stdin.end(); }
      if (!ok) { ok = true; encode.stdin.once("drain", resume); return false; }
      return true;
    } }, runtime).finally(() => { if (waiting.length && !encode.stdin.writableEnded) release(null); if (!encode.stdin.writableEnded) encode.stdin.end(); });
  onFraction?.(1);
  return { extension: "webm", mime: "video/webm" };
}

/** Writes one output of a still image's matte to `target` as a PNG. */
async function writeImageOutput({ source, folder, info, output, grow = 0, feather = 0, openEdges = 0, edge = "soft", color, invert, target, signal }, runtime) {
  const { width, height } = info.source;
  const scale = info.width / width;
  let matte = new Uint8Array(await readFile(join(folder, info.file)));
  matte = finishMatte(matte, info.width, info.height, { grow: grow * scale, feather: feather * scale, openEdges: openEdges * scale });
  matte = scaleMatte(matte, info.width, info.height, width, height);
  const rgba = Buffer.alloc(width * height * 4);
  if (output === "subject") {
    const image = await runtime.readImage(source, null);
    if (image.width !== width || image.height !== height) throw runtime.cutoutError("The image changed size since its matte was made.", "CUTOUT_ENGINE_FAILED");
    // A still has no held drawings to read, so "auto" keeps the soft edge there; "crisp" asks for it.
    if (edge === "crisp") matte = crispenMatte(matte);
    for (let i = 0, p = 0; i < matte.length; i += 1, p += 4) {
      rgba[p] = image.rgba[p]; rgba[p + 1] = image.rgba[p + 1]; rgba[p + 2] = image.rgba[p + 2];
      rgba[p + 3] = Math.round((image.rgba[p + 3] * matte[i]) / 255);
    }
  } else if (output === "matte") {
    for (let i = 0, p = 0; i < matte.length; i += 1, p += 4) {
      const value = invert ? 255 - matte[i] : matte[i];
      rgba[p] = rgba[p + 1] = rgba[p + 2] = value; rgba[p + 3] = 255;
    }
  } else {
    const [red, green, blue] = colorParts(color).rgb;
    for (let i = 0, p = 0; i < matte.length; i += 1, p += 4) { rgba[p] = red; rgba[p + 1] = green; rgba[p + 2] = blue; rgba[p + 3] = matte[i]; }
  }
  const child = spawn(ffmpegCommand(), ["-hide_banner", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgba",
    "-s", `${width}x${height}`, "-i", "pipe:0", "-frames:v", "1", "-c:v", "png", "-pix_fmt", output === "matte" ? "rgb24" : "rgba", "-f", "image2", target],
  { stdio: ["pipe", "ignore", "pipe"] });
  child.stdin.on("error", () => {});
  child.stdin.end(rgba);
  await runtime.track(child, "FFmpeg", signal);
  return { extension: "png", mime: "image/png" };
}

/** Writes an output of a matte made by makeMatte to `target`. Returns { extension, mime }. */
export async function writeCutoutOutputFile({ source, folder, info, output, grow, feather, openEdges, edge, color, invert, target, signal, onFraction }, runtime) {
  if (!FILE_OUTPUTS.includes(output)) throw new RangeError(`output must be one of ${FILE_OUTPUTS.join(", ")}.`);
  const write = info.kind === "video" ? writeVideoOutput : writeImageOutput;
  return write({ source, folder, info, output, grow, feather, openEdges: openEdgePixels(openEdges, info.source), edge, color, invert, target, signal, onFraction }, runtime);
}
