// word_load (a taste warning in a promo or ad, advice in other videos): too many words to read over
// the whole edit, kino's texts and the footage's own lettering together. It came from a 40 s trailer
// the owner rejected with "so much text to read in such little time". Measured on that cut with the
// text reader (lines 2.5% of the frame tall or more, read twice a second): text on 79% of its frames,
// 11.6 readable words a frame on average, 9.2 new words a second, up to 72 words in one frame (a
// recorded UI panel). The promos the owner holds as the bar (an editor app launch, a screen recorder
// launch, a generative video reel) measured 0 to 0.43 new words a second. reading_time judges each
// text alone and text_load the texts shown together; this rule counts every word on screen.
//
// Two measures:
//   new words a second   words that come on screen (a text becoming readable, a footage line not
//                        seen in the last JOIN_SECONDS), over any WINDOW_SECONDS window.
//   words in one frame   the readable words on screen at once.
// Budgets (BUDGETS): over 2 new words a second across 5 s, or over 12 words in one frame. An
// explainer, or an edit led by captions (caption texts readable for 30% of it or more), reads more:
// 3.5 a second and 24 at once (captions follow speech at 2.5 to 3 words a second).
//
// Counted: reading texts drawn at the readable size (type_min's floor), a logo aside; footage lines
// the burned-text reader already read on the file at that moment (ctx.burnedText[src].words,
// backend/footage/burned-text.mjs; nothing is read here), drawn LINE_FLOOR of the frame's shorter
// side tall or more with their middle on the frame, and outside a screen recording only the lines that
// read as words (burned.js readsAsWords: lit windows and road dashes read as "Iill" or "11" are
// footage texture, not words). A line whose numbers tick (a counter, a timer, a frame number: "Rendering frame 8 of 432")
// is one line: its tick key (burned.js, digits as one 0) in the same place, or a text layer's own words with another
// number, joins it, so its words are new once. A file not read yet is left out and a note says
// the count is partial (the backend reads it in the background). Script layers draw their own text,
// which kino cannot read: a note says so.
import { drawnSize, readableFloor, readableRuns, readingTexts, sec } from "../analysis.js";
import { boxAt } from "../model.js";
import { coveredAt } from "../techniques.js";
import { mediaFrameState } from "../../playback.js";
import { tickKey, wordCount, wordsKey } from "../../footage/burned.js";
import { screenLettering } from "./footage.js";

export const BUDGETS = Object.freeze({ plain: { rate: 2, frame: 12 }, relaxed: { rate: 3.5, frame: 24 } });
const WINDOW_SECONDS = 5;
// A line or text seen again within this time is not new (the reader missing a line on one frame, a cut back).
const JOIN_SECONDS = 0.5;
// A footage line drawn this share of the frame's shorter side tall or more is readable (the share the trailer was measured at).
const LINE_FLOOR = 0.025;
// Caption texts readable for this share of the video make it captions-led.
const CAPTIONS_LED = 0.3;
const WARN_TYPES = new Set(["promo", "ad"]);
const RELAXED_TYPES = new Set(["explainer"]);
const SHOWN = 0.5;
const LISTED = 3;

const FIX = "Hold fewer words longer: cut lines the picture or the voice already says, show one line at a time, and crop UI text out of recordings (a detail crop on the part that matters).";

// The string a text shows at a sample (a Change text shows one of its texts).
function textAt(item, index) {
  const shown = item.samples.textIndex?.[index];
  return item.texts && shown != null ? item.texts[shown] : item.text;
}

// The frame read nearest file second `second`, within the read's step, or null.
function frameNear(frames, second, step) {
  let low = 0, high = frames.length - 1;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (frames[middle].t < second) low = middle + 1; else high = middle;
  }
  const near = [frames[low - 1], frames[low]].filter(Boolean).sort((a, b) => Math.abs(a.t - second) - Math.abs(b.t - second))[0];
  return near && Math.abs(near.t - second) <= step ? near : null;
}

// The picture's rectangle inside a video layer's box: drawn at its own shape, centered, when the file's size is known.
function pictureIn(box, size) {
  const width = box.x1 - box.x0, height = box.y1 - box.y0;
  if (!(size?.width > 0 && size?.height > 0)) return { x: box.x0, y: box.y0, width, height };
  const scale = Math.min(width / size.width, height / size.height);
  return { x: box.x0 + (width - size.width * scale) / 2, y: box.y0 + (height - size.height * scale) / 2, width: size.width * scale, height: size.height * scale };
}

