import { atFullOpacity, coversFrame, sec } from "../analysis.js";
import { area, boxAt, chainOf, intersection, mediaSizeOf, tweensOf, visibleBoxAt } from "../checkView.js";
import { coveredAt } from "../techniques.js";
import { looksLikeScreen } from "../../imageFacts.js";
import { safeRect } from "./layout.js";

export const FRAME = (model) => ({ x0: 0, y0: 0, x1: model.width, y1: model.height });
export const frameShare = (model, box) => area(intersection(box, FRAME(model))) / (model.width * model.height);
export const percent = (value) => `${Math.round(value * 100)}%`;
export const familyKey = (family) => String(family ?? "").split(",")[0].trim().replace(/^["']|["']$/g, "").toLowerCase();
export const seconds = (model, run) => run.length / model.fps;
export const spanOf = (model, run) => ({ at: sec(model.times[run.from]), until: sec(model.times[run.to]) });
// Samples in `fraction` of a second, at least one.
export const samplesIn = (model, fraction) => Math.max(1, Math.round(fraction * model.fps));
// The brand's font families (set_brand fonts, or the fonts the brief names).
export const brandFamilies = (ctx) => (ctx.brandFonts ?? []).map((font) => (typeof font === "string" ? font : font?.family)).filter(Boolean);
// Where the layer's x sits for a text aligned this way: 0 left, 0.5 center, 1 right.
export const anchorOf = (item) => (item.textAlign === "center" ? 0.5 : item.textAlign === "right" ? 1 : 0);

export const sharesBox = (a, b) => {
  const shared = intersection(a, b);
  return shared.x1 - shared.x0 >= 2 && shared.y1 - shared.y0 >= 2;
};

export const shifted = (box, dx, dy) => ({ x0: box.x0 + dx, y0: box.y0 + dy, x1: box.x1 + dx, y1: box.y1 + dy });
export const padded = (box, pad) => ({ x0: box.x0 - pad, y0: box.y0 - pad, x1: box.x1 + pad, y1: box.y1 + pad });
export const unionOf = (boxes) => boxes.reduce((all, box) => ({ x0: Math.min(all.x0, box.x0), y0: Math.min(all.y0, box.y0), x1: Math.max(all.x1, box.x1), y1: Math.max(all.y1, box.y1) }));
const insideRect = (box, rect) => box.x0 >= rect.x0 - 0.5 && box.y0 >= rect.y0 - 0.5 && box.x1 <= rect.x1 + 0.5 && box.y1 <= rect.y1 + 0.5;

/**
 * The nearest move {dx, dy} (in frame pixels) that puts `group` (a text and what moves with it)
 * where, at every sample it shows, nothing in `obstaclesAt(index)` is within `gap`, and that keeps
 * it inside the safe area wherever it is fully shown.
 */
export function freeSpot(model, group, { gap, obstaclesAt, first = "up", allowed = null }) {
  const safe = safeRect(model);
  const showing = (index) => group.filter((item) => item.samples.opacity[index] >= 0.05);
  const shown = [];
  for (let index = 0; index < model.times.length; index += 1) if (showing(index).length) shown.push(index);
  if (!shown.length) return null;
  const every = Math.max(1, Math.ceil(shown.length / 160));
  const tests = shown.filter((_, position) => position % every === 0 || position === shown.length - 1).map((index) => ({
    box: unionOf(showing(index).map((item) => boxAt(item, index))),
    still: showing(index).some((item) => atFullOpacity(item, index)),
    obstacles: obstaclesAt(index).map((box) => padded(box, gap)),
  }));
  const fits = (dx, dy) => tests.every(({ box, still, obstacles }) => {
    const moved = shifted(box, dx, dy);
    if (still && !insideRect(moved, safe)) return false;
    return !obstacles.some((other) => sharesBox(moved, other));
  }) && (!allowed || allowed(dx, dy));
  const step = Math.max(4, Math.round(gap / 2));
  const reach = Math.max(model.width, model.height);
  for (let distance = step; distance <= reach; distance += step) {
    const vertical = first === "down" ? [[0, distance], [0, -distance]] : [[0, -distance], [0, distance]];
    for (const [dx, dy] of [...vertical, [-distance, 0], [distance, 0]]) if (fits(dx, dy)) return { dx, dy };
  }
  return null;
}

// True when the picture (or a picture in the group) shows at a sample.
export function pictureShown(model, item, index, media = null) {
  const list = media ? media.get(item.id) : item._media ?? [item];
  return item.samples.opacity[index] >= 0.3 && list.some((entry) => entry.samples.opacity[index] >= 0.3);
}

// Pictures that matter: a video or image, or a group holding one (a phone mockup, a card), whose
// usual size is `least` of the frame or more and under 70% (not a full-bleed background).
export function importantPictures(model, least = 0.08) {
  model._pictures ??= new Map();
  if (model._pictures.has(least)) return model._pictures.get(least);
  const media = new Map();
  for (const item of model.items) {
    if ((item.kind === "video" || item.kind === "image") && !item.isMask) {
      for (const entry of chainOf(model, item)) {
        if (!media.has(entry.id)) media.set(entry.id, []);
        media.get(entry.id).push(item);
      }
    }
  }
  const usual = (item) => {
    const shares = [];
    for (let index = 0; index < model.times.length; index += 1)
      if (pictureShown(model, item, index, media)) shares.push(frameShare(model, visibleBoxAt(model, item, index)));
    if (!shares.length) return 0;
    shares.sort((a, b) => a - b);
    return shares[Math.floor(shares.length / 2)];
  };
  const candidates = model.items.filter((item) => media.has(item.id) && !item.isMask && !coversFrame(model, item)
    && (item.kind === "group" || item.kind === "video" || item.kind === "image")).filter((item) => {
    const share = usual(item);
    return share >= least && share < 0.7;
  });
  const ids = new Set(candidates.map((item) => item.id));
  const found = candidates.filter((item) => !chainOf(model, item).slice(1).some((parent) => ids.has(parent.id)));
  for (const item of found) item._media = media.get(item.id);
  model._pictures.set(least, found);
  return found;
}

/** The file facts of a picture that reads as a screenshot (engine/imageFacts.js), or null. */
export function screenSize(ctx, item) {
  const size = item.kind === "image" ? mediaSizeOf(ctx, item) : null;
  return size && looksLikeScreen(size) ? size : null;
}

// A clip frozen by a Speed animation that reaches 0, until a later one plays it again.
export function frozenAt(model, item, time) {
  const last = (model.retimes ?? []).filter((entry) => entry.itemId === item.id && entry.start <= time)
    .reduce((latest, entry) => (!latest || entry.start >= latest.start ? entry : latest), null);
  return Boolean(last && last.to === 0 && time >= last.end);
}

/**
 * True when this one layer visibly moves at a sample (motionAt's test). Layers under `least` of
 * the frame do not count; frozen_screen counts a cursor of any size (least 0).
 */
export function layerMovingAt(model, item, index, least = 0.002, { creep = true } = {}) {
  if (item.isMask || item.kind === "group") return false;
  const before = Math.max(0, index - samplesIn(model, 0.5));
  const time = model.times[index];
  const opacity = item.samples.opacity[index];
  if (opacity < 0.05 && item.samples.opacity[before] < 0.05 && !item.samples.moving?.[index]) return false;
  const box = boxAt(item, index);
  const share = frameShare(model, box);
  if (share < least || share <= 0 || coveredAt(model, item, index)) return false;
  if (item.kind === "video" && opacity >= 0.3 && share >= 0.03 && !frozenAt(model, item, time)) return true;
  if (item.samples.moving?.[index]) return true;
  if (opacity >= 0.05 && tweensOf(model, item.id).some((tween) => tween.keys.some((key) => key.startsWith("effect.")) && time > tween.start && time < tween.end)) return true;
  if (before === index) return false;
  if (Math.abs(opacity - item.samples.opacity[before]) >= 0.08) return true;
  const old = boxAt(item, before);
  const moved = Math.max(Math.abs(box.x0 - old.x0), Math.abs(box.y0 - old.y0), Math.abs(box.x1 - old.x1), Math.abs(box.y1 - old.y1));
  const speed = (moved * model.fps) / (index - before) / Math.hypot(model.width, model.height);
  return speed >= 0.01 || (creep && share >= 0.3 && speed >= 0.004);
}

// True when something on screen visibly moves at a sample.
export function motionAt(model, index, { creep = true } = {}) {
  return model.items.some((item) => layerMovingAt(model, item, index, 0.002, { creep }));
}
