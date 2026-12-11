import { MEDIA_SAMPLE_TOLERANCE, gifFrameIndex, mediaDesignTime, mediaFrameState, resolvePlayback, videoFrameIndex } from "./playback.js";
import { shadowAlpha } from "./shadowInterpolation.js";
import { stackedShadows } from "./stackedShadows.js";
import { checkedNumber, escapeXml, finite, fmt, shownState } from "./renderSvgPrimitives.js";

const SAFE_RASTER_DATA =
  /^data:image\/(?:png|jpeg|jpg|webp|gif|avif);base64,[a-z0-9+/=]+$/i;
// Media files, plus decoded GIF frames at /api/media/<file>/frames/<index>.png?decoder=<version>.
// Either may end with the share link's ?share=... (&share=... after the decoder version).
export const SAFE_MEDIA_PATH =
  /^\/api\/media\/[a-z0-9_-]{1,128}(?:\.[a-z0-9]{1,8})?(?:\/frames\/\d{1,6}\.png\?decoder=\d{1,4}(?:&share=[A-Za-z0-9._~-]{1,128})?|(?:\/frames\/\d{1,6}\.png)?(?:\?share=[A-Za-z0-9._~-]{1,128})?)$/i;
const SAFE_POSTER_PATH = /^\/api\/media\/[a-z0-9_-]{1,128}\.[a-z0-9]{1,8}\/poster\/(?:0|[1-9]\d{0,7})\.png(?:\?share=[A-Za-z0-9._~-]{1,128})?$/i;
// The editor decodes GIF/video pictures into PNG Blobs and shows them through object URLs
// (blob:<page origin>/<uuid>). These are accepted only from the frame maps the editor passes in,
// never from a layer's src or embedMedia, which come from the document.
const DECODED_FRAME_URL =
  /^blob:https?:\/\/[a-z0-9.:[\]-]{1,255}\/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
