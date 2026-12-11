// `look`: rendered frames for the agent. Every image comes from the export renderer, so the
// agent sees the same pixels a final render has. Frames are cached by content, in memory and on
// disk, so asking again costs milliseconds.
// Pure planning/caching lives in look-plan.mjs; Canvas2D compositing lives in look-canvas.mjs.
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { createCanvas, loadImage } from "@napi-rs/canvas";
import { point } from "../../engine/geometry.js";
import { checkPictures } from "../check-pictures.mjs";
import { exportScene, renderStills } from "../export.mjs";
import { sceneShutterOptions, shutterFps } from "../../engine/previewBlur.js";
import { PREVIEW_FPS, PREVIEW_QUALITY, previewSize, stillKeyScene } from "../preview-segments.mjs";
import { renderContentKey } from "../render-segment-cache.mjs";
import { graphicsCacheInput } from "../render-devices.mjs";
import { coverImage } from "./judge.mjs";
import {
  BOARD_INK, BOARD_ROW, BOARD_WIDTH, CHANGED_PROBES, FRAME_RATE, FRAMES_MOST,
  PAGE_PIXELS, PAGE_WIDTH, PAGES_MOST, RENDERER_VERSION, REVIEW_EDGE, REVIEW_PAGE_WIDTH,
  REVIEW_ROWS, REVIEW_THUMB, SEAM_EDGE, SEAM_MERGE, SEAM_OFFSETS, SHEET_FRAMES,
  SOURCE_EDGE, SOURCE_EDGE_RANGE, STRIP_TILES, TILE_LONG_EDGE, TIMES_MOST, VERSUS_EDGE,
  ZOOM_EDGE, columnsFor, createFrameCache, evenTimes, everyFrame, everyNth, gridCells,
  gridText, hash, layerBounds, leftOutCall, probeTimes, reviewColumns, sceneKey, seamTimes,
  sheetTimes, spanPicks, spansOfFlags, tileSize, timesEdge, timesLabel, timesPlan, timesTile,
  trimOutPictures,
} from "./look-plan.mjs";
import {
  buildReviewThumb, changedPixels, composeBoardImage, composeClipsImage, composeReviewPages,
  composeSheet, composeSourceImage, drawGrid,
} from "./look-canvas.mjs";

export {
  BOARD_INK, BOARD_ROW, BOARD_WIDTH, CHANGED_PROBES, FRAME_RATE, FRAMES_MOST,
  PAGE_PIXELS, PAGE_WIDTH, PAGES_MOST, RENDERER_VERSION, REVIEW_EDGE, REVIEW_PAGE_WIDTH,
  REVIEW_ROWS, REVIEW_THUMB, SEAM_EDGE, SEAM_MERGE, SEAM_OFFSETS, SHEET_FRAMES,
  SOURCE_EDGE, SOURCE_EDGE_RANGE, STRIP_TILES, TILE_LONG_EDGE, TIMES_MOST, VERSUS_EDGE,
  ZOOM_EDGE, changedPixels, createFrameCache, evenTimes, everyFrame, everyNth, gridCells,
  gridText, layerBounds, leftOutCall, probeTimes, reviewColumns, sceneKey, sheetTimes,
  spanPicks, spansOfFlags, tileSize, timesEdge, timesLabel, timesPlan, timesTile, trimOutPictures,
};

const CHANGED_PIXELS = 8;
const STILLS_MOST = 600;

/**
 * The renderer behind every look. `cache` is a createFrameCache; `outDirectory` is where the
 * finished images are written so the agent (and you) can open them by path.
 */
