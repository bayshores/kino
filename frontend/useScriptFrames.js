// Script layers on the live stage and in the share-link viewer. Each script layer the scene shows
// gets one sandboxed frame (scriptHost.js) that runs its module. When the time or the sampled
// values change, the frame is asked for a picture (at most one request in flight per layer);
// the ImageBitmap that comes back is painted into the layer's <canvas data-kino-script>, which the
// renderer places where an image layer would be (render.js, the `liveScripts` option).
// A module that fails or takes too long draws nothing until its script, size or images change.
import { useCallback, useEffect, useMemo, useRef } from "react";
import { SCRIPT_FRAME_PATH, SCRIPT_LIBRARY_PATH, scriptLibraryNames } from "../engine/scriptLayer.js";
import { authorizedMediaUrl } from "./client.js";
import { createScriptHost } from "./scriptHost.js";
import { isLate, previewRatio, scriptLayersToDraw, scriptRequest, shouldSend } from "./scriptFrames.js";

const MAX_IMAGE_BYTES = 48 * 1024 * 1024;
const MAX_MODEL_BYTES = 64 * 1024 * 1024;
const MAX_ASSET_CACHE_BYTES = 16 * 1024 * 1024;

// Bounded LRU byte cache for script image/model assets so script edits do not re-download media.
const assetCache = new Map();
let assetCacheBytes = 0;

function readCachedAsset(key) {
  if (!assetCache.has(key)) return null;
  const entry = assetCache.get(key);
  assetCache.delete(key);
  assetCache.set(key, entry);
  return entry.slice(0);
}

function writeCachedAsset(key, bytes) {
  if (!bytes || bytes.byteLength > MAX_ASSET_CACHE_BYTES) return;
  if (assetCache.has(key)) {
    assetCacheBytes -= assetCache.get(key).byteLength;
    assetCache.delete(key);
  }
  while (assetCache.size > 0 && assetCacheBytes + bytes.byteLength > MAX_ASSET_CACHE_BYTES) {
    const [oldestKey, oldestBytes] = assetCache.entries().next().value;
    assetCache.delete(oldestKey);
    assetCacheBytes -= oldestBytes.byteLength;
  }
  assetCache.set(key, bytes.slice(0));
  assetCacheBytes += bytes.byteLength;
}

// An image (or model) input's file, loaded by the page with the same address an image layer uses.
async function imageBytes(src, maxBytes = MAX_IMAGE_BYTES, signal = undefined) {
  if (!src) return null;
  const url = authorizedMediaUrl(src);
  const cacheKey = `${url}\n${maxBytes}`;
  const cached = readCachedAsset(cacheKey);
  if (cached) return cached;
  const response = await fetch(url, signal ? { signal } : undefined);
  if (!response.ok) return null;
  const headerLength = Number(response.headers?.get?.("content-length"));
  if (Number.isFinite(headerLength) && headerLength > maxBytes) return null;
  const bytes = await response.arrayBuffer();
  if (bytes.byteLength > maxBytes) return null;
  writeCachedAsset(cacheKey, bytes);
  return bytes;
}

// The library modules the script imports, as text, loaded once per page (the frame fetches nothing).
// The shared fetch does not take one mount's abort signal, so canceling one mount (e.g. a resize
// or StrictMode remount) cannot poison libraryCache for the next mount.
const libraryCache = new Map();
async function libraryTexts(script) {
  const texts = {};
  for (const name of scriptLibraryNames(script)) {
    if (!libraryCache.has(name)) libraryCache.set(name, fetch(`${SCRIPT_LIBRARY_PATH}?name=${encodeURIComponent(name)}`)
      .then((response) => (response.ok ? response.text() : Promise.reject(new Error(String(response.status)))))
      .catch((error) => { libraryCache.delete(name); throw error; }));
    texts[name] = await libraryCache.get(name);
  }
  // The model loader imports the library itself.
  if (texts["three/addons/loaders/GLTFLoader.js"] && !texts.three) return { ...texts, ...(await libraryTexts('import * as THREE from "three";')) };
  return texts;
}

// ---------------------------------------------------------------- video inputs
// One hidden, silent <video> per video input of a layer. For each drawn frame it is moved to the
// second the frame shows and its picture goes to the frame as an ImageBitmap.
const VIDEO_READY_MS = 4000;
const VIDEO_SEEK_MS = 2000;

function once(target, type, limitMs) {
  return new Promise((resolve) => {
    const done = (ok) => { clearTimeout(timer); target.removeEventListener(type, onEvent); target.removeEventListener("error", onError); resolve(ok); };
    const onEvent = () => done(true), onError = () => done(false);
    const timer = setTimeout(() => done(false), limitMs);
    target.addEventListener(type, onEvent, { once: true });
    target.addEventListener("error", onError, { once: true });
  });
}

