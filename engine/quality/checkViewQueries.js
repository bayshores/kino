// Pure query, geometry, color, tween, and kino-scene accessor helpers for the kino Check View.
// Re-exported by engine/quality/checkView.js (the single public Check View entry module).
//
// A Check View is the quality checker's unified view of one kino scene:
//   { width, height, duration, fps, times,          fps = samples a second; times[i] = i / fps
//     sceneId, sceneName, scene, cues, clipLinks, sources, audioLayers,
//     videoType, rhythm: {bpm, offset} | null, background: paint | null, audio: boolean,
//     items: [Item], tweens: [Tween], assertions: [Assertion], rests: [Rest], moves: [Move],
//     effects: [{itemId, animationId, name, effect, start, end, holdBefore, holdAfter, from, to}],
//     behaviors: [{itemId, animationId, kind, start, end, amount, rate, decay}],
//     retimes: [{itemId, start, end, from, to}] }
//   `effects` lists every effect animation (engine/effects/catalog.js keys such as zoom-blur,
//   snow or rgb-shift), and `retimes` every Speed animation of a clip (`to` is the speed it
//   reaches; 0 freezes it). The technique finder (techniques.js) reads them.
// An Item is one thing drawn (a text, shape, image, video or group):
//   { id, name, kind, role, perpetual, sceneCamera, loops, allowOverlap, blendMode, move, overlay,
//     z, parentId, clipIds, maskId, isMask, maskInvert?, cutoutOf?, subjectBox?,
//     text, texts, counter, fontSize, fontWeight, fontFamily, textAlign, letterSpacing, textCase,
//     fill, painted, opaque, keyed?, paintAlpha?, stroke, drawn?, doodleFrom?, sceneBackground,
//     shadow: {blur, x, y, color} | null, blur, radius, restWidth, restHeight, restX, textResize,
//     source, src, uiZoom?, font, lineSets, wrapWidths?,
//     samples: { x0, y0, x1, y1, opacity, scale, blur, turn, luma, colors, textIndex, lineSet,
//                moving?, flickerHz?, flicker?, subject? } }
//   `drawn` (shape and path layers with a pen or a roughen) is {penSize, penBoil, roughenSize,
//   roughenBoil, lineArt}: the hand-drawn look the drawn rules (rules/drawn.js) read.
//   `doodleFrom` (a doodle around a layer) is {kind, seed, pad, layer, box: [left, top, right, bottom]}:
//   what it was drawn around, and that box then.
//   `clipIds` are the groups that clip it and the mask over it; `maskId` (a mask group only) is
//   the group's own mask. visibleBoxAt clips the box by both. A mask with `maskInvert` true
//   shows its layers everywhere but itself: it is in no clipIds and clips no box.
//   `move` is the ID of the move (engine/blocks/move.js) that made the layer, or null.
//   Text items carry (engine/quality/textFacts.js): `font` {family, weight, style, drawnFamily,
//   drawnWeight, drawnStyle, sameFamily}, the face asked for and the one drawn; `lineSets`
//   [[{text, width, soft}]] with `samples.lineSet` (an index into it per time), where its lines
//   break (`soft`: the layout wrapped there); `wrapWidths` {oneLine, balanced, lines} for a text
//   that wraps; and `restX`, `textResize`, its own x and sizing mode.
//   Each sample array has one value per time. The box (x0, y0) to (x1, y1) is in frame pixels:
//   for text it is the ink of its lines, otherwise the layer's box. `opacity` is what the eye
//   gets (0 when hidden, times every parent's opacity). `scale` is the size it is drawn at
//   (1 = its own size). `turn` is its world rotation in radians (-pi to pi). `textIndex` says
//   which of `texts` is shown (text that changes over time). `colors` (text) lists the solid
//   colors its fill is drawn with at each time, after fill animations. `moving` (1 or 0 per
//   time) is 1 where the item's picture moves by itself in its box (particles, stroke trims,
//   path morphs, per-unit text reveals). `flickerHz` is the fastest rate in Hz at which parts
//   twinkle by themselves, and `flicker` (0 to 1) is how strongly they twinkle.
// A Tween is one animation of an item:
//   { id, itemId, name, keys, start, end, duration, kind: "in" | "out" | "custom", easing,
//     intensity, overshoots, linear, wobbles, unit, spread, stagger, textClip, preset, delays,
//     discrete, counter, source, move, handoff, fromKeys, toKeys }
//   `handoff` is true for a carry's animations (speed_jump leaves the join into one alone).
//   `keys` are all the values it animates; `fromKeys` and `toKeys` are the ones its From and To
//   set (a value missing from To ends on the layer's own value).
//   `spread` is the time from the first text unit starting to the last (0 for a whole layer).
//   `overshoots` is true when the easing curve leaves 0 to 1 (bounce, elastic, overshoot).
//   `wobbles` is true when the curve, kept within 0 to 1, goes back the way it came (a fade flickers).

const PLACE_KEYS = ["x", "y", "scaleX", "scaleY", "rotation"];
// Footage behind a full-frame tint this dark or darker is wallpaper, not a shot.
const DIMMED = 0.35;
const FULL_FRAME = 0.9;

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

/**
 * True when the item is hidden just before sample `index` and its move there began no earlier than
 * a frame before it: a shot cut in already moving, rather than moving after it came on.
 */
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

/** Saved source material from `ctx` or the Check View's document, or null when unset. */
export function sourcesOf(view, ctx) {
  return ctx?.sources ?? view?.sources ?? null;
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
