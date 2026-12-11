// kino Check View: the quality checker's unified view of a kino scene.
//
// Expands components, evaluates every layer at sampled times (with parent transforms, opacity,
// blur, text units, line wraps, and motion flags), and keeps direct O(1) access to kino's own
// scene, raw layers, audio layers, cues, clip links, playback ranges, and media facts so every
// quality rule reads one vocabulary instead of bypassing the view via ctx.scene.
import { evaluateLayer } from "../animation.js";
import { enabledAnimations } from "../animationEnabled.js";
import { effectsAt } from "../effects/animation.js";
import { PARTICLE_LOOKS } from "../effects/particles.js";
import { flattenAnimations } from "../animationTree.js";
import { loops } from "../behavior.js";
import { easingAt } from "../easing.js";
import { effectDefinition } from "../effects/catalog.js";
import { IDENTITY, layerMatrix, multiply, point } from "../geometry.js";
import { expandComponents } from "../linkedComponents.js";
import { isFillEnabled } from "../paints.js";
import { maskStyle } from "../maskVisibility.js";
import { mediaFrameState, resolvePlayback } from "../playback.js";
import { BACKGROUND_OWNER_ID, backgroundLayer, isBackgroundEnabled } from "../sceneBackground.js";
import { textAnimationPlan, textAnimationUnitState } from "../textAnimation.js";
import { hasCounters, hasTextChanges } from "../textChange.js";
import { shownTextAt } from "../textChangeDraw.js";
import { cutoutSubjectBox } from "../subjectRoom.js";
import { MODIFIER_LAYER_TYPES } from "../shapeModifiers.js";
import { layoutText, resizeTextLayer, textUnits } from "../textLayout.js";
import { totalUnitDelay, unitDelay } from "../textTiming.js";
import { fontFacts, linesOf, wrapWidths } from "./textFacts.js";
import { BLUR_EFFECTS, smearLength } from "../effects/motionBlurs.js";
import { EDGE_EFFECTS } from "../effects/edges.js";

const BLUR_KEYS = new Set(BLUR_EFFECTS.map((effect) => effect.key));
const DRAWN_ONLY_EFFECTS = new Set([...BLUR_EFFECTS, ...EDGE_EFFECTS].map((effect) => effect.key));
// Trim fields that move a stroke along its outline (a draw-on, a marching dash).
const TRIM_MOTION_KEYS = new Set(["strokeStart", "strokeEnd", "strokeOffset", "dashOffset"]);
// A box smear of length L spreads a picture as much as a Gaussian blur of L / sqrt(12).
const SMEAR_TO_BLUR = 1 / Math.sqrt(12);
const PLACE_KEYS = ["x", "y", "scaleX", "scaleY", "rotation"];
// Footage behind a full-frame tint this dark or darker is wallpaper, not a shot.
const DIMMED = 0.35;
const FULL_FRAME = 0.9;

export const DEFAULT_FPS = 30;
// Above this many layer samples (layers x times) the samples are taken at 15 a second instead.
const MAX_EVALUATIONS = 1_000_000;
// Per-unit text is evaluated on at most this many units (first, last and some between).
const MAX_UNITS = 6;
// Still-sample reuse margin around animation start/end times (seconds).
const STILL_MARGIN = 0.002;

const finite = (value, fallback = 0) => (Number.isFinite(value) ? value : fallback);
const clamp01 = (value) => Math.max(0, Math.min(1, finite(value, 1)));
const strokeWeight = (layer) => (layer.type === "text" ? 0 : Math.max(finite(layer.strokeWidth), finite(layer.penSize)));

// ---------------------------------------------------------------- Geometry, runs, and colors

/** Sample index of time `t`, clamped to the view's times. */
export function frameAt(view, t) {
  return Math.max(0, Math.min(view.times.length - 1, Math.round(t * view.fps)));
}

export function boxAt(item, index) {
  const { x0, y0, x1, y1 } = item.samples;
  return { x0: x0[index], y0: y0[index], x1: x1[index], y1: y1[index] };
}

/**
 * The part of the item's box that can be seen at a sample: its box cut by every group that clips
 * it and the mask over it, and for a mask group by its own mask.
 */
export function visibleBoxAt(view, item, index) {
  let box = boxAt(item, index);
  for (const id of item.maskId ? [...(item.clipIds ?? []), item.maskId] : item.clipIds ?? []) {
    const clip = itemById(view, id);
    if (clip && !clip.maskInvert) box = intersection(box, boxAt(clip, index));
  }
  return box;
}

export function area(box) {
  return Math.max(0, box.x1 - box.x0) * Math.max(0, box.y1 - box.y0);
}

export function intersection(a, b) {
  return { x0: Math.max(a.x0, b.x0), y0: Math.max(a.y0, b.y0), x1: Math.min(a.x1, b.x1), y1: Math.min(a.y1, b.y1) };
}

export function overlapArea(a, b) {
  return area(intersection(a, b));
}

/** The share of `box` (0 to 1) inside the frame. */
export function insideShare(view, box) {
  const whole = area(box);
  if (!whole) return 0;
  return overlapArea(box, { x0: 0, y0: 0, x1: view.width, y1: view.height }) / whole;
}

export const roundBox = (box) => [Math.round(box.x0), Math.round(box.y0), Math.round(box.x1 - box.x0), Math.round(box.y1 - box.y0)];

/** Groups sample indexes where `test(index)` is true into back-to-back runs [{from, to, length}]. */
export function runs(count, test) {
  const found = [];
  let from = -1;
  for (let index = 0; index <= count; index += 1) {
    const on = index < count && test(index);
    if (on && from < 0) from = index;
    if (!on && from >= 0) {
      found.push({ from, to: index - 1, length: index - from });
      from = -1;
    }
  }
  return found;
}

export const longestRun = (list) => list.reduce((best, run) => (!best || run.length > best.length ? run : best), null);