function closeVideos(slot) {
  for (const entry of slot.videos?.values() ?? []) {
    entry.element.removeAttribute("src");
    entry.element.load();
  }
  slot.videos = null;
}

// The picture of `src` at `time` seconds, at most `maxWidth` by `maxHeight` pixels, or null.
async function videoPicture(slot, key, src, time, maxWidth, maxHeight) {
  slot.videos ??= new Map();
  let entry = slot.videos.get(key);
  if (entry?.src !== src) {
    if (entry) { entry.element.removeAttribute("src"); entry.element.load(); }
    const element = globalThis.document.createElement("video");
    element.muted = true;
    element.playsInline = true;
    element.preload = "auto";
    element.src = authorizedMediaUrl(src);
    entry = { src, element };
    slot.videos.set(key, entry);
  }
  const video = entry.element;
  if (video.readyState < 2 && !(await once(video, "loadeddata", VIDEO_READY_MS))) return null;
  const end = Number.isFinite(video.duration) && video.duration > 0 ? Math.max(0, video.duration - 0.002) : Infinity;
  const wanted = Math.min(Math.max(0, time), end);
  const seekTo = async (target) => {
    const seeked = once(video, "seeked", VIDEO_SEEK_MS);
    video.currentTime = target;
    if (!(await seeked)) return false;
    return video.readyState >= 2 || once(video, "canplay", VIDEO_SEEK_MS);
  };
  if (Math.abs(video.currentTime - wanted) > 0.001 && !(await seekTo(wanted))) return null;
  if (!(video.videoWidth > 0 && video.videoHeight > 0)) return null;
  const scale = Math.min(1, maxWidth / video.videoWidth, maxHeight / video.videoHeight);
  const size = scale < 1 ? { resizeWidth: Math.max(1, Math.round(video.videoWidth * scale)), resizeHeight: Math.max(1, Math.round(video.videoHeight * scale)), resizeQuality: "medium" } : {};
  try {
    return await createImageBitmap(video, size);
  } catch {
    // A detached <video> at t=0 can report readyState 4 before Chromium decodes its first frame;
    // nudging a seek within frame 0 forces the decoder to produce a usable frame.
    const nudge = Math.abs(video.currentTime - wanted) <= 0.001 ? Math.min(end, wanted + 0.001) : wanted;
    if (!(await seekTo(nudge))) return null;
    return createImageBitmap(video, size).catch(() => null);
  }
}

// A request's video pictures, {key: ImageBitmap|null}.
async function videoPictures(slot, wanted) {
  const maxWidth = wanted.mount.width * wanted.mount.pixelRatio, maxHeight = wanted.mount.height * wanted.mount.pixelRatio;
  const pictures = {};
  for (const { key, src, time } of wanted.videos)
    pictures[key] = src ? await videoPicture(slot, key, src, time, maxWidth, maxHeight).catch(() => null) : null;
  return pictures;
}

/** Paints each layer's newest picture into its canvas (again only when the picture changed). */
export function paintScriptCanvases(container, slots) {
  for (const canvas of container?.querySelectorAll?.("canvas[data-kino-script]") ?? []) {
    const bitmap = slots.get(canvas.dataset.kinoScript)?.bitmap ?? null;
    if (canvas.kinoPainted === bitmap) continue;
    canvas.kinoPainted = bitmap;
    if (!bitmap) { canvas.width = 1; canvas.height = 1; continue; }
    if (canvas.width !== bitmap.width) canvas.width = bitmap.width;
    if (canvas.height !== bitmap.height) canvas.height = bitmap.height;
    const context = canvas.getContext("2d");
    context.clearRect(0, 0, canvas.width, canvas.height);
    context.drawImage(bitmap, 0, 0);
  }
}

/**
 * `container`: a ref to the element the scene's SVG is in. Returns {liveScripts: the Set of layer
 * ids to pass to renderSceneSvg, paint(): call after each patch of the SVG}.
 */
