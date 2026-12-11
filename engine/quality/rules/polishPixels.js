import { drawnSize, readableRuns, readingTexts, sec, shownShare } from "../analysis.js";
import { area, boxAt, chainOf, fillColorsAt, hexRgba, intersection, itemById, longestRun, luminance, overlapArea, roundBox } from "../checkView.js";
import { coveredAt } from "../techniques.js";
import { coveringItems } from "../pixels.js";
import { frameShare, freeSpot, importantPictures, padded, percent, pictureShown, samplesIn, shifted, spanOf } from "./polishShared.js";

// The frame's brightness as the eye sees it (gamma-encoded luma, 0 to 1) at pixel x, y.
const lumaAt = (frame, x, y) => {
  const at = (y * frame.width + x) * 4;
  return (0.299 * frame.pixels[at] + 0.587 * frame.pixels[at + 1] + 0.114 * frame.pixels[at + 2]) / 255;
};

// ---------------------------------------------------------------- text_on_busy

const BUSY_WIDTH = 384;
// A pixel whose brightness jumps by this much to its right or lower neighbor is an edge.
const EDGE_STEP = 0.08;
// Over this share of edge pixels behind a text, the background is busy (fine UI, text, foliage
// in sharp focus). Measured on a trailer and the golden scenes.
export const BUSY_SHARE = 0.16;
// Over a picture set in the frame (a phone, a card) the bar is lower: what crowds the words there
// is its frame line and the small detail of its screen.
const INSET_SHARE = 0.02;

/** The share (0 to 1) of edge pixels in `box` (frame pixels) of a rendered frame. */
export function edgeShare(frame, box, modelWidth) {
  const k = frame.width / modelWidth;
  const x0 = Math.max(0, Math.floor(box.x0 * k));
  const y0 = Math.max(0, Math.floor(box.y0 * k));
  const x1 = Math.min(frame.width - 1, Math.ceil(box.x1 * k));
  const y1 = Math.min(frame.height - 1, Math.ceil(box.y1 * k));
  let edges = 0;
  let total = 0;
  for (let y = y0; y < y1; y += 1) {
    for (let x = x0; x < x1; x += 1) {
      const here = lumaAt(frame, x, y);
      const step = Math.max(Math.abs(lumaAt(frame, x + 1, y) - here), Math.abs(lumaAt(frame, x, y + 1) - here));
      total += 1;
      if (step >= EDGE_STEP) edges += 1;
    }
  }
  return total ? edges / total : 0;
}

// Measures how busy a rendered frame is behind `box` for `item`, applying the lower inset bar when
// an inset picture (phone, card) sits underneath it.
function measureTextBusy(model, frame, item, index, box) {
  const around = padded(box, 0.15 * drawnSize(model, item));
  const size = area(box);
  const inset = size ? importantPictures(model, 0.03).find((picture) => picture.z < item.z && pictureShown(model, picture, index)
    && frameShare(model, boxAt(picture, index)) < 0.7 && overlapArea(boxAt(picture, index), box) >= 0.15 * size) ?? null : null;
  const share = edgeShare(frame, inset ? intersection(around, boxAt(inset, index)) : around, model.width);
  const limit = inset ? INSET_SHARE : BUSY_SHARE;
  return { share, limit, inset, ratio: share / limit };
}

// The texts that move together: the parts of one move (the chunks of one caption), else the text.
const partsOf = (texts, item) => (item.move ? texts.filter((text) => text.move === item.move) : [item]);

// The frames a calm place search reads: the start, middle and end of each part's longest readable
// stretch ([{part, index}]), or null when there are none or too many.
function calmChecks(model, item, texts) {
  const checks = [];
  for (const part of partsOf(texts, item)) {
    const run = longestRun(readableRuns(model, part));
    if (!run) continue;
    for (const share of [0.15, 0.5, 0.85]) checks.push({ part, index: Math.round(run.from + share * (run.to - run.from)) });
  }
  return !checks.length || checks.length > 60 ? null : checks;
}