/** Relative luminance (WCAG) of [r, g, b] from 0 to 255. */
export function luminance([red, green, blue]) {
  const channel = (value) => {
    const c = value / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * channel(red) + 0.7152 * channel(green) + 0.0722 * channel(blue);
}

export function contrastOf(lumA, lumB) {
  const [light, dark] = lumA > lumB ? [lumA, lumB] : [lumB, lumA];
  return (light + 0.05) / (dark + 0.05);
}

/** [r, g, b, a] (0 to 255) of a hex color, or null. */
export function hexRgba(color) {
  if (typeof color !== "string") return null;
  const match = /^#([\da-f]{3,8})$/i.exec(color.trim());
  if (!match) return null;
  let digits = match[1];
  if (digits.length === 3 || digits.length === 4) digits = [...digits].map((digit) => digit + digit).join("");
  if (digits.length !== 6 && digits.length !== 8) return null;
  const channel = (index) => Number.parseInt(digits.slice(index, index + 2), 16);
  return [channel(0), channel(2), channel(4), digits.length === 8 ? channel(6) : 255];
}

/** The colors of a paint: one for a hex color, each stop's for a gradient. */
export function paintColors(paint) {
  if (typeof paint === "string") return hexRgba(paint) ? [paint] : [];
  if (paint && typeof paint === "object" && Array.isArray(paint.stops)) return paint.stops.map((stop) => stop?.color).filter((color) => hexRgba(color));
  return [];
}

/** The solid colors a text is drawn with at sample `index`: its animated fill, if the view has it. */
export function fillColorsAt(item, index) {
  return item.samples.colors ? item.samples.colors[index] ?? [] : paintColors(item.fill);
}

export const isGradient = (paint) => Boolean(paint && typeof paint === "object" && Array.isArray(paint.stops) && paint.stops.length >= 2);

// ---------------------------------------------------------------- Item, tween, and kino scene queries

export function itemById(view, id) {
  if (!view || !id) return undefined;
  view._byId ??= new Map(view.items.map((entry) => [entry.id, entry]));
  return view._byId.get(id);
}

/** O(1) lookup of the non-component sampled item for a raw kino layer ID. */
export function directItemOf(view, layerId, { allowComponent = false } = {}) {
  if (!view || !layerId) return undefined;
  if (!allowComponent) {
    if (!view._directItems) {
      view._directItems = new Map();
      for (const entry of view.items) {
        if (entry.source?.layerId && !entry.source?.componentPath && !entry.source?.instanceId && !view._directItems.has(entry.source.layerId)) {
          view._directItems.set(entry.source.layerId, entry);
        }
      }
    }
    return view._directItems.get(layerId);
  }
  return directItemOf(view, layerId) ?? itemById(view, layerId);
}

/** The tweens of one item, by start time. */
export function tweensOf(view, itemId) {
  view._tweensByItem ??= view.tweens.reduce((map, tween) => {
    if (!map.has(tween.itemId)) map.set(tween.itemId, []);
    map.get(tween.itemId).push(tween);
    return map;
  }, new Map());
  return view._tweensByItem.get(itemId) ?? [];
}

/** The item and every group it is inside. */
export function chainOf(view, item) {
  view._byId ??= new Map(view.items.map((entry) => [entry.id, entry]));
  const chain = [item];
  let parent = view._byId.get(item.parentId);
  while (parent && chain.length < 64) {
    chain.push(parent);
    parent = view._byId.get(parent.parentId);
  }
  return chain;
}

/**
 * When the move that is under way at sample `index` started: the earliest start of a place, scale
 * or rotation tween (an entrance too, not an exit) of the item or a group it is in, or null when none runs.
 */
export function moveStartedAt(view, item, index) {
  const time = view.times[index];
  let started = null;
  for (const entry of chainOf(view, item))
    for (const tween of tweensOf(view, entry.id))
      if (tween.kind !== "out" && tween.keys.some((key) => PLACE_KEYS.includes(key))
        && tween.start <= time + 1 / view.fps && tween.end > time && (started === null || tween.start < started)) started = tween.start;
  return started;
}

/** True when the item is hidden just before sample `index` and its move there began no earlier than a frame before it. */
export function startsWithCut(view, item, index) {
  const hidden = index === 0 ? item.samples.opacity[0] > 0.05 : item.samples.opacity[index - 1] <= 0.05;
  const started = moveStartedAt(view, item, index);
  return hidden && started !== null && started >= view.times[index] - 2 / view.fps - 1e-6;
}

/** True while a tween of the item or one of its groups runs at time `t` (text units included). */
export function movingAt(view, item, t, { keys = null } = {}) {
  for (const entry of chainOf(view, item))
    for (const tween of tweensOf(view, entry.id))
      if (t > tween.start + 1e-6 && t < tween.end - 1e-6 && (!keys || tween.keys.some((key) => keys.has(key)))) return true;
  return false;
}

export const isText = (item) => item.kind === "text" && Boolean(String(item.text ?? "").trim());
export const isDecor = (item) => item.role === "decor" || item.role === "background";

/** At sample `index`, the painted shapes covering the frame that tint a playing video under them at DIMMED or more. */
export function tintsAt(view, index) {
  const frame = view.width * view.height;
  const videos = view.items.filter((item) => item.kind === "video" && item.samples.opacity[index] > 0.5);
  if (!videos.length) return [];
  return view.items.filter((item) => {
    if (item.kind === "video" || item.kind === "image" || item.kind === "text" || item.isMask || !item.painted) return false;
    const alpha = item.samples.opacity[index] * (item.paintAlpha ?? 1);
    if (alpha < DIMMED) return false;
    if (area(intersection(visibleBoxAt(view, item, index), { x0: 0, y0: 0, x1: view.width, y1: view.height })) < FULL_FRAME * frame) return false;
    return videos.some((video) => video.z < item.z);
  });
}

/** At sample `index`, a painted shape covering the frame tints a playing video under it at DIMMED or more. */
export const dimmedAt = (view, index) => tintsAt(view, index).length > 0;

// Cached Map<layerId, Layer> per scene.layers array so raw layer lookups stay O(1) even when
// a caller passes a detached ctx.scene or calls a rule directly with view = null.
const layerMaps = new WeakMap();
const speechMaps = new WeakMap();

/** The raw kino scene behind a Check View (or an explicit scene override in `ctx`). */
export function sceneOf(view, ctx) {
  return ctx?.scene ?? ctx?.speechScene ?? view?.scene ?? null;
}

/** The raw kino layers of the scene behind a Check View. */
export function layersOf(view, ctx) {
  return sceneOf(view, ctx)?.layers ?? [];
}

/** O(1) lookup of a raw kino layer by sampled item or layer ID. */
export function layerOf(view, ctx, itemOrId) {
  const id = typeof itemOrId === "string" ? itemOrId : itemOrId?.source?.layerId ?? itemOrId?.id;
  if (!id) return null;
  const scene = sceneOf(view, ctx);
  if (!scene?.layers) return null;
  if (scene === view?.scene && view._layersById) return view._layersById.get(id) ?? null;
  let map = layerMaps.get(scene.layers);
  if (!map) {
    map = new Map(scene.layers.map((layer) => [layer.id, layer]));
    layerMaps.set(scene.layers, map);
  }
  return map.get(id) ?? null;
}

/** Active audio layers with a media source in the scene. */
export function audioLayersOf(view, ctx) {
  const scene = sceneOf(view, ctx);
  if (scene === view?.scene && view?.audioLayers) return view.audioLayers;
  return (scene?.layers ?? []).filter((layer) => layer.type === "audio" && layer.src && layer.enabled !== false);
}

/** The valid {width, height} media size record for an item or layer from `ctx.mediaSizes`, or null. */
export function mediaSizeOf(ctx, itemOrLayer) {
  const src = typeof itemOrLayer === "string" ? itemOrLayer : itemOrLayer?.src;
  const size = src ? ctx?.mediaSizes?.[src] : null;
  return size?.width > 0 && size?.height > 0 ? size : null;
}

/** Document cues for the Check View: honors explicit `ctx` cue arrays, else filters `view.cues`. */
export function cuesOf(view, ctx, kind = "all") {
  if (kind === "marker") return ctx?.cues ?? (view?.cues ?? []).filter((cue) => cue.kind === "marker");
  if (kind === "beat") return ctx?.beatCues ?? (view?.cues ?? []).filter((cue) => cue.kind === "beat" || cue.kind === "onset");
  if (kind === "trigger") return ctx?.triggerCues ?? (view?.cues ?? []).filter((cue) => cue.kind === "marker" || cue.kind === "accent" || cue.kind === "onset" || cue.kind === "beat");
  if (ctx?.triggerCues) return ctx.triggerCues;
  if (ctx?.cues || ctx?.beatCues) return [...(ctx.cues ?? []), ...(ctx.beatCues ?? [])];
  return view?.cues ?? [];
}

/** Synced clip links from `ctx` or the Check View's document. */
export function clipLinksOf(view, ctx) {
  return ctx?.clipLinks ?? view?.clipLinks ?? [];
}

/** Cached Map<layerId, speechEntry> for `ctx.speech`. */
export function speechMapOf(ctx) {
  const list = ctx?.speech;
  if (!Array.isArray(list) || !list.length) return new Map();
  let map = speechMaps.get(list);
  if (!map) {
    map = new Map(list.map((entry) => [entry.layer?.id, entry]));
    speechMaps.set(list, map);
  }
  return map;
}

// ---------------------------------------------------------------- Check View builder

const MAX_EASING_CURVES = 512;
const easingCurves = new Map();
// Whether an easing leaves 0 to 1 (bounce, elastic, overshoot) and whether it is a straight line.
function curveOf(easing, intensity = 50) {
  const key = JSON.stringify([easing, intensity]);
  if (easingCurves.has(key)) return easingCurves.get(key);
  let overshoots = false;
  let straight = true;
  // A fade "wobbles" when its value, kept within 0 to 1, goes back the way it came (bounce, elastic).
  let wobbles = false;
  let highest = 0;
  try {
    for (let step = 1; step < 100; step += 1) {
      const x = step / 100;
      const y = easingAt(easing, x, intensity);
      if (y > 1.002 || y < -0.002) overshoots = true;
      if (Math.abs(y - x) > 0.02) straight = false;
      const kept = Math.max(0, Math.min(1, y));
      if (kept < highest - 0.01) wobbles = true;
      highest = Math.max(highest, kept);
    }
  } catch { straight = false; }
  // Steps are a chosen held-pose rhythm, never the mechanical constant speed linear_motion means.
  if (easing === "steps") straight = false;
  const curve = { overshoots, linear: straight, wobbles };
  if (easingCurves.size >= MAX_EASING_CURVES) easingCurves.delete(easingCurves.keys().next().value);
  easingCurves.set(key, curve);
  return curve;
}

function animationKeys(animation) {
  const keys = new Set([...Object.keys(animation.from ?? {}), ...Object.keys(animation.to ?? {})]);
  if (animation.kind === "effect") return [...keys].map((key) => `effect.${animation.effect}.${key}`);
  if (animation.motionPath) { keys.add("x"); keys.add("y"); }
  if (animation.kind === "hide" || animation.kind === "show") keys.add("visible");
  return [...keys];
}

/** A ranged effect whose values stay the same throughout (a steady glow) changes nothing over its time. */
function steadyEffect(animation) {
  if (animation.kind !== "effect" || animation.behavior) return false;
  try { if (effectDefinition(animation.effect).kind !== "ranged") return false; } catch { return false; }
  return Object.entries(animation.from ?? {}).every(([key, value]) => JSON.stringify(value) === JSON.stringify(animation.to?.[key]));
}

// How long a text animation takes to reach its last unit (the stagger).
function unitSpread(layer, animation, fonts) {
  if (layer.type !== "text" || !(animation.stagger > 0 || animation.delays?.length) || !animation.unit || animation.unit === "layer") return 0;
  let count = 1;
  try { count = textUnits(layoutText(resizeTextLayer(layer, fonts), fonts), animation.unit).length; } catch { count = 1; }
  if (animation.delays?.length || !["forward", "reverse", undefined].includes(animation.order)) return totalUnitDelay(animation, count);
  if (count < 2) return 0;
  try { return Math.max(0, unitDelay(animation, count - 1, count), unitDelay(animation, 0, count)); } catch { return animation.stagger * (count - 1); }
}

// The source layer (and scene) an expanded layer came from, so fixes edit the right one.
function sourceOf(layer, byId, sceneId) {
  if (layer.sceneBackground) return { sceneBackground: true, sceneId, layerId: BACKGROUND_OWNER_ID };
  if (!layer.componentPath && !layer.componentOwnerId) return { layerId: layer.id, sceneId };
  let parent = byId.get(layer.parentId);
  let sourceSceneId = layer.componentSourceSceneId ?? null;
  while (!sourceSceneId && parent) {
    sourceSceneId = parent.componentSourceSceneId ?? null;
    parent = byId.get(parent.parentId);
  }
  if (layer.componentBackground) return { layerId: layer.componentOwnerId, sceneId, componentBackground: true, instanceId: layer.componentOwnerId };
  if (!layer.componentPath) return { layerId: layer.componentOwnerId, sceneId, instanceId: layer.componentOwnerId };
  const sourceLayerId = String(layer.componentPath).split("/").at(-1);
  return { layerId: sourceLayerId, sceneId: sourceSceneId ?? sceneId, instanceId: layer.componentOwnerId, componentPath: layer.componentPath };
}

function sampledUnits(count) {
  if (count <= MAX_UNITS) return [...Array(count).keys()];
  const picks = new Set([0, count - 1]);
  for (let step = 1; step < MAX_UNITS - 1; step += 1) picks.add(Math.round((step * (count - 1)) / (MAX_UNITS - 1)));
  return [...picks].sort((a, b) => a - b);
}

/**
 * The box around the glyphs' own outlines (not the font's line height), in the layer's own space,
 * as {x0, y0, x1, y1}, or null when it draws no line. look zoom crops to it too.
 */
export function inkBox(state, fonts) {
  const layout = layoutText(state, fonts);
  if (!layout.lines.length) return null;
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  const add = (left, top, right, bottom) => {
    x0 = Math.min(x0, left); y0 = Math.min(y0, top); x1 = Math.max(x1, right); y1 = Math.max(y1, bottom);
  };
  for (const line of layout.lines) {
    if (!line.width) continue;
    let drawn = false;
    for (const glyph of line.glyphs ?? []) {
      const bounds = glyph.bounds;
      if (glyph.hidden || !bounds || (!bounds.width && !bounds.height)) continue;
      const left = line.x + glyph.x + bounds.x;
      const top = line.y + (glyph.y ?? 0) + bounds.y;
      add(left, top, left + bounds.width, top + bounds.height);
      drawn = true;
    }
    if (!drawn) add(line.x, line.y - (line.ascent ?? state.fontSize * 0.8), line.x + line.width, line.y + (line.descent ?? state.fontSize * 0.2));
  }
  return Number.isFinite(x0) ? { x0, y0, x1, y1 } : null;
}

function writeSample(samples, index, result) {
  const { box } = result;
  samples.x0[index] = box.x0; samples.y0[index] = box.y0; samples.x1[index] = box.x1; samples.y1[index] = box.y1;
  samples.opacity[index] = result.opacity;
  samples.scale[index] = result.scale;
  samples.turn[index] = Math.atan2(result.matrix[1], result.matrix[0]);
  samples.blur[index] = result.blur;
  samples.luma[index] = result.luma;
  if (samples.colors) samples.colors[index] = result.colors;
  if (samples.textIndex) samples.textIndex[index] = result.textIndex;
  if (samples.lineSet) samples.lineSet[index] = result.lineSet;
}

function writeSubject(item, index, result, time) {
  const box = cutoutSubjectBox(item._layer, time, result.matrix, result.size) ?? { x0: 0, y0: 0, x1: 0, y1: 0 };
  const { subject } = item.samples;
  subject.x0[index] = box.x0; subject.y0[index] = box.y0; subject.x1[index] = box.x1; subject.y1[index] = box.y1;
}

// Stretches of a layer's own clock in which it may change; null when never reusable.
function changeWindows(layer, flat) {
  if (flat.some(loops)) return null;
  const animations = enabledAnimations(layer.animations);
  const strings = layer.type === "text" ? [layer.text, ...animations.map((animation) => animation?.text)] : [];
  const characters = layer.type === "text" ? Math.max(...strings.map((text) => String(text ?? "").length)) + 1 : 0;
  const effectWaits = (effect) => (effect ? Math.max(0, finite(effect.duration)) + Math.max(0, finite(effect.stagger)) * characters : 0);
  const windows = [];
  for (const animation of animations) {
    const start = animation.start ?? 0;
    const length = animation.duration ?? 0;
    if (!Number.isFinite(start) || !Number.isFinite(length)) return null;
    const effects = animation.kind === "change-text" || animation.kind === "counter" ? effectWaits(animation.out) + effectWaits(animation.in) : 0;
    const spread = animation.delays?.length ? Math.max(0, ...animation.delays.map((delay) => finite(delay))) : Math.max(0, finite(animation.stagger)) * characters;
    const waits = spread + effects + Math.max(0, finite(animation.behavior?.overshoot?.settle));
    windows.push({ from: start - STILL_MARGIN, to: start + Math.max(0, length) + waits + STILL_MARGIN, start });
  }
  return windows;
}

function stillKey(layer, windows, time) {
  if (!windows) return null;
  const clock = resolvePlayback(layer, time);
  let key = `${clock.visible ? 1 : 0}${mediaFrameState(layer, clock.time).visible ? 1 : 0}`;
  for (const window of windows) {
    if (clock.time >= window.from && clock.time <= window.to) return null;
    key += clock.time > window.start ? "1" : "0";
  }
  return key;
}

function smearBlur(layer, time, state, scale) {
  try { return smearLength(effectsAt(layer, time), { width: finite(state.width), height: finite(state.height) }) * scale * SMEAR_TO_BLUR; }
  catch { return 0; }
}

function worldBox(matrix, box) {
  const corners = [point(matrix, box.x0, box.y0), point(matrix, box.x1, box.y0), point(matrix, box.x0, box.y1), point(matrix, box.x1, box.y1)];
  return {
    x0: Math.min(...corners.map((c) => c.x)), y0: Math.min(...corners.map((c) => c.y)),
    x1: Math.max(...corners.map((c) => c.x)), y1: Math.max(...corners.map((c) => c.y)),
  };
}

function drawnOf(layer) {
  if (!MODIFIER_LAYER_TYPES.has(layer.type)) return null;
  const penSize = finite(layer.penSize), roughenSize = finite(layer.roughenSize);
  if (!(penSize > 0) && !(roughenSize > 0)) return null;
  return { penSize, penBoil: finite(layer.penBoil), roughenSize, roughenBoil: finite(layer.roughenBoil), lineArt: Boolean(layer.lineArt) };
}

const fillAlpha = (paint, least = false) => {
  if (typeof paint === "string") return (hexRgba(paint)?.[3] ?? 0) / 255;
  if (isGradient(paint)) return Math[least ? "min" : "max"](...paint.stops.map((stop) => (hexRgba(stop.color)?.[3] ?? 0) / 255));
  return 0;
};

// Marks in-place motion on `item.samples.moving` (and particle flicker rates): particle generators,
// stroke trims, path morphs, and per-unit text reveals that animate without moving the layer box.
function markItemMotion(items, tweensByItem, times, rate) {
  const count = times.length;
  for (const item of items) {
    const layer = item._layer;
    const itemTweens = tweensByItem.get(item.id) ?? [];

    // Particle generators: running clock counts as motion, twinkling feeds flashing.
    if (enabledAnimations(layer.animations).some((animation) => animation.kind === "effect" && PARTICLE_LOOKS[animation.effect])) {
      item.samples.moving = new Uint8Array(count);
      item.samples.flickerHz = new Float32Array(count);
      item.samples.flicker = new Float32Array(count);
      let previous = null;
      for (let index = 0; index < count; index += 1) {
        let clock = null;
        try {
          const drawn = effectsAt(layer, times[index]).filter((frame) => PARTICLE_LOOKS[frame.effect.key] && frame.parameters.opacity > 0);
          clock = drawn.map((frame) => frame.time).join(" ") || null;
          for (const frame of drawn) {
            const hz = frame.parameters.flicker > 0 ? PARTICLE_LOOKS[frame.effect.key].flickerHz[1] : 0;
            const strength = frame.parameters.flicker * frame.parameters.opacity;
            if (hz > item.samples.flickerHz[index] || (hz && hz === item.samples.flickerHz[index] && strength > item.samples.flicker[index])) {
              item.samples.flickerHz[index] = hz;
              item.samples.flicker[index] = strength;
            }
          }
        } catch { clock = null; }
        if (clock !== null && previous !== null && clock !== previous && item.samples.opacity[index] >= 0.05) item.samples.moving[index] = 1;
        previous = clock;
      }
    }

    // Stroke drawing on or marching dashes.
    if (strokeWeight(layer) > 0) {
      const trims = itemTweens.filter((tween) => tween.keys.some((key) => TRIM_MOTION_KEYS.has(key)));
      if (trims.length) {
        item.samples.moving ??= new Uint8Array(count);
        for (let index = 0; index < count; index += 1) {
          if (item.samples.opacity[index] >= 0.05 && trims.some((tween) => times[index] > tween.start && times[index] < tween.end)) item.samples.moving[index] = 1;
        }
      }
    }

    // Path morphs / pose keys.
    const morphs = item._flat.filter((animation) => animationKeys(animation).includes("path"));
    if (morphs.length) {
      item.samples.moving ??= new Uint8Array(count);
      for (let index = 0; index < count; index += 1) {
        if (item.samples.opacity[index] >= 0.05 && morphs.some((animation) => times[index] > finite(animation.start)
          && (loops(animation) || times[index] < finite(animation.start) + finite(animation.duration)))) item.samples.moving[index] = 1;
      }
    }

    // Per-letter / per-word opacity reveals (type-on, write-on).
    if (layer.type === "text") {
      const near = (time) => item.samples.opacity[Math.max(0, Math.min(count - 1, Math.round(time * rate)))];
      const reveals = itemTweens.filter((tween) => tween.spread > 0 && tween.unit !== "layer" && tween.keys.includes("opacity")
        && Math.max(near(tween.start), near(tween.end), near(tween.end + 1 / rate)) >= 0.05);
      if (reveals.length) {
        item.samples.moving ??= new Uint8Array(count);
        for (let index = 0; index < count; index += 1) {
          if (reveals.some((tween) => times[index] > tween.start && times[index] < tween.end)) item.samples.moving[index] = 1;
        }
      }
    }
  }
}

/**
 * Builds the kino Check View for one scene of a kino document. `fps` is samples a second
 * (default 30, or 15 for very large scenes). `reuse: false` evaluates every layer at every sample.
 */
export function createCheckView(document, sceneId, { fonts, fps, reuse = true } = {}) {
  const source = document.scenes.find((scene) => scene.id === sceneId);
  if (!source) throw new Error(`Scene ${sceneId} was not found.`);
  const scene = expandComponents(document, sceneId, { fonts });
  const layers = scene.layers.filter((layer) => layer.type !== "audio");
  const duration = Math.max(0.05, finite(scene.duration, 1));
  let rate = fps ?? DEFAULT_FPS;
  if (!fps && layers.length * (Math.floor(duration * rate) + 1) > MAX_EVALUATIONS) rate = 15;
  const count = Math.floor(duration * rate + 1e-6) + 1;
  const times = Array.from({ length: count }, (_, index) => Math.min(duration, index / rate));
  const byId = new Map(scene.layers.map((layer) => [layer.id, layer]));
  const moveIds = (source.moves ?? []).map((entry) => entry.id);
  const madeBy = (layer, animation) => layer.move?.instance ?? moveIds.find((id) => String(animation.id ?? "").startsWith(`${id}.`)) ?? null;
  const carryIds = (source.moves ?? []).filter((entry) => entry.name === "carry").map((entry) => entry.id);
  const isCarry = (animation) => carryIds.some((id) => String(animation.id ?? "").startsWith(`${id}.`));

  // Paint order: parents first, then children, in array order (later draws on top).
  const children = new Map();
  for (const layer of layers) {
    const parent = byId.has(layer.parentId) ? layer.parentId : null;
    if (!children.has(parent)) children.set(parent, []);
    children.get(parent).push(layer);
  }
  const order = isBackgroundEnabled(scene) ? [{ ...backgroundLayer(scene), role: "background", sceneBackground: true }] : [];
  const visit = (parentId, depth) => {
    if (depth > 64) return;
    for (const layer of children.get(parentId) ?? []) { order.push(layer); visit(layer.id, depth + 1); }
  };
  visit(null, 0);

  // Masks: group masks clip siblings above them; standalone masks clip the next sibling.
  const maskOf = new Map();
  const groupMaskOf = new Map();
  const invertedMasks = new Set();
  for (const [parentId, siblings] of children) {
    const parent = byId.get(parentId);
    const groupMask = parent?.isMaskGroup ? siblings.findIndex((layer) => layer.isMask) : -1;
    if (groupMask >= 0) groupMaskOf.set(parentId, siblings[groupMask].id);
    siblings.forEach((layer, index) => {
      if (layer.isMask && maskStyle(layer, groupMask >= 0 ? parent : null).invert) invertedMasks.add(layer.id);
      const mask = groupMask >= 0 && index > groupMask ? siblings[groupMask].id
        : index > 0 && siblings[index - 1].isMask && groupMask < 0 ? siblings[index - 1].id : null;
      if (mask && !invertedMasks.has(mask)) maskOf.set(layer.id, mask);
    });
  }

  const items = order.map((layer, z) => {
    const isTextLayer = layer.type === "text";
    const changes = isTextLayer && hasTextChanges(layer);
    let plan = null;
    if (isTextLayer && !changes) {
      try { plan = textAnimationPlan(layer, fonts); } catch { plan = null; }
      if (plan && !plan.separate) plan = null;
    }
    const clipIds = [];
    let parent = byId.get(layer.parentId);
    while (parent && clipIds.length < 64) {
      if (parent.clipContent && parent.type === "group") clipIds.push(parent.id);
      parent = byId.get(parent.parentId);
    }
    if (maskOf.has(layer.id)) clipIds.push(maskOf.get(layer.id));
    const fill = isFillEnabled(layer) ? layer.fill : null;
    const media = layer.type === "image" || layer.type === "video";
    const flat = flattenAnimations(layer.animations, { enabledOnly: true });
    const keyed = media && flat.some((animation) => animation.kind === "effect" && animation.effect === "color-remover");
    return {
      id: layer.id, name: layer.name ?? layer.id, kind: layer.type === "component" ? "group" : layer.type,
      role: layer.role ?? (layer.componentBackground ? "background" : null),
      perpetual: layer.perpetual === true, sceneCamera: layer.sceneCamera === true, loops: flat.some(loops),
      allowOverlap: layer.allowOverlap === true, blendMode: layer.blendMode ?? "normal", move: layer.move?.instance ?? null,
      overlay: layer.move?.part === "overlay",
      ...(layer.cutoutOf ? { cutoutOf: layer.cutoutOf } : {}),
      ...(layer.cutoutOf && Array.isArray(layer.subjectBox) ? { subjectBox: layer.subjectBox } : {}),
      z, parentId: byId.has(layer.parentId) ? layer.parentId : null, clipIds, maskId: groupMaskOf.get(layer.id) ?? null, isMask: layer.isMask === true,
      ...(invertedMasks.has(layer.id) ? { maskInvert: true } : {}),
      text: isTextLayer ? String(layer.text ?? "") : null, texts: null,
      counter: isTextLayer && hasCounters(layer),
      fontSize: isTextLayer ? finite(layer.fontSize, 48) : null, fontWeight: isTextLayer ? finite(layer.fontWeight, 400) : null,
      fontFamily: isTextLayer ? layer.fontFamily : null, textAlign: isTextLayer ? layer.textAlign : null,
      letterSpacing: isTextLayer ? finite(layer.letterSpacing) : null, textCase: isTextLayer ? layer.textCase ?? "normal" : null,
      sceneBackground: layer.sceneBackground === true,
      fill, painted: media || (fill != null && fillAlpha(fill) > 0.05) || (strokeWeight(layer) > 0),
      opaque: (media && !keyed) || (fill != null && fillAlpha(fill, true) >= 0.5),
      ...(keyed ? { keyed: true } : {}),
      ...(!media && fill != null ? { paintAlpha: fillAlpha(fill, true) } : {}),
      stroke: strokeWeight(layer) > 0 ? { paint: layer.stroke ?? null, width: strokeWeight(layer) } : null,
      ...(drawnOf(layer) ? { drawn: drawnOf(layer) } : {}),
      ...(layer.doodleFrom?.layer ? { doodleFrom: layer.doodleFrom } : {}),
      shadow: layer.shadow ? { blur: finite(layer.shadow.blur), x: finite(layer.shadow.x), y: finite(layer.shadow.y), color: layer.shadow.color ?? null } : null,
      blur: finite(layer.blur), radius: finite(layer.radius),
      restWidth: finite(layer.width), restHeight: finite(layer.height), restX: finite(layer.x), textResize: isTextLayer ? layer.textResize ?? "fixed" : null,
      src: media ? layer.src ?? null : null,
      ...(layer.type === "video" && layer.uiZoom > 1 ? { uiZoom: layer.uiZoom } : {}),
      font: isTextLayer ? fontFacts(layer, fonts) : null, lineSets: isTextLayer ? [] : null,
      source: sourceOf(layer, byId, sceneId),
      samples: {
        x0: new Float32Array(count), y0: new Float32Array(count), x1: new Float32Array(count), y1: new Float32Array(count),
        opacity: new Float32Array(count), scale: new Float32Array(count), blur: new Float32Array(count),
        turn: new Float32Array(count), luma: new Float32Array(count).fill(Number.NaN),
        colors: isTextLayer ? new Array(count) : null,
        textIndex: changes ? new Int16Array(count) : null,
        lineSet: isTextLayer ? new Int16Array(count) : null,
        ...(layer.cutoutOf && Array.isArray(layer.subjectBox)
          ? { subject: { x0: new Float32Array(count), y0: new Float32Array(count), x1: new Float32Array(count), y1: new Float32Array(count) } } : {}),
      },
      _layer: layer, _flat: flat, _plan: plan, _units: plan ? sampledUnits(plan.units.length) : null, _changes: changes,
      _windows: reuse ? changeWindows(layer, flat) : null, _still: new Map(),
      _smear: enabledAnimations(layer.animations).some((animation) => animation?.kind === "effect" && BLUR_KEYS.has(animation.effect)),
    };
  });
  const itemOf = new Map(items.map((item) => [item.id, item]));

  const TOP = { matrix: IDENTITY, alpha: 1, blur: 0, stable: true };
  const NOT_DRAWN = { matrix: IDENTITY, alpha: 0, blur: 0, stable: true };
  for (let index = 0; index < count; index += 1) {
    const time = times[index];
    const drawn = new Map();
    for (const item of items) {
      const layer = item._layer;
      const parent = item.parentId ? (drawn.get(item.parentId) ?? NOT_DRAWN) : TOP;
      const parentWorld = parent.matrix;
      const parentAlpha = parent.alpha;
      const parentBlur = parent.blur;
      const key = stillKey(layer, item._windows, time);
      const still = key === null ? null : item._still.get(key);
      const copied = still && parent.stable ? still.results?.get(parent) : undefined;
      if (copied) {
        writeSample(item.samples, index, copied);
        if (item.samples.subject) writeSubject(item, index, copied, time);
        drawn.set(item.id, copied);
        continue;
      }
      const evaluated = still ?? { units: new Map() };
      if (key !== null && !still) item._still.set(key, evaluated);
      let state;
      if (still) state = still.state;
      else {
        try { state = evaluateLayer(layer, time, { unitIndex: 0, unitCount: 1, fonts }); }
        catch { state = { ...layer, visible: false }; }
        evaluated.state = state;
      }
      if (item._changes) {
        if (!still) evaluated.text = shownTextAt(layer, time, fonts);
        const text = evaluated.text;
        item.texts ??= [];
        let textIndex = item.texts.indexOf(text);
        if (textIndex < 0) { item.texts.push(text); textIndex = item.texts.length - 1; }
        item.samples.textIndex[index] = textIndex;
        state = { ...state, text };
      }
      state = resizeTextLayer(state, fonts);
      let lineSet = 0;
      if (item.lineSets) {
        if (still && evaluated.lineSet !== undefined) lineSet = evaluated.lineSet;
        else {
          let lines = [];
          try { lines = linesOf(state, fonts); } catch { lines = []; }
          const linesKey = JSON.stringify(lines);
          lineSet = item.lineSets.findIndex((entry) => entry.key === linesKey);
          if (lineSet < 0) { item.lineSets.push({ key: linesKey, lines }); lineSet = item.lineSets.length - 1; }
          evaluated.lineSet = lineSet;
        }
      }
      const matrix = multiply(parentWorld, layerMatrix(state));
      const shown = layer.visible !== false && state.visible !== false && parentAlpha > 0;
      const reveal = state.reveal && typeof state.reveal.progress === "number" ? clamp01(state.reveal.progress) : 1;
      let opacity = shown ? parentAlpha * clamp01(state.opacity) * (reveal >= 0.999 ? 1 : reveal) : 0;
      let box = null;
      let scale = Math.sqrt(Math.abs(matrix[0] * matrix[3] - matrix[1] * matrix[2]));
      let fills = [isFillEnabled(state) ? state.fill : null];
      if (item.kind === "text") {
        if (item._plan && shown) {
          let least = 1;
          let leastScale = Infinity;
          const unitFills = [];
          for (const unitIndex of item._units) {
            if (!evaluated.units.has(unitIndex)) {
              try { evaluated.units.set(unitIndex, textAnimationUnitState(item._plan, unitIndex, time)); }
              catch { evaluated.units.set(unitIndex, null); }
            }
            const unitState = evaluated.units.get(unitIndex);
            if (!unitState) continue;
            unitFills.push(isFillEnabled(unitState) ? unitState.fill : null);
            const unitMatrix = multiply(parentWorld, layerMatrix(unitState));
            const unitReveal = unitState.reveal && typeof unitState.reveal.progress === "number" ? clamp01(unitState.reveal.progress) : 1;
            least = Math.min(least, unitState.visible === false ? 0 : clamp01(unitState.opacity) * (unitReveal >= 0.999 ? 1 : unitReveal));
            leastScale = Math.min(leastScale, Math.sqrt(Math.abs(unitMatrix[0] * unitMatrix[3] - unitMatrix[1] * unitMatrix[2])));
            const ink = inkBox(unitState, fonts);
            if (ink) {
              const unitBox = worldBox(unitMatrix, ink);
              box = box ? { x0: Math.min(box.x0, unitBox.x0), y0: Math.min(box.y0, unitBox.y0), x1: Math.max(box.x1, unitBox.x1), y1: Math.max(box.y1, unitBox.y1) } : unitBox;
            }
          }
          opacity = parentAlpha * least;
          if (Number.isFinite(leastScale)) scale = leastScale;
          if (unitFills.length) fills = unitFills;
        }
        if (!box) {
          const ink = inkBox(state, fonts);
          box = ink ? worldBox(matrix, ink) : worldBox(matrix, { x0: 0, y0: 0, x1: finite(state.width), y1: finite(state.height) });
        }
      } else box = worldBox(matrix, { x0: 0, y0: 0, x1: finite(state.width), y1: finite(state.height) });
      const rgba = item.kind !== "image" && item.kind !== "video" && isFillEnabled(state) ? hexRgba(state.fill) : null;
      const result = {
        matrix,
        alpha: shown ? parentAlpha * clamp01(state.opacity) * (reveal >= 0.999 ? 1 : reveal) : 0,
        blur: parentBlur + Math.max(0, finite(state.blur)) + (item._smear && shown ? smearBlur(layer, time, state, scale) : 0),
        box, opacity: item.isMask ? 0 : opacity, scale,
        colors: item.samples.colors ? [...new Set(fills.flatMap(paintColors))] : null,
        luma: rgba ? luminance(rgba) : Number.NaN,
        textIndex: item.samples.textIndex ? item.samples.textIndex[index] : 0,
        lineSet,
        size: { width: finite(state.width), height: finite(state.height) },
        stable: key !== null && parent.stable,
      };
      if (result.stable) (evaluated.results ??= new Map()).set(parent, result);
      writeSample(item.samples, index, result);
      if (item.samples.subject) writeSubject(item, index, result, time);
      drawn.set(item.id, result);
    }
  }

  const tweens = [];
  const tweensByItem = new Map();
  const effects = [];
  const behaviors = [];
  const retimes = [];
  for (const item of items) {
    const layer = item._layer;
    const flat = item._flat;
    const sourceLayer = item.source.componentPath
      ? document.scenes.find((entry) => entry.id === item.source.sceneId)?.layers.find((entry) => entry.id === item.source.layerId) : null;
    const sourceFlat = sourceLayer ? flattenAnimations(sourceLayer.animations, { enabledOnly: true }) : null;
    flat.forEach((animation, position) => {
      if (!animation || animation.kind === "composed") return;
      const start = finite(animation.start);
      const length = Math.max(0, finite(animation.duration));
      const end = start + length;

      // Record effects, shake behaviors, and speed retimes (including blurs/edges skipped as tweens).
      if (animation.kind === "effect" && typeof animation.effect === "string") {
        let kind = null;
        try { kind = effectDefinition(animation.effect).kind; } catch { /* unknown effect: its window only */ }
        const hold = animation.keepStill ?? "both";
        const holdBefore = kind === "ranged" && ["start", "both"].includes(hold);
        const holdAfter = kind === "value" || (kind === "ranged" && ["end", "both"].includes(hold));
        effects.push({ itemId: item.id, animationId: animation.id ?? null, name: animation.name ?? null, effect: animation.effect, start, end, holdBefore, holdAfter, from: animation.from ?? {}, to: animation.to ?? {} });
      }
      for (const kind of ["wiggle", "oscillate"]) {
        const spec = animation.behavior?.[kind];
        if (!spec) continue;
        const behaviorKeys = new Set([...Object.keys(animation.from ?? {}), ...Object.keys(animation.to ?? {})]);
        const amount = Math.max(0, ...["x", "y"].map((key) => Math.abs(typeof spec.amount === "number" ? (behaviorKeys.has(key) || !behaviorKeys.size ? spec.amount : 0) : finite(spec.amount?.[key]))));
        if (amount > 0) behaviors.push({ itemId: item.id, animationId: animation.id ?? null, kind, start, end, amount, rate: kind === "wiggle" ? finite(spec.rate, 2) : 1 / Math.max(1e-3, finite(spec.period, 1)), decay: finite(spec.decay, 0) });
      }
      if (animation.kind !== "effect" && Number.isFinite(animation.to?.speed)) {
        retimes.push({ itemId: item.id, start, end, from: Number.isFinite(animation.from?.speed) ? animation.from.speed : null, to: animation.to.speed });
      }

      // Motion/visual tweens (sound, speed, drawn-only blur/edge effects, and steady ranged effects aside).
      const keys = animationKeys(animation);
      if (keys.every((key) => key === "volume" || key === "speed" || key === "lowpass" || key === "highpass")) return;
      if (animation.kind === "effect" && DRAWN_ONLY_EFFECTS.has(animation.effect)) return;
      if (steadyEffect(animation)) return;
      const spread = unitSpread(layer, animation, fonts);
      const easing = animation.easing ?? "smooth";
      const intensity = Number.isInteger(animation.intensity) ? animation.intensity : 50;
      const curve = length > 0 ? curveOf(easing, intensity) : { overshoots: false, linear: false, wobbles: false };
      const tween = {
        id: animation.id, itemId: item.id, name: animation.name ?? animation.id, keys, start, end: end + spread, duration: length,
        fromKeys: Object.keys(animation.from ?? {}), toKeys: Object.keys(animation.to ?? {}),
        kind: ["in", "out"].includes(animation.kind) ? animation.kind : animation.preset?.mode === "in" || animation.preset?.mode === "out" ? animation.preset.mode : animation.kind ?? "custom",
        easing, intensity, overshoots: curve.overshoots, linear: curve.linear, wobbles: curve.wobbles,
        unit: animation.unit ?? "layer", spread, stagger: finite(animation.stagger), textClip: Boolean(animation.textClip), preset: animation.preset?.id ?? null,
        delays: animation.delays?.length ? animation.delays.map((delay) => finite(delay)) : null,
        discrete: animation.discrete?.type ?? null, counter: animation.kind === "counter",
        move: madeBy(layer, animation), handoff: isCarry(animation),
        source: { animationId: sourceFlat?.[position]?.id ?? (item.source.componentPath ? null : animation.id), layerId: item.source.layerId, sceneId: item.source.sceneId },
      };
      tweens.push(tween);
      if (!tweensByItem.has(item.id)) tweensByItem.set(item.id, []);
      tweensByItem.get(item.id).push(tween);
    });
  }

  markItemMotion(items, tweensByItem, times, rate);

  // A text that the layout wraps gets the widths that would change its breaks (text_wrap's fix).
  for (const item of items) {
    if (!item.lineSets) continue;
    item.lineSets = item.lineSets.map((entry) => entry.lines);
    if (!item.lineSets.some((lines) => lines.some((line) => line.soft))) continue;
    try { item.wrapWidths = wrapWidths(item._layer, fonts); } catch { item.wrapWidths = null; }
  }

  const directItems = new Map();
  for (const item of items) {
    if (item.source?.layerId && !item.source?.componentPath && !item.source?.instanceId && !directItems.has(item.source.layerId)) {
      directItems.set(item.source.layerId, item);
    }
    delete item._layer; delete item._flat; delete item._plan; delete item._units;
    delete item._changes; delete item._windows; delete item._still; delete item._smear;
  }

  const rawLayers = source.layers ?? [];
  const layersById = new Map(rawLayers.map((layer) => [layer.id, layer]));
  const audioLayers = rawLayers.filter((layer) => layer.type === "audio" && layer.src && layer.enabled !== false);

  return {
    width: finite(scene.width, 1920), height: finite(scene.height, 1080), duration, fps: rate, times,
    sceneId, sceneName: source.name ?? sceneId,
    scene: source,
    cues: Array.isArray(document.cues) ? document.cues : [],
    clipLinks: Array.isArray(document.clipLinks) ? document.clipLinks : [],
    sources: Array.isArray(document.sources) ? document.sources : [],
    audioLayers,
    videoType: document.videoType ?? null, rhythm: document.rhythm ?? null,
    background: scene.backgroundEnabled === false ? null : scene.background ?? null,
    audio: scene.layers.some((layer) => layer.type === "audio" || (layer.type === "video" && finite(layer.volume, 1) > 0)),
    items, tweens, effects, behaviors, retimes, assertions: Array.isArray(source.assertions) ? source.assertions : [],
    rests: Array.isArray(source.rests) ? source.rests : [],
    moves: (source.moves ?? []).filter((entry) => Array.isArray(entry.tags)).map((entry) => ({
      id: entry.id, name: entry.name, tags: entry.tags, settings: entry.settings ?? {},
      start: finite(entry.start, 0), end: finite(entry.end, duration),
      ...(entry.trigger ? { trigger: entry.trigger } : {}),
    })),
    itemOf: (id) => itemOf.get(id),
    _byId: itemOf,
    _layersById: layersById,
    _directItems: directItems,
    _tweensByItem: tweensByItem,
  };
}

/** Compatibility alias for createCheckView. */
export const kinoTimeline = createCheckView;