export function createLook({ cache, outDirectory, mediaRoot, renderSettings }) {
  let saved = 0;
  let trimming = null;
  const scriptProblems = new Set();

  function noteScriptProblems(sentences) {
    for (const sentence of sentences) if (scriptProblems.size < 8) scriptProblems.add(sentence);
  }

  async function frameKey(prepared, time, width, height, render) {
    const shutter = sceneShutterOptions(prepared.scene);
    const options = {
      format: "png", time: Math.min(time, prepared.scene.duration), width, ...(height ? { height } : {}),
      ...(shutter.shutterAngle ? { ...shutter, fps: shutterFps(prepared.scene) } : {}),
    };
    const keyScene = stillKeyScene(prepared.scene, options.time, { fps: shutter.shutterAngle ? shutterFps(prepared.scene) : undefined });
    const contentKey = await renderContentKey(keyScene, options, {
      fonts: prepared.fonts, mediaRoot, scope: prepared.scene.id, graphics: graphicsCacheInput(render.graphics),
    });
    return { options, key: hash(`${RENDERER_VERSION}\n${sceneKey(keyScene, prepared.fonts)}\n${contentKey}\npreview-blur`).slice(0, 40) };
  }

  async function frame(prepared, time, width, height, { signal } = {}) {
    const render = renderSettings?.() ?? {};
    const { options, key } = await frameKey(prepared, time, width, height, render);
    const cached = await cache.get(key);
    if (cached) return { key, png: cached, cached: true };
    const output = await exportScene(prepared.scene, options, { mediaRoot, fonts: prepared.fonts, render, previewBlur: true, signal, checkCache: checkPictures });
    const failed = (output.warnings ?? []).filter((warning) => warning.code === "script-layer-error").map((warning) => warning.message);
    if (failed.length) noteScriptProblems(failed);
    else await cache.set(key, output.buffer);
    return { key, png: output.buffer, cached: false };
  }

  async function frames(prepared, times, width, height) {
    const render = renderSettings?.() ?? {};
    const found = [];
    const missing = new Map();
    for (const time of times) {
      const { options, key } = await frameKey(prepared, time, width, height, render);
      const png = missing.has(key) ? null : await cache.get(key);
      found.push({ key, png, cached: Boolean(png), time: options.time });
      if (!png && !missing.has(key)) missing.set(key, options.time);
    }
    if (missing.size === 1) {
      const [[key, time]] = missing;
      const drawn = await frame(prepared, time, width, height);
      for (const entry of found) if (entry.key === key) entry.png = drawn.png;
    } else if (missing.size) {
      const stills = await renderStills(prepared.scene, [...missing.values()], { width, ...(height ? { height } : {}), mediaRoot, fonts: prepared.fonts, render, previewBlur: true, shutter: sceneShutterOptions(prepared.scene) });
      const keys = [...missing.keys()];
      for (const [index, still] of stills.entries()) {
        if (still.warnings?.length) noteScriptProblems(still.warnings);
        else await cache.set(keys[index], still.buffer);
        for (const entry of found) if (entry.key === keys[index]) entry.png = still.buffer;
      }
    }
    return found.map(({ key, png, cached }) => ({ key, png, cached }));
  }

  async function save(projectId, mode, buffer) {
    const directory = path.join(outDirectory, encodeURIComponent(projectId));
    await mkdir(directory, { recursive: true, mode: 0o700 });
    const file = path.join(directory, `${mode}-${hash(buffer).slice(0, 12)}.png`);
    await writeFile(file, buffer, { mode: 0o600 });
    if (saved++ % 50 === 0) trimming ??= trimOutPictures(outDirectory).catch(() => {}).finally(() => { trimming = null; });
    return file;
  }

  return {
    frame,
    frames,
    frameKey: async (prepared, time, width) => (await frameKey(prepared, time, width, undefined, renderSettings?.() ?? {})).key,
    save,
    takeWarnings() {
      const sentences = [...scriptProblems];
      scriptProblems.clear();
      return sentences;
    },

    async frameImage(prepared, { time, width }) {
      const rendered = await frame(prepared, time, width);
      return { png: rendered.png, frames: [{ time, key: rendered.key, width }] };
    },

    async sheetImage(prepared, { times, longEdge = TILE_LONG_EDGE, labels, columns }) {
      const tile = tileSize(prepared.scene, longEdge);
      const drawn = await frames(prepared, times, tile.width);
      const tiles = times.map((time, index) => ({ ...drawn[index], time, label: labels?.[index] ?? `${index + 1} · ${time}s` }));
      const png = await composeSheet(tiles, { columns: columns ?? columnsFor(tiles.length, tile), tile });
      return { png, frames: tiles.map(({ time, key }) => ({ time, key, width: tile.width })), tile };
    },

    async timesImages(prepared, times, { longEdge, width, crop = null, labels } = {}) {
      const scene = prepared.scene;
      const edge = width || longEdge ? longEdge : timesEdge(times.length, scene, crop);
      const { tile, scale } = timesTile(scene, crop, { longEdge: edge, width });
      const plan = timesPlan(times.length, tile);
      const chosen = times.slice(0, plan.shown);
      const renderWidth = Math.max(2, Math.round(scene.width * scale));
      const renderHeight = crop ? Math.max(2, Math.round(scene.height * scale)) : undefined;
      const labelMost = timesLabel(scale, Boolean(crop));
      const drawn = await frames(prepared, chosen, renderWidth, renderHeight);
      const tiles = chosen.map((time, index) => ({ ...drawn[index], time, label: labels?.[index] ?? `${time}s`, ...(crop ? { crop } : {}) }));
      const pages = [];
      for (let first = 0; first < tiles.length; first += plan.perPage) {
        const chunk = tiles.slice(first, first + plan.perPage);
        const png = await composeSheet(chunk, { columns: Math.min(plan.columns, chunk.length), tile, labelMost });
        pages.push({ png, frames: chunk.map(({ time, key, label }) => ({ time, key, width: renderWidth, label, ...(crop ? { height: renderHeight, crop, tile, labelMost } : {}) })) });
      }
      return { pages, tile, plan };
    },

    layerCrop(prepared, layer, times) {
      let box = null;
      for (const time of times) {
        const bounds = layerBounds(prepared, layer, time);
        if (!(bounds.right - bounds.left >= 1 && bounds.bottom - bounds.top >= 1)) continue;
        box = box ? { left: Math.min(box.left, bounds.left), top: Math.min(box.top, bounds.top), right: Math.max(box.right, bounds.right), bottom: Math.max(box.bottom, bounds.bottom) } : bounds;
      }
      if (!box) throw new Error(`Layer ${layer.id} is outside the scene at every one of those times, so there is nothing to crop to. Look at the frames without layer.`);
      const x = Math.floor(box.left), y = Math.floor(box.top);
      return { x, y, width: Math.max(1, Math.ceil(box.right) - x), height: Math.max(1, Math.ceil(box.bottom) - y), sceneWidth: prepared.scene.width };
    },

    async tilesImage(tiles, { tile, columns }) {
      return { png: await composeSheet(tiles, { columns: columns ?? columnsFor(tiles.length, tile), tile }), tile };
    },

    clipsImage: composeClipsImage,

    async drawAhead(prepared, times, { longEdge = TILE_LONG_EDGE, seams = false } = {}) {
      const all = seams ? seamTimes(prepared, times).times : times;
      const unique = [...new Set(all)];
      const width = tileSize(prepared.scene, seams ? SEAM_EDGE : longEdge).width;
      for (let index = 0; index < unique.length; index += STILLS_MOST) await frames(prepared, unique.slice(index, index + STILLS_MOST), width);
    },

    async seamImage(prepared, cuts) {
      const { times, labels } = seamTimes(prepared, cuts);
      const tile = tileSize(prepared.scene, SEAM_EDGE);
      const drawn = await frames(prepared, times, tile.width);
      const png = await composeSheet(times.map((time, index) => ({ ...drawn[index], time, label: labels[index] })), { columns: SEAM_OFFSETS.length, tile });
      return { png, tile };
    },

    async scenesImage(entries, { longEdge = TILE_LONG_EDGE, columns } = {}) {
      const tile = tileSize(entries[0].prepared.scene, longEdge);
      const tiles = [];
      for (const entry of entries) {
        const rendered = await frame(entry.prepared, entry.time, tile.width);
        tiles.push({ ...rendered, time: entry.time, label: entry.label });
      }
      const png = await composeSheet(tiles, { columns: columns ?? columnsFor(tiles.length, tile), tile });
      return { png, frames: tiles.map(({ time, key }) => ({ time, key, width: tile.width })), tile };
    },

    async zoomImage(prepared, { layer, time, size = ZOOM_EDGE, frameWidth = 480, maxEdge = 1280, grid = false }) {
      const scene = prepared.scene;
      const { at, matrix, xs, ys, left, top, right, bottom } = layerBounds(prepared, layer, time);
      if (!(right - left >= 1 && bottom - top >= 1)) throw new Error(`Layer ${layer.id} is outside the scene at ${time}s, so there is nothing to zoom into. Look at a frame instead.`);
      const longEdge = Math.max(right - left, bottom - top);
      const detail = Math.max(size / longEdge, Math.min(frameWidth, scene.width) / scene.width);
      const scale = Math.min(2, detail, 4096 / Math.max(scene.width, scene.height), maxEdge / longEdge);
      const renderWidth = Math.max(2, Math.round(scene.width * scale));
      const rendered = await frame(prepared, time, renderWidth, Math.max(2, Math.round(scene.height * scale)));
      const image = await loadImage(rendered.png);
      const realScale = image.width / scene.width;
      const x = Math.max(0, Math.floor(left * realScale));
      const y = Math.max(0, Math.floor(top * realScale));
      const width = Math.max(1, Math.min(image.width, Math.ceil(right * realScale)) - x);
      const height = Math.max(1, Math.min(image.height, Math.ceil(bottom * realScale)) - y);
      const canvas = createCanvas(width, height);
      const context = canvas.getContext("2d");
      context.drawImage(image, x, y, width, height, 0, 0, width, height);
      let gridBox = null;
      const ownWidth = at.width ?? 0, ownHeight = at.height ?? 0;
      if (grid && ownWidth > 0 && ownHeight > 0) {
        gridBox = { width: ownWidth, height: ownHeight, ...gridCells(ownWidth, ownHeight) };
        drawGrid(context, gridBox, (lx, ly) => { const p = point(matrix, lx, ly); return { x: p.x * realScale - x, y: p.y * realScale - y }; }, width, height);
      }
      return {
        png: canvas.toBuffer("image/png"), grid: gridBox, frames: [{ time, key: rendered.key, width: renderWidth }],
        crop: { x: Math.round(x / realScale), y: Math.round(y / realScale), width: Math.round(width / realScale), height: Math.round(height / realScale), scale: Number(realScale.toFixed(2)) },
        layerSize: { width: Math.round(Math.abs((at.width ?? 0) * (at.scaleX ?? 1))), height: Math.round(Math.abs((at.height ?? 0) * (at.scaleY ?? 1))) },
        clipped: Math.min(...xs) < -0.5 || Math.min(...ys) < -0.5 || Math.max(...xs) > scene.width + 0.5 || Math.max(...ys) > scene.height + 0.5,
      };
    },

    async versusImage(rows, { longEdge = VERSUS_EDGE } = {}) {
      const tile = tileSize(rows[0].prepared.scene, longEdge);
      const tiles = [];
      for (const row of rows) {
        const rendered = await frame(row.prepared, row.time, tile.width);
        tiles.push({ ...rendered, label: row.editLabel });
        tiles.push({ png: row.still ? await coverImage(row.still, tile, "image/png") : createCanvas(tile.width, tile.height).toBuffer("image/png"), label: row.refLabel });
      }
      const png = await composeSheet(tiles, { columns: tile.height > tile.width ? 4 : 2, tile });
      return { png, tile };
    },

    async compareImage(before, after, { times, longEdge = TILE_LONG_EDGE, beforeLabel, afterLabel }) {
      const tile = tileSize(after.scene, longEdge);
      const tiles = [];
      const differing = [];
      for (const time of times) {
        const [old, current] = await Promise.all([frame(before, time, tile.width), frame(after, time, tile.width)]);
        if (old.key === current.key || (await changedPixels(old.png, current.png)) < CHANGED_PIXELS) continue;
        differing.push(time);
        tiles.push({ ...old, label: `${beforeLabel} · ${time}s` }, { ...current, label: `${afterLabel} · ${time}s` });
        if (differing.length === 6) break;
      }
      if (!tiles.length) return { png: null, differing };
      return { png: await composeSheet(tiles, { columns: 2, tile }), differing, tile };
    },

    sourceImage: (source, result, options) => composeSourceImage(source, result, { ...options, renderFrame: frame }),
    boardImage: (rows) => composeBoardImage(rows, { renderFrame: frame }),

    async reviewFrame(prepared, time, longEdge = REVIEW_EDGE) {
      const tile = tileSize(prepared.scene, Math.min(longEdge, Math.max(prepared.scene.width, prepared.scene.height)));
      const rendered = await frame(prepared, time, tile.width, tile.height);
      const { thumb, digest } = await buildReviewThumb(rendered.png);
      return { png: rendered.png, key: rendered.key, thumb, width: tile.width, height: tile.height, digest };
    },

    reviewPages: (prepared, entries, options = {}) => composeReviewPages(prepared, entries, { ...options, renderFrame: frame }),

    async endsLikeness(prepared) {
      const size = tileSize(prepared.scene, TILE_LONG_EDGE);
      const [first, last] = await frames(prepared, [0, Math.max(0, prepared.scene.duration - 0.05)], size.width);
      if (!first?.png || !last?.png) return null;
      const total = size.width * size.height;
      return Math.round((1 - Math.min(total, await changedPixels(first.png, last.png)) / total) * 100) / 100;
    },

    async changedImage(prepared, previous, { before, sceneName } = {}) {
      const preparedFor = typeof prepared === "function" ? prepared : async () => prepared;
      const changed = [];
      const remembered = [];
      let tile = null;
      for (const entry of previous.frames) {
        const current = await preparedFor(entry);
        if (!current) continue;
        tile ??= entry.tile ?? tileSize(current.scene, TILE_LONG_EDGE);
        const rendered = await frame(current, entry.time, entry.width, entry.height);
        const old = rendered.key === entry.key ? null : await cache.get(entry.key);
        if (rendered.key === entry.key || (old && (await changedPixels(old, rendered.png)) < CHANGED_PIXELS)) { remembered.push(entry); continue; }
        const label = entry.label ?? `${entry.time}s`;
        changed.push({ ...rendered, time: entry.time, width: entry.width, label, scene: entry.scene, ...(entry.crop ? { crop: entry.crop } : {}) });
        remembered.push({ ...entry, key: rendered.key });
      }

      const spans = [];
      if (before && !previous.frames.some((entry) => entry.crop)) {
        const groups = new Map();
        for (const entry of previous.frames) if (!groups.has(entry.scene ?? "")) groups.set(entry.scene ?? "", entry);
        for (const entry of groups.values()) {
          const [old, current] = await Promise.all([before(entry), preparedFor(entry)]);
          if (!old || !current) continue;
          const size = tileSize(current.scene, TILE_LONG_EDGE);
          const { times, step, last } = probeTimes(current.scene.duration);
          const [olds, news] = [await frames(old, times, size.width), await frames(current, times, size.width)];
          const flags = [];
          for (let index = 0; index < times.length; index += 1) {
            flags.push(olds[index].key !== news[index].key && (await changedPixels(olds[index].png, news[index].png)) >= CHANGED_PIXELS);
          }
          for (const span of spansOfFlags(times, flags, step, last)) spans.push({ ...span, entry, current, size });
        }
      }
      const inSpan = (item, span) => item.scene === span.entry.scene && item.time >= span.from - 1e-6 && item.time <= span.to + 1e-6;
      if (!spans.some((span) => !changed.some((item) => inSpan(item, span)))) {
        if (!changed.length) return { png: null, changed: [], labels: [], frames: remembered };
        const png = await composeSheet(changed, { columns: columnsFor(changed.length, tile), tile, labelMost: previous.frames[0]?.labelMost });
        return { png, changed: changed.map((entry) => entry.time), labels: changed.map((entry) => entry.label), frames: remembered };
      }

      const order = [...new Set(previous.frames.map((entry) => entry.scene ?? ""))];
      const items = [
        ...spans,
        ...changed.filter((item) => !spans.some((span) => inSpan(item, span))).map((item) => ({ from: item.time, to: item.time, item, entry: { scene: item.scene } })),
      ].sort((a, b) => order.indexOf(a.entry.scene ?? "") - order.indexOf(b.entry.scene ?? "") || a.from - b.from);
      const limit = Math.min(FRAMES_MOST, Math.max(SHEET_FRAMES, previous.frames.filter((entry) => !entry.extra).length));
      const { picks, left } = spanPicks(items, limit);
      const tiles = [];
      const added = [];
      const byScene = new Map();
      for (const pick of picks) {
        if (pick.item) continue;
        const key = pick.entry.scene ?? "";
        if (!byScene.has(key)) byScene.set(key, []);
        byScene.get(key).push(pick);
      }
      for (const group of byScene.values()) {
        const { current, size } = group[0];
        const drawn = await frames(current, group.map((pick) => pick.time), size.width);
        group.forEach((pick, index) => {
          const name = sceneName?.(pick.entry);
          pick.drawn = drawn[index];
          pick.label = `${name ? `${name} · ` : ""}${pick.time}s in ${pick.from}-${pick.to}s`;
          pick.plain = `${name ? `${name} · ` : ""}${pick.time}s`;
          pick.width = size.width;
        });
      }
      for (const pick of picks) {
        if (pick.item) { tiles.push(pick.item); continue; }
        tiles.push({ ...pick.drawn, time: pick.time, width: pick.width, label: pick.label });
        added.push({ time: pick.time, key: pick.drawn.key, width: pick.width, label: pick.plain, extra: true, ...(pick.entry.scene !== undefined ? { scene: pick.entry.scene } : {}) });
      }
      const png = await composeSheet(tiles, { columns: columnsFor(tiles.length, tile), tile, labelMost: previous.frames[0]?.labelMost });
      return {
        png,
        changed: tiles.map((entry) => entry.time),
        labels: tiles.map((entry) => entry.label),
        frames: [...remembered.filter((entry) => !entry.extra), ...added],
        spans: items.map((item) => ({ from: item.from, to: item.to, scene: item.entry.scene })),
        left: left.map((item) => ({ from: item.from, to: item.to, scene: item.entry.scene })),
      };
    },

    async clip(prepared, { from, to, outputPath, signal, sound = false, loudness = null }) {
      const render = renderSettings?.() ?? {};
      const size = previewSize(prepared.scene);
      const first = Math.max(0, Math.round(from * PREVIEW_FPS));
      const count = Math.max(1, Math.round((to - from) * PREVIEW_FPS));
      await exportScene(prepared.scene, { format: "mp4", fps: PREVIEW_FPS, width: size.width, height: size.height, videoQuality: PREVIEW_QUALITY, ...(Number.isFinite(loudness) ? { loudness } : {}) }, {
        mediaRoot, fonts: prepared.fonts, render, outputPath, silent: !sound, previewBlur: true, signal, frameRange: { first, count },
      });
      return { outputPath, ...size };
    },
  };
}