/**
 * The fix for text over busy detail: the nearest place in the safe area where every part of the
 * text (all chunks of one caption) sits over calm pixels (under 80% of the bar) at the start,
 * middle and end of each readable stretch, clear of the other texts; else a plate sized to the
 * text, dark under light letters and light under dark ones. Null when neither is safe.
 */
function calmFix(model, item, texts, { frameAt }) {
  const parts = partsOf(texts, item);
  const others = texts.filter((text) => !parts.includes(text));
  const checks = calmChecks(model, item, texts);
  if (!checks) return null;
  const frames = checks.map(({ index }) => frameAt(index));
  const calm = (dx, dy) => checks.every(({ part, index }, position) => !frames[position] || measureTextBusy(model, frames[position], part, index, shifted(boxAt(part, index), dx, dy)).ratio < 0.8);
  const gap = Math.max(4, Math.round(0.25 * drawnSize(model, item)));
  const insets = importantPictures(model, 0.03).filter((picture) => picture.z < item.z);
  const obstaclesAt = (index) => [...others.filter((text) => text.samples.opacity[index] >= 0.05),
    ...insets.filter((picture) => pictureShown(model, picture, index) && frameShare(model, boxAt(picture, index)) < 0.7)].map((entry) => boxAt(entry, index));
  const spot = freeSpot(model, parts, { gap, obstaclesAt, allowed: calm });
  if (spot) return {
    kind: "group",
    changes: parts.map((part) => ({ kind: "move", itemId: part.id, dx: Math.round(spot.dx), dy: Math.round(spot.dy) })),
    auto: true,
    why: `moved ${Math.round(Math.hypot(spot.dx, spot.dy))}px to a calm place${parts.length > 1 ? ` with its ${parts.length - 1} other parts` : ""}`,
  };
  if (parts.some((part) => part.parentId)) return null;
  const plates = parts.map((part) => {
    const run = longestRun(readableRuns(model, part));
    if (!run) return null;
    const index = Math.round((run.from + run.to) / 2);
    const box = boxAt(part, index);
    const size = drawnSize(model, part);
    const color = hexRgba(fillColorsAt(part, index)[0] ?? "#ffffff") ?? [255, 255, 255, 255];
    const light = luminance(color) >= 0.4;
    return {
      kind: "plate",
      itemId: part.id,
      box: { x0: Math.round(box.x0 - 0.35 * size), y0: Math.round(box.y0 - 0.2 * size), x1: Math.round(box.x1 + 0.35 * size), y1: Math.round(box.y1 + 0.2 * size) },
      fill: light ? "#0D0D0F" : "#F5F5F2",
      opacity: light ? 0.78 : 0.86,
      radius: Math.round(0.22 * size),
    };
  });
  if (plates.some((plate) => !plate)) return null;
  return { kind: "group", changes: plates, auto: true, why: `no calm place, so a ${plates[0].fill === "#0D0D0F" ? "dark" : "light"} plate under ${plates.length > 1 ? `its ${plates.length} parts` : "it"}` };
}