// Keys for "a line of `what` in the same place of the file": the place on a grid (25 across,
// 40 down) and on the same grid shifted half a cell, on each axis alone and both, so two reads of one
// line whose middle moved a few pixels (a number gaining a digit) share a key even across a cell edge.
function placeKeys(src, across, down, words) {
  const keys = [];
  for (const shiftX of [0, 0.5]) for (const shiftY of [0, 0.5]) keys.push(`p:${src}:${Math.floor(across * 25 + shiftX + 0.5)}:${Math.floor(down * 40 + shiftY + 0.5)}:${words}`);
  return keys;
}

/**
 * Every STEP-th sample: the readable words on screen, as [{keys, words, from, label}] (keys: what
 * makes it the same words as before; label: what the message names), the clips not read yet, and
 * whether captions lead the edit.
 */
function wordsOnScreen(model, ctx, step) {
  const floor = readableFloor(model).body;
  const lineFloor = LINE_FLOOR * Math.min(model.width, model.height);
  const texts = readingTexts(model).filter((item) => item.role !== "logo" && drawnSize(model, item) + 0.5 >= floor).map((item) => {
    const readable = new Uint8Array(model.times.length);
    for (const run of readableRuns(model, item)) readable.fill(1, run.from, run.to + 1);
    return { item, readable };
  });
  const scene = ctx.scene ?? ctx.speechScene;
  const videos = [];
  const unread = [];
  for (const item of model.items) {
    if (item.kind !== "video" || item.isMask || !item.src || item.source?.componentPath) continue;
    if (!item.samples.opacity.some((value) => value >= SHOWN)) continue;
    const read = ctx.burnedText?.[item.src];
    const layer = scene?.layers?.find((entry) => entry.id === item.source?.layerId);
    if (!Array.isArray(read?.words) || !layer) { unread.push(ctx.name(item)); continue; }
    const size = ctx.mediaSizes?.[item.src];
    if (read.words.length) videos.push({ item, layer, frames: read.words, step: Math.max(0.25, Number(read.step) || 0.25), size, screen: screenLettering(layer, size ?? {}) });
  }
  const samples = [];
  for (let index = 0; index < model.times.length; index += step) {
    const shown = [];
    for (const { item, readable } of texts) {
      if (!readable[index] || coveredAt(model, item, index)) continue;
      const said = textAt(item, index);
      const words = wordCount(said);
      // The same words on any layer, or the same layer's words with another number (a text that counts up is one line).
      if (words) shown.push({ keys: [`t:${wordsKey(said)}`, `t:${item.id}:${tickKey(said)}`], words, from: item, label: ctx.name(item) });
    }
    for (const { item, layer, frames, step: readStep, size, screen } of videos) {
      if (item.samples.opacity[index] < SHOWN || item.samples.blur[index] > 2 || coveredAt(model, item, index)) continue;
      const second = mediaFrameState(layer, model.times[index]).sourceTime;
      const frame = frameNear(frames, second, readStep);
      if (!frame?.lines?.length) continue;
      const picture = pictureIn(boxAt(item, index), size);
      for (const [across, down, tall, words, key, shaped, tick] of frame.lines) {
        // Stroke texture read as letters (lit windows, road dashes) is no word, except in a screen recording, whose lettering is its content.
        if (shaped === 0 && !screen) continue;
        const x = picture.x + across * picture.width, y = picture.y + down * picture.height;
        if (x < 0 || y < 0 || x > model.width || y > model.height || tall * picture.height < lineFloor) continue;
        // The same words, a line of as many words in the same place of the file (the reader reads a letter differently on the next frame), or the same words in that place with other numbers (a counter is one line).
        shown.push({ keys: [`f:${key}`, ...placeKeys(item.src, across, down, words), ...(tick ? placeKeys(item.src, across, down, `d${tick}`) : [])], words, from: item, label: `${ctx.name(item)} (file ${sec(second)} s)` });
      }
    }
    samples.push({ index, shown });
  }
  const captioned = samples.filter((sample) => sample.shown.some((entry) => entry.from.role === "caption")).length;
  return { samples, unread: [...new Set(unread)], captionsLed: samples.length > 0 && captioned >= CAPTIONS_LED * samples.length };
}

// The largest contributors by layer, "name 30, name (file 4.2 s) 8", and the largest one's layer id.
function topOf(entries) {
  const byLayer = new Map();
  for (const entry of entries) {
    const kept = byLayer.get(entry.from.id) ?? { label: entry.label, words: 0 };
    kept.words += entry.words;
    byLayer.set(entry.from.id, kept);
  }
  const sorted = [...byLayer].sort((a, b) => b[1].words - a[1].words);
  const listed = sorted.slice(0, LISTED).map(([, { label, words }]) => `${label} ${words}`).join(", ");
  return { text: sorted.length > LISTED ? `${listed} and ${sorted.length - LISTED} more` : listed, itemId: sorted[0]?.[0] ?? null };
}