export function useScriptFrames(scene, time, { active = true, container } = {}) {
  const slots = useRef(new Map());
  const layers = useMemo(() => (active ? scriptLayersToDraw(scene.layers) : []), [scene, active]);
  const liveScripts = useMemo(() => new Set(layers.map((layer) => layer.id)), [layers]);
  const paint = useCallback(() => paintScriptCanvases(container.current, slots.current), [container]);

  // Sends the newest wish of one slot when it may go (scriptFrames.js shouldSend).
  const pump = useCallback((slot) => {
    const wanted = slot.wanted;
    if (!slot.host || !shouldSend(slot, wanted)) return;
    slot.pending = wanted;
    const host = slot.host;
    const drawn = wanted.videos.length
      ? videoPictures(slot, wanted).then((videos) => {
        if (!slot.gone && !host.destroyed) return host.draw(wanted.frame, "bitmap", videos);
        for (const bitmap of Object.values(videos)) bitmap?.close();
        return { ok: false, closed: true };
      })
      : host.draw(wanted.frame);
    drawn.then((reply) => {
      slot.pending = null;
      if (slot.gone) { reply.bitmap?.close(); return; }
      // Stopped along with a stuck module: the frame lost the mount, so it mounts again.
      if (reply.stopped) {
        slot.mounted = null;
        if (!slot.mounting && slot.wanted) void mount(slot, slot.wanted);
        return;
      }
      // An answer for a module that was replaced meanwhile.
      if (!reply.ok && slot.mounted !== wanted.mountKey) return pump(slot);
      if (!reply.ok) return fail(slot, wanted.mountKey);
      if (isLate(wanted, slot.wanted) || !reply.bitmap) reply.bitmap?.close();
      else {
        slot.bitmap?.close();
        slot.bitmap = reply.bitmap;
        slot.shownKey = wanted.key;
        paint();
      }
      pump(slot);
    }).catch(() => {
      slot.pending = null;
      if (!slot.gone) fail(slot, wanted.mountKey);
    });
  }, [paint]);

  // A failed or stuck module draws nothing until its mount changes. The frame stays (it stopped
  // a stuck module's Worker itself) unless it stopped answering and was thrown away.
  const fail = useCallback((slot, mountKey) => {
    slot.failedKey = mountKey;
    if (slot.host?.destroyed) slot.host = null;
    slot.mounted = null;
    slot.bitmap?.close();
    slot.bitmap = null;
    slot.shownKey = null;
    paint();
  }, [paint]);

  const mount = useCallback(async (slot, wanted) => {
    slot.mounted = null;
    slot.mounting = wanted.mountKey;
    // One frame per layer for as long as the layer is shown; a new module mounts in the same one.
    if (!slot.host || slot.host.destroyed) slot.host = createScriptHost({ src: SCRIPT_FRAME_PATH });
    const host = slot.host;
    slot.mountId = (slot.mountId ?? 0) + 1;
    const mountId = slot.mountId;
    slot.abort?.abort();
    const controller = new AbortController();
    slot.abort = controller;
    const images = {}, models = {};
    let libraries = {};
    try {
      for (const [key, src] of Object.entries(wanted.mount.images)) images[key] = await imageBytes(src, MAX_IMAGE_BYTES, controller.signal);
      for (const [key, src] of Object.entries(wanted.mount.models ?? {})) models[key] = await imageBytes(src, MAX_MODEL_BYTES, controller.signal);
      libraries = await libraryTexts(wanted.mount.script);
    } catch {
      // A picture or model that cannot be loaded is none, as for an image layer.
    }
    // A newer mount started meanwhile: this one's answer no longer counts.
    const stale = () => slot.mountId !== mountId || slot.gone;
    if (stale()) return;
    const reply = await host.mount({ ...wanted.mount, images, models, libraries });
    if (stale()) return;
    slot.mounting = null;
    // Stopped along with an older module that got stuck: this one has done nothing wrong.
    if (reply.stopped) return mount(slot, wanted);
    if (!reply.ok) return fail(slot, wanted.mountKey);
    slot.mounted = wanted.mountKey;
    pump(slot);
  }, [fail, pump]);

  useEffect(() => {
    const ids = new Set(layers.map((layer) => layer.id));
    for (const [id, slot] of slots.current) {
      if (ids.has(id)) continue;
      slot.gone = true;
      slot.abort?.abort();
      slot.host?.destroy();
      slot.bitmap?.close();
      closeVideos(slot);
      slots.current.delete(id);
    }
    if (!layers.length) return;
    const box = container.current;
    const stagePixels = box?.clientWidth ? box.clientWidth * (globalThis.devicePixelRatio || 1) : 0;
    const pixelRatio = previewRatio(stagePixels, Number(scene.width) || 0);
    for (const layer of layers) {
      let slot = slots.current.get(layer.id);
      if (!slot) { slot = { host: null, mounted: null, pending: null, bitmap: null }; slots.current.set(layer.id, slot); }
      const wanted = scriptRequest(layer, time, { sceneDuration: Number(scene.duration) || 0, pixelRatio });
      slot.wanted = wanted;
      if (slot.failedKey === wanted.mountKey) continue;
      if (slot.mounted !== wanted.mountKey && slot.mounting !== wanted.mountKey) void mount(slot, wanted);
      else pump(slot);
    }
  }, [layers, time, scene, container, mount, pump]);

  // Everything goes when the preview goes.
  useEffect(() => () => {
    for (const slot of slots.current.values()) { slot.gone = true; slot.abort?.abort(); slot.host?.destroy(); slot.bitmap?.close(); closeVideos(slot); }
    slots.current.clear();
  }, []);

  return { liveScripts, paint };
}