export async function textOnBusy(model, ctx) {
  if (!ctx.renderFrames) return [];
  const texts = readingTexts(model);
  const picks = new Map();
  for (const item of texts) {
    const list = [...readableRuns(model, item)].sort((a, b) => b.length - a.length).slice(0, 2);
    for (const run of list) {
      const index = Math.round((run.from + run.to) / 2);
      if (!picks.has(index)) picks.set(index, []);
      picks.get(index).push({ item, run });
    }
  }
  if (!picks.size) return [];
  const indexes = [...picks.keys()].sort((a, b) => a - b).slice(0, 80);
  // The same frames the contrast check renders: the texts left out, so what is behind them shows.
  const hide = [...texts.map((item) => item.id), ...coveringItems(model, texts)];
  const frames = await ctx.renderFrames(indexes.map((index) => model.times[index]), { width: Math.min(BUSY_WIDTH, model.width), hide });
  const worst = new Map();
  indexes.forEach((index, position) => {
    const frame = frames[position];
    if (!frame) return;
    for (const { item, run } of picks.get(index)) {
      const { share, limit, inset, ratio } = measureTextBusy(model, frame, item, index, boxAt(item, index));
      const best = worst.get(item.id);
      if (!best || ratio > best.share / best.limit) worst.set(item.id, { item, index, run, share, limit, inset });
    }
  });
  const busy = [...worst.values()].filter(({ share, limit }) => share >= limit);
  // The frames every calm place search reads, drawn in one call: one call a text took 2.3 s
  // (its footage read and its script layers drawn again each time), 43 s for 19 texts.
  const searched = busy.filter(({ item }) => !(item.role === "caption" && !item.move));
  const calmTimes = [...new Set(searched.flatMap(({ item }) => (calmChecks(model, item, texts) ?? []).map(({ index }) => model.times[index])))];
  const calmFrames = new Map();
  if (calmTimes.length) {
    const drawn = await ctx.renderFrames(calmTimes, { width: Math.min(BUSY_WIDTH, model.width), hide });
    calmTimes.forEach((time, position) => calmFrames.set(time, drawn[position]));
  }
  const findings = [];
  for (const { item, index, run, share, limit, inset } of busy) {
    const hint = { kind: "hint", text: `Move ${ctx.name(item)} to a calm part of the frame${inset ? ` beside ${ctx.name(inset)}, not across it` : ""}, blur or dim what is behind it, or give it a solid plate. A shadow does not fix it.` };
    findings.push({
      rule: "text_on_busy", severity: "warn", itemId: item.id, otherId: inset?.id, ...spanOf(model, run), bbox: roundBox(boxAt(item, index)),
      measured: `${percent(share)} edge pixels behind it${inset ? ` where it crosses ${ctx.name(inset)}` : ""}`, required: `under ${percent(limit)}`,
      message: `${ctx.name(item)} sits over ${inset ? `${ctx.name(inset)} (its frame and screen detail)` : "busy detail"} at ${sec(model.times[index])}s; the words fight the picture.`,
      fix: item.role === "caption" && !item.move
        ? { kind: "hint", text: "Run add_captions again with box:\"#000000B8\" (a plate behind every caption), or position:\"top\" if the top is calm." }
        : calmFix(model, item, texts, { frameAt: (idx) => calmFrames.get(model.times[idx]) }) ?? hint,
    });
  }
  return findings;
}

// ---------------------------------------------------------------- small_on_empty

const EMPTY_WIDTH = 96;
const EMPTY_STEP = 0.75;
const EMPTY_CONTENT = 0.25;
const EMPTY_FOOTAGE = 0.4;

/** The share (0 to 1) of a rendered frame that is not its one most common flat color. */
export function contentShare(frame) {
  const counts = new Map();
  const total = frame.width * frame.height;
  const keyAt = (pixel) => ((frame.pixels[pixel * 4] >> 4) << 8) | ((frame.pixels[pixel * 4 + 1] >> 4) << 4) | (frame.pixels[pixel * 4 + 2] >> 4);
  for (let pixel = 0; pixel < total; pixel += 1) counts.set(keyAt(pixel), (counts.get(keyAt(pixel)) ?? 0) + 1);
  let top = 0;
  let key = 0;
  for (const [entry, value] of counts) if (value > top) { top = value; key = entry; }
  const center = [(key >> 8) & 15, (key >> 4) & 15, key & 15].map((value) => value * 16 + 8);
  let flat = 0;
  for (let pixel = 0; pixel < total; pixel += 1) {
    const at = pixel * 4;
    if (Math.abs(frame.pixels[at] - center[0]) <= 20 && Math.abs(frame.pixels[at + 1] - center[1]) <= 20 && Math.abs(frame.pixels[at + 2] - center[2]) <= 20) flat += 1;
  }
  return 1 - flat / total;
}

// The pictures shown at a sample: video, or images that are not just a small logo (a logo on a
// flat color is a logo sting, not an empty frame).
function picturesAt(model, index) {
  const shown = model.items.filter((item) => (item.kind === "video" || item.kind === "image") && !item.isMask && !["logo", "background"].includes(item.role)
    && item.samples.opacity[index] >= 0.3 && !coveredAt(model, item, index));
  const images = shown.filter((item) => item.kind === "image");
  const imageShare = images.reduce((sum, item) => sum + frameShare(model, boxAt(item, index)), 0);
  return shown.some((item) => item.kind === "video") || images.length >= 3 || imageShare >= 0.05 ? shown : [];
}

