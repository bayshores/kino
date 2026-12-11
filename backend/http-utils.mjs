// Shared HTTP response, body parsing, abort handling, and file streaming utilities
// used by backend/index.mjs, backend/api-routes.mjs, and backend/dashboard-routes.mjs.
import { open } from "node:fs/promises";
import { pipeline } from "node:stream/promises";
import { LUT_MIME } from "../engine/effects/colorMath.js";
import { MODEL_MIME } from "./glb-model.mjs";
import { RIVE_MIME } from "./rive-file.mjs";

export const MEDIA_TYPES = {
  "image/png": "png",
  "image/jpeg": "jpg",
  "image/webp": "webp",
  "image/gif": "gif",
  "image/svg+xml": "svg",
  "video/mp4": "mp4",
  "video/webm": "webm",
  "audio/mpeg": "mp3",
  "audio/wav": "wav",
  "audio/x-wav": "wav",
  "audio/mp4": "m4a",
  "audio/ogg": "ogg",
  "audio/webm": "webm",
  "audio/flac": "flac",
  "audio/aac": "aac",
  "font/ttf": "ttf",
  "font/otf": "otf",
  "font/woff": "woff",
  "font/woff2": "woff2",
  // Color lookup tables (Adobe Cube LUT 1.0) for the lut effect.
  [LUT_MIME]: "cube",
  // A 3D model for a script layer's model input, checked by glb-model.mjs.
  [MODEL_MIME]: "glb",
  // A Rive animation for a script layer's rive input, checked by rive-file.mjs.
  [RIVE_MIME]: "riv",
};

export const UPLOAD_EXTENSION_MIMES = {
  ".cube": LUT_MIME,
  ".glb": MODEL_MIME,
  ".riv": RIVE_MIME,
  ".ttf": "font/ttf",
  ".otf": "font/otf",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".m4v": "video/x-m4v",
  ".mp4": "video/mp4",
  ".mov": "video/quicktime",
  ".webm": "video/webm",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".gif": "image/gif",
  ".svg": "image/svg+xml",
  ".mp3": "audio/mpeg",
  ".wav": "audio/wav",
  ".ogg": "audio/ogg",
  ".m4a": "audio/mp4",
  ".flac": "audio/flac",
  ".aac": "audio/aac",
};

export const MIME_TYPES = {
  ".html": "text/html",
  ".js": "application/javascript",
  ".css": "text/css",
  ".json": "application/json",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".webp": "image/webp",
  ".gif": "image/gif",
  ".mp4": "video/mp4",
  ".mov": "video/quicktime",
  ".webm": "video/webm",
  ".mp3": "audio/mpeg",
  ".wav": "audio/wav",
  ".ogg": "audio/ogg",
  ".m4a": "audio/mp4",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".ttf": "font/ttf",
  ".otf": "font/otf",
  ".cube": LUT_MIME,
  ".glb": MODEL_MIME,
  ".riv": RIVE_MIME,
};

export function httpError(status, message) {
  const error = new Error(message);
  error.status = status;
  return error;
}

export function forbidden(message = "This link does not permit that action.") {
  throw httpError(403, message);
}

export function json(res, status, value) {
  res.writeHead(status, {
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": "no-store",
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
  });
  res.end(JSON.stringify(value));
}

export async function body(req, limit = 20 * 1024 * 1024) {
  const chunks = [];
  let size = 0;
  for await (const chunk of req) {
    size += chunk.length;
    if (size > limit) throw httpError(413, "Upload exceeds the size limit.");
    chunks.push(chunk);
  }
  const bytes = Buffer.concat(chunks);
  if (req.headers["content-type"]?.startsWith("application/json")) {
    try { return JSON.parse(bytes.toString()); }
    catch { throw new Error("Request contains invalid JSON."); }
  }
  return bytes;
}

export function requireOnlyFields(input, allowed, label) {
  if (!input || typeof input !== "object" || Array.isArray(input))
    throw new Error(`${label} must be a JSON object.`);
  const unexpected = Object.keys(input).filter((key) => !allowed.includes(key));
  if (unexpected.length)
    throw new Error(`${label} cannot contain ${unexpected.join(", ")}.`);
  return input;
}

export function attachmentName(name) {
  return `attachment; filename="${name.replace(/[^a-zA-Z0-9_. -]/g, "-")}"; filename*=UTF-8''${encodeURIComponent(name).replace(/['()*]/g, (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`)}`;
}

/** Encodes a JSON value safely for an HTTP response header (ASCII-only). */
export function headerJson(value) {
  return JSON.stringify(value).replace(/[\u007f-\uffff]/g, (character) => `\\u${character.charCodeAt(0).toString(16).padStart(4, "0")}`);
}

/** Creates an AbortController that aborts if the HTTP response closes before finishing. */
export function requestAbort(res) {
  const controller = new AbortController();
  const onClose = () => { if (!res.writableEnded) controller.abort(); };
  res.on("close", onClose);
  return { controller, signal: controller.signal, dispose: () => res.off("close", onClose) };
}

export async function sendFile(req, res, filename, mime, immutable = false) {
  let handle;
  try { handle = await open(filename, "r"); }
  catch (error) {
    if (error.code === "ENOENT") return json(res, 404, { error: "This file is missing." });
    throw error;
  }
  await sendOpenFile(req, res, handle, mime, immutable);
}

/** Sends an already-open FileHandle (supporting Range requests) and closes it afterward. */
export async function sendOpenFile(req, res, handle, mime, immutable = false) {
  try {
    await sendFileContents(req, res, handle, mime, immutable);
  } finally {
    await handle.close();
  }
}

export async function sendFileContents(req, res, handle, mime, immutable) {
  const info = await handle.stat();
  const headers = {
    "Content-Type": mime,
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
    "Accept-Ranges": "bytes",
    "Cache-Control": immutable
      ? "private, max-age=31536000, immutable"
      : "no-cache",
  };
  const range = req.headers.range?.match(/^bytes=(\d+)-(\d*)$/);
  if (range) {
    const start = Number(range[1]);
    const end = range[2]
      ? Math.min(Number(range[2]), info.size - 1)
      : info.size - 1;
    if (start > end || start >= info.size) {
      res.writeHead(416, { "Content-Range": `bytes */${info.size}` });
      res.end();
      return;
    }
    res.writeHead(206, {
      ...headers,
      "Content-Length": end - start + 1,
      "Content-Range": `bytes ${start}-${end}/${info.size}`,
    });
    if (req.method === "HEAD") res.end();
    else await pipeline(handle.createReadStream({ start, end, autoClose: false }), res);
  } else {
    res.writeHead(200, { ...headers, "Content-Length": info.size });
    if (req.method === "HEAD") res.end();
    else await pipeline(handle.createReadStream({ autoClose: false }), res);
  }
}