const total = (shown) => shown.reduce((sum, entry) => sum + entry.words, 0);

/** word_load: too many words to read, from kino's texts and the footage (new words a second over 5 s, words in one frame). */
export function wordLoad(model, ctx) {
  const step = Math.max(1, Math.round(model.fps / 10));
  const { samples, unread, captionsLed } = wordsOnScreen(model, ctx, step);
  const scripts = model.items.filter((item) => item.kind === "script").length;
  if (scripts) ctx.note(`word_load: kino cannot read the words ${scripts === 1 ? "a script layer draws" : `${scripts} script layers draw`}, so they are not counted.`);
  if (unread.length) ctx.note(`word_load: the words in ${unread.slice(0, 3).join(", ")}${unread.length > 3 ? ` and ${unread.length - 3} more` : ""} are not read yet, so the count is partial (the text reader reads clips in the background, on a Mac).`);
  if (!samples.length) return [];

  const relaxed = RELAXED_TYPES.has(model.videoType) || captionsLed;
  const budget = relaxed ? BUDGETS.relaxed : BUDGETS.plain;
  const kind = RELAXED_TYPES.has(model.videoType) ? `an ${model.videoType}` : captionsLed ? "an edit led by captions" : "this edit";
  // A warning in a promo or ad (with no videoType set, a video with a logo layer); advice in other videos.
  const promo = model.videoType ? WARN_TYPES.has(model.videoType) : model.items.some((item) => item.role === "logo");
  const severity = promo ? "warn" : "info";
  const partial = unread.length ? ` (partial: ${unread.length} clip${unread.length === 1 ? "" : "s"} not read yet)` : "";
  const findings = [];

  // New words at each sample: an entry none of whose keys was on screen in the last JOIN_SECONDS.
  const seen = new Map();
  const fresh = samples.map(({ index, shown }) => {
    const time = model.times[index];
    const entries = [];
    const now = new Set();
    for (const entry of shown) {
      const known = entry.keys.some((key) => seen.get(key) >= time - JOIN_SECONDS - 1e-6 || now.has(key));
      entry.keys.forEach((key) => now.add(key));
      if (!known) entries.push(entry);
    }
    for (const key of now) seen.set(key, time);
    return { time, entries, words: total(entries) };
  });

  // New words a second over any 5 s window.
  let best = null;
  let from = 0, sum = 0;
  for (let to = 0; to < fresh.length; to += 1) {
    sum += fresh[to].words;
    while (fresh[to].time - fresh[from].time >= WINDOW_SECONDS - 1e-6) { sum -= fresh[from].words; from += 1; }
    if (!best || sum > best.sum) best = { sum, from, to };
  }
  const rate = best ? best.sum / WINDOW_SECONDS : 0;
  if (rate > budget.rate) {
    const start = fresh[best.from].time;
    const top = topOf(fresh.slice(best.from, best.to + 1).flatMap((sample) => sample.entries));
    findings.push({
      rule: "word_load", severity, itemId: top.itemId, at: sec(start), until: sec(Math.min(model.duration, start + WINDOW_SECONDS)),
      measured: `${best.sum} new words in ${WINDOW_SECONDS} s from ${sec(start)} s (${sec(rate)} a second)${partial}`,
      required: `at most ${budget.rate} new words a second over any ${WINDOW_SECONDS} s in ${kind}`,
      message: `Too much to read from ${sec(start)} s: ${best.sum} new words in ${WINDOW_SECONDS} s (${sec(rate)} a second, budget ${budget.rate}). Most from: ${top.text}.`,
      fix: { kind: "hint", text: FIX },
    });
  }

  // Most words in one frame.
  let busiest = samples[0];
  for (const sample of samples) if (total(sample.shown) > total(busiest.shown)) busiest = sample;
  const most = total(busiest.shown);
  if (most > budget.frame) {
    const time = model.times[busiest.index];
    const over = samples.filter((sample) => total(sample.shown) > budget.frame).length;
    const top = topOf(busiest.shown);
    findings.push({
      rule: "word_load", severity, itemId: top.itemId, at: sec(time),
      measured: `${most} readable words at once at ${sec(time)} s; over ${budget.frame} for ${sec((over * step) / model.fps)} s in all${partial}`,
      required: `at most ${budget.frame} readable words on screen at once in ${kind}`,
      message: `${most} words to read at once at ${sec(time)} s (budget ${budget.frame}): ${top.text}.`,
      fix: { kind: "hint", text: FIX },
    });
  }
  return findings;
}