// The share of the frame the largest picture shown fills, inside its groups and masks.
function largestPicture(model, index) {
  let best = 0;
  for (const item of picturesAt(model, index)) best = Math.max(best, shownShare(model, item, index) * area(boxAt(item, index)) / (model.width * model.height));
  return best;
}

export async function smallOnEmpty(model, ctx) {
  if (!ctx.renderFrames) return [];
  const step = samplesIn(model, EMPTY_STEP);
  const candidates = [];
  for (let index = 0; index < model.times.length; index += step)
    if (picturesAt(model, index).length && largestPicture(model, index) < 0.5) candidates.push(index);
  if (!candidates.length) return [];
  const chosen = candidates.slice(0, 120);
  const frames = new Map();
  // A frame another rule already rendered within half a step serves (the contrast frames
  // leave the texts out, which changes little here); the rest are rendered small.
  const near = ctx.renderFrames.nearest;
  for (const index of chosen) {
    const found = near?.(model.times[index], EMPTY_STEP / 2);
    if (found) frames.set(index, found);
  }
  const missing = chosen.filter((index) => !frames.has(index));
  if (missing.length) {
    const rendered = await ctx.renderFrames(missing.map((index) => model.times[index]), { width: Math.min(EMPTY_WIDTH, model.width), hide: [] });
    missing.forEach((index, position) => { if (rendered[position]) frames.set(index, rendered[position]); });
  }
  const empty = new Map();
  for (const index of chosen) {
    if (!frames.has(index)) continue;
    const share = contentShare(frames.get(index));
    // Footage pillarboxed on a flat frame reads as empty even at a third of it.
    const limit = picturesAt(model, index).some((item) => item.kind === "video") ? EMPTY_FOOTAGE : EMPTY_CONTENT;
    if (share < limit) empty.set(index, { share, limit });
  }
  // The picture to grow at a sample: the outermost holder (a card, a group) of the largest
  // picture, short of a full-frame group.
  const holderAt = (index) => {
    const pictures = picturesAt(model, index);
    const largest = pictures.reduce((best, item) => (!best || area(boxAt(item, index)) > area(boxAt(best, index)) ? item : best), null);
    const holder = largest ? chainOf(model, largest).filter((entry) => frameShare(model, boxAt(entry, index)) < 0.9).at(-1) ?? largest : null;
    // Loose pictures in one full-frame group (a ring or a field of tiles) count as that group.
    return holder?.parentId && !chainOf(model, holder).slice(1).some((entry) => frameShare(model, boxAt(entry, index)) < 0.9) ? itemById(model, holder.parentId) : holder;
  };
  const stretches = [];
  for (const index of [...empty.keys()].sort((a, b) => a - b)) {
    const last = stretches.at(-1);
    const holder = holderAt(index);
    if (last && index - last.to <= step && last.holder === holder) last.to = index;
    else stretches.push({ from: index, to: index, holder });
  }
  const findings = [];
  for (const { from, to, holder } of stretches) {
    const length = (to - from) / model.fps + EMPTY_STEP;
    if (length < 1.5) continue;
    const middle = [...empty.keys()].filter((index) => index >= from && index <= to).reduce((best, index) => (empty.get(index).share < empty.get(best).share ? index : best));
    const { share, limit } = empty.get(middle);
    const grow = Math.max(1.2, Math.min(3, Math.sqrt(0.6 / Math.max(0.02, share))));
    const name = holder ? ctx.name(holder) : "it";
    const hint = { kind: "hint", text: `If the empty frame is not the design: scale ${name} up about ${Math.round(grow * 10) / 10}x and crop to the subject, set it in a scene (device-in-scene, split-screen beside another shot), move the camera on it (slow-push, parallax), or give the frame its own color or texture. If the space is designed (a lone product on black), waive_check small_on_empty with why.` };
    findings.push({
      rule: "small_on_empty", severity: "warn", itemId: holder?.id, at: sec(model.times[from]), until: sec(Math.min(model.duration, model.times[to] + EMPTY_STEP)),
      measured: `${percent(share)} of the frame has anything in it`, required: `${percent(limit)} or more, or something behind it`,
      message: `From ${sec(model.times[from])}s for ${sec(length)}s, ${holder ? ctx.name(holder) : "the picture"} is a small island on a flat empty frame (${percent(share)} of the frame has anything in it).`,
      fix: hint,
    });
  }
  return findings;
}