// A picture file of a server export that Chromium draws: kino-frame://media/<absolute path of a
// file in the export's own folder> (backend/chromium-raster.mjs mediaUrl; desktop/raster-worker.cjs
// answers it). Like DECODED_FRAME_URL, accepted only from the frame maps the export passes in.
export const EXPORT_FRAME_URL =
  /^kino-frame:\/\/media\/[A-Za-z0-9\-._~%!$&'()*+,;=:@/]{1,4096}\.(?:png|jpe?g|webp|gif|avif)$/i;
const frameUrl = (value) => typeof value === "string" && (DECODED_FRAME_URL.test(value) || EXPORT_FRAME_URL.test(value));

// How long before a video shows that the live preview puts it in the page, hidden, and the
// times it looks ahead at (seconds).
export const VIDEO_PREROLL_SECONDS = 1;
const PREROLL_STEPS = [0.25, 0.5, 0.75, 1];
const SOFT_VIDEO_FROM = 16;
const DECODED_VIDEO_SIDE = 1920;

// `who` names the layer in errors ("video layer “clip”"); export.mjs passes its own wording.
export function normalizeHref(value, layer = {}, label = "image", who = `${label} layer “${layer.name ?? layer.id}”`) {
  if (value instanceof Uint8Array) {
    const mime = layer.mimeType ?? layer.mime ?? "image/png";
    if (!/^image\/(?:png|jpeg|jpg|webp|gif|avif)$/i.test(mime)) {
      throw new Error(`${who} uses an unsupported media type.`);
    }
    const bytes =
      typeof Buffer !== "undefined"
        ? Buffer.from(value).toString("base64")
        : btoa(String.fromCharCode(...value));
    return `data:${mime};base64,${bytes}`;
  }
  if (value && typeof value === "object") {
    if (value.buffer instanceof Uint8Array)
      return normalizeHref(value.buffer, { ...layer, mimeType: value.mimeType ?? value.type }, label, who);
    value = value.href ?? value.src ?? value.url;
  }
  // An image or video layer made without a file: say so, not that its address is wrong.
  if (value === "" || (typeof value === "string" && !value.trim()))
    throw new Error(
      `${who} has no src (no media file). Import the file with project import and set src to the /api/media/... address it answers, or delete the layer.`,
    );
  if (typeof value !== "string")
    throw new Error(`${who} has no usable frame or image.`);
  if (SAFE_RASTER_DATA.test(value) || SAFE_MEDIA_PATH.test(value) || SAFE_POSTER_PATH.test(value)) return value;
  throw new Error(
    `${who} has src “${value.length > 60 ? `${value.slice(0, 59)}…` : value}”, which is not a kino media path: it must use /api/media/... or an embedded raster image. External and SVG media are not loaded.`,
  );
}

export function mapValue(map, layer) {
  if (!map) return undefined;
  if (map instanceof Map) return map.get(layer.id) ?? map.get(layer.src);
  return map[layer.id] ?? map[layer.src];
}

// `sourceTime` is the time inside the media file, from mediaFrameState.
function videoFrameFor(layer, time, sourceTime, videoFrames) {
  let value = mapValue(videoFrames, layer);
  if (typeof value === "function") value = value({ layer, time, sourceTime });
  if (Array.isArray(value)) {
    if (value.length === 0) return undefined;
    if (value.some((frame) => frame && typeof frame === "object" && Number.isFinite(frame.time ?? frame.timestamp))) {
      // Timestamped frames carry their own source time in seconds.
      const ordered = value.slice().sort((a, b) => finite(a.time ?? a.timestamp) - finite(b.time ?? b.timestamp));
      let selected = ordered[0];
      for (const frame of ordered) {
        if (finite(frame.time ?? frame.timestamp) <= sourceTime + MEDIA_SAMPLE_TOLERANCE) selected = frame;
        else break;
      }
      return selected;
    }
    // Untimed frames are spread evenly across Play, starting at the source offset.
    const duration = finite(layer.mediaDuration, 0);
    const fps = duration > 0 ? value.length / duration : 30;
    return value[videoFrameIndex(sourceTime, Math.max(0, finite(layer.mediaOffset, 0)), fps, value.length)];
  }
  return value;
}

export function videoHref(layer, time, sourceTime, context) {
  const frame = videoFrameFor(layer, time, sourceTime, context.videoFrames);
  if (frameUrl(frame)) return frame;
  return normalizeHref(frame, layer, "video");
}

// A script layer's drawn picture: `scriptFrames` keyed by layer id holds an href or bytes (as a
// video frame), or a function ({layer, time}) that gives one. Nothing yet draws nothing.
export function scriptHref(layer, context) {
  const map = context.scriptFrames;
  let frame = map instanceof Map ? map.get(layer.id) : map?.[layer.id];
  if (typeof frame === "function") frame = frame({ layer, time: context.time });
  if (frame == null || frame === "") return "";
  if (frameUrl(frame)) return frame;
  return normalizeHref(frame, layer, "video");
}

// Decoded GIF frames: { durations: seconds per frame, frames: hrefs or bytes } or a provider function.
function imageFrameFor(layer, time, sourceTime, imageFrames) {
  let value = mapValue(imageFrames, layer);
  if (typeof value === "function") value = value({ layer, time, sourceTime });
  if (!value || typeof value !== "object" || !Array.isArray(value.frames)) return value;
  const index = gifFrameIndex(value.durations, sourceTime);
  return index < 0 ? undefined : value.frames[Math.min(index, value.frames.length - 1)];
}

// The picture an image layer shows: its decoded GIF frame for this moment when imageFrames has one,
// otherwise the embedded media or the layer's own src.
export function imageHref(layer, time, sourceTime, context) {
  const frame = imageFrameFor(layer, time, sourceTime, context.imageFrames);
  if (frameUrl(frame)) return frame;
  return normalizeHref(frame ?? mapValue(context.embedMedia, layer) ?? layer.src, layer, "image");
}

// Layer clock (after component holds) and the matching time inside the media file.
// Motion blur draws one output frame at a few nearby times (`context.time`), but footage keeps the
// picture of the output frame's own time (`context.mediaTime`): the shutter smears the layer's
// movement, not two file frames laid over each other. This holds for blended/flowed clips too so
// each shutter sample draws the frame's own blend instead of ghosting neighboring frames.
export function mediaClock(layer, context) {
  if (context.design) return { time: 0, sourceTime: mediaDesignTime(layer) };
  const time = resolvePlayback(layer, context.mediaTime).time;
  return { time, sourceTime: mediaFrameState(layer, time).sourceTime };
}

// In the live preview, a <video> element created when its layer appears has no picture for its
// first frames (it loads and seeks then): a playing scene showed it late or not at all. So a
// hidden layer that is or holds such a video and shows within VIDEO_PREROLL_SECONDS is mounted
// early with visibility="hidden" on its first frame. Exports and still frames never do this.
export function showsSoon(node, context, maskContent) {
  if (!context.interactiveMedia || context.design || maskContent || node.layer.isMask ||
    !context.videoHolders?.has(node.layer.id)) return false;
  // One context a step for the whole drawing, so each keeps its own remembered states.
  context.ahead ??= PREROLL_STEPS.map((ahead) => ({ ...context, time: context.time + ahead, animated: new Map() }));
  return context.ahead.some((later) => shownState(node.layer, later).visible !== false);
}

// The IDs of the layers that are, or hold, a video the live preview plays as a <video> element
// (one without captured frames in `videoFrames`).
export function videoHolderIds(roots, context) {
  const ids = new Set();
  const visit = (node) => {
    let holds = node.layer.type === "video" && mapValue(context.videoFrames, node.layer) === undefined &&
      !context.decodedVideos?.has(node.layer.id);
    for (const child of node.children) holds = visit(child) || holds;
    if (holds) ids.add(node.layer.id);
    return holds;
  };
  for (const root of roots) visit(root);
  return ids;
}

export function holdsLiveVideo(node, context) {
  if (!context.interactiveMedia) return false;
  if (node.layer.type === "video" && mapValue(context.videoFrames, node.layer) === undefined) return true;
  return node.children.some((child) => holdsLiveVideo(child, context));
}

// Live preview only: a playing <video> with a big blur costs nearly a whole frame redrawn at full
// size 30 times a second. It is drawn into a small canvas (one pixel per third of the blur's
// spread), blurred there, and stretched back over the layer (softVideo.js). Exports never do this.
export function softVideoBlur(state) {
  const blur = Math.max(0, checkedNumber(state.blur, 0, 0, 1000));
  const shadow = (state.shadow && typeof state.shadow === "object" && shadowAlpha(state.shadow.color) > 0) || stackedShadows(state).length > 0;
  return blur >= SOFT_VIDEO_FROM && !shadow ? blur : 0;
}

// Shared outer box and canvas sizing for soft-blurred live videos and decoded preview canvases.
function softVideoBox(state, blur) {
  const width = Math.max(0, finite(state.width));
  const height = Math.max(0, finite(state.height));
  const sigma = blur / 2;
  const margin = sigma * 3;
  const scale = blur ? sigma / 3 : Math.max(1, Math.max(width, height) / DECODED_VIDEO_SIDE);
  const outerWidth = width + margin * 2;
  const outerHeight = height + margin * 2;
  return {
    margin,
    outerWidth,
    outerHeight,
    dataAttr: `${fmt(width / scale)} ${fmt(height / scale)} ${fmt(margin / scale)} ${blur ? 3 : 0}`,
    canvasWidth: Math.max(1, Math.round(outerWidth / scale)),
    canvasHeight: Math.max(1, Math.round(outerHeight / scale)),
  };
}

export function softVideoMarkup(layer, state, source, blur) {
  const box = softVideoBox(state, blur);
  return `<foreignObject x="${fmt(-box.margin)}" y="${fmt(-box.margin)}" width="${fmt(box.outerWidth)}" height="${fmt(box.outerHeight)}"><div xmlns="http://www.w3.org/1999/xhtml" style="width:100%;height:100%;position:relative">` +
    `<video data-media-layer-id="${escapeXml(String(layer.id ?? ""))}" src="${escapeXml(source)}" preload="auto" muted="" playsinline="" style="position:absolute;left:0;top:0;width:1px;height:1px;opacity:0"/>` +
    `<canvas data-soft-video="${box.dataAttr}" width="${box.canvasWidth}" height="${box.canvasHeight}" style="display:block;width:100%;height:100%"/></div></foreignObject>`;
}

// Live preview only: a video whose frames the preview captures while an effect changes it
// (videoPreview.js videoCaptureWindows) is drawn at other times from that same hidden decoder
// <video> into a canvas (softVideo.js), never from a fresh <video> that would reload and seek.
export function decoderVideoMarkup(layer, state, blur) {
  const box = softVideoBox(state, blur);
  return `<foreignObject x="${fmt(-box.margin)}" y="${fmt(-box.margin)}" width="${fmt(box.outerWidth)}" height="${fmt(box.outerHeight)}"><canvas xmlns="http://www.w3.org/1999/xhtml" data-decoder="${escapeXml(String(layer.id ?? ""))}" ` +
    `data-soft-video="${box.dataAttr}" width="${box.canvasWidth}" height="${box.canvasHeight}" style="display:block;width:100%;height:100%"/></foreignObject>`;
}