// ---------------------------------------------------------------- render_artifact

const SPLIT_EFFECTS = ["rgb-shift"];
const ARTIFACT_WIDTH = 96;
const ARTIFACT_SHARE = 0.03;

/** The share (0 to 1) of a frame in loud, flat saturated color: a channel near full, another near 0. */
export function slabShare(frame) {
  const total = frame.width * frame.height;
  let loud = 0;
  for (let pixel = 0; pixel < total; pixel += 1) {
    const at = pixel * 4;
    const values = [frame.pixels[at], frame.pixels[at + 1], frame.pixels[at + 2]];
    if (Math.max(...values) >= 190 && Math.min(...values) <= 40) loud += 1;
  }
  return loud / total;
}

// The update that softens an RGB split to 40% of its amount, or null when its animation is not found.
// Not automatic: a split is a look someone chose; softening or deleting it is a creative choice.
function softenSplit(model, effect) {
  const amount = Number(effect.to?.amount);
  if (!effect.animationId || !Number.isFinite(amount)) return null;
  return { kind: "animation", animationId: effect.animationId, itemId: effect.itemId, properties: { to: { ...effect.to, amount: Math.round(amount * 40) / 100 } }, auto: false, why: "softens the split to 40%" };
}

export async function renderArtifact(model, ctx) {
  if (!ctx.renderFrames) return [];
  // A split shorter than 0.3 s (a quick fade of one) passes too fast to read as a slab.
  const splits = (model.effects ?? []).filter((entry) => SPLIT_EFFECTS.includes(entry.effect) && entry.end - entry.start >= 0.3 && itemById(model, entry.itemId));
  if (!splits.length) return [];
  // For each split: a frame just before it (the picture's own colors) and two while it runs (usually strongest late).
  const plan = splits.slice(0, 8).map((effect) => ({
    effect,
    before: Math.max(0, effect.start - 0.1),
    during: [0.5, 0.8].map((share) => effect.start + share * (effect.end - effect.start)),
  }));
  const times = [...new Set(plan.flatMap((entry) => [entry.before, ...entry.during]))].sort((a, b) => a - b);
  const frames = await ctx.renderFrames(times, { width: Math.min(ARTIFACT_WIDTH, model.width), hide: [] });
  const shareAt = new Map(times.map((time, position) => [time, frames[position] ? slabShare(frames[position]) : 0]));
  const findings = [];
  for (const { effect, before, during } of plan) {
    const base = shareAt.get(before);
    let worst = { share: 0, time: during[0] };
    for (const time of during) if (shareAt.get(time) - base > worst.share) worst = { share: shareAt.get(time) - base, time };
    if (worst.share < ARTIFACT_SHARE) continue;
    const item = itemById(model, effect.itemId);
    findings.push({
      rule: "render_artifact", severity: "warn", itemId: item.id, at: sec(worst.time), until: sec(effect.end),
      measured: `${percent(worst.share)} of the frame in flat saturated color the picture does not have`, required: `under ${percent(ARTIFACT_SHARE)}`,
      message: `The ${effect.effect} on ${ctx.name(item)} draws flat saturated slabs over ${percent(worst.share)} of the frame at ${sec(worst.time)}s; they read as a glitch in the render, not a color split.`,
      fix: softenSplit(model, effect) ?? { kind: "hint", text: `Lower the split's amount, keep it to a few frames, or apply it to a smaller layer; look mode:"frame" t:${sec(worst.time)} shows it.` },
    });
  }
  return findings;
}
