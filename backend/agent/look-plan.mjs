// Pure frame-sampling, layout math, cache storage and bounds helpers for `look`
// (backend/agent/look.mjs). Kept separate from canvas drawing and rendering so tests and routes
// can use cache keys, tile grids and timing calculations without touching Canvas2D.
import { createHash, randomUUID } from "node:crypto";
import { mkdir, readFile, readdir, rename, rm, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import { evaluateLayer } from "../../engine/animation.js";
import { layerMatrix, multiply, parentMatrix, point, worldMatrix } from "../../engine/geometry.js";
import { inkBox } from "../../engine/quality/kinoTimeline.js";
import { hasTextChanges } from "../../engine/textChange.js";
import { shownTextAt } from "../../engine/textChangeDraw.js";
import { resizeTextLayer } from "../../engine/textLayout.js";
import { missingDocumentFonts } from "../../engine/fontRecovery.js";
import { frameRateFraction } from "../../engine/frameRate.js";
import { sec } from "./describe.mjs";

// Bump when rendering changes so cached frames are not reused.
export const RENDERER_VERSION = "a6.2";
export const SHEET_FRAMES = 12;
export const TILE_LONG_EDGE = 240;
// look zoom draws a crop at most this many px on its long edge, at up to 2x: a 950x250 headline
// crop comes back 1024 px wide (look frame's default is 480 px across the whole scene).
export const ZOOM_EDGE = 1024;
export const STRIP_TILES = 6;
// look frames (and strip every:true): every output frame at FRAME_RATE, at most FRAMES_MOST a
// call, 6 to a row (a row is 0.2 s).
export const FRAME_RATE = 30;
export const FRAMES_MOST = 36;
// look frames with chosen times or every:<n> (GAPS friction 3: 28 to 57 one-frame looks a build):
// up to TIMES_MOST times in one call, laid out as pages of labeled tiles. A page is at most
// PAGE_WIDTH px wide (1,568 px is the edge Claude reads without scaling an image down) and
// PAGE_PIXELS px in all (a guess: about 1,700 image tokens, near the board page's 1,521), and a
// call draws at most PAGES_MOST pages, so the answer stays near 5,000 image tokens however many
// times were asked; the times left over come back as a ready call.
export const TIMES_MOST = 60;
export const PAGE_WIDTH = 1568;
export const PAGE_PIXELS = 1_300_000;
export const PAGES_MOST = 3;
export const TILE_GAP = 4;
// look review's seam strips: 5 frames across each cut (SEAM_OFFSETS seconds), SEAM_EDGE px each.
export const SEAM_OFFSETS = [-0.2, -0.1, 0, 0.1, 0.2];
export const SEAM_EDGE = 200;
// A layer shown or hidden this close to a cut (seconds) shares its seam strip.
export const SEAM_MERGE = 0.1;
// The long edge of each picture in look versus (6 pairs stay near a sheet's image size).
export const VERSUS_EDGE = 320;
// look review: each frame's long edge (px), the grid of a page and how many finding lines a
// frame's strip shows.
export const REVIEW_EDGE = 1280;
export const REVIEW_ROWS = 2;
// A review page is at most this wide (Claude's largest image edge), so 1280 px frames sit 2
// across and 560 px ones 4 across.
export const REVIEW_PAGE_WIDTH = 2576;
export const REVIEW_GAP = 8;
// The line around each review tile (the frame's edge on the dark page), drawn in a margin this
// wide so the tiles at the page's edges are outlined on every side too.
export const REVIEW_OUTLINE = "#8a8f99";
export const REVIEW_MARGIN = 2;
// The grey thumbnail that finds near-duplicate frames (16:9 at 48 x 27 cells).
export const REVIEW_THUMB = { width: 48, height: 27 };
export const REVIEW_NOTE_LINES = 3;
/** How many review frames `width` px wide fit across one page. */
export const reviewColumns = (width) => Math.max(1, Math.floor((REVIEW_PAGE_WIDTH - 2 * REVIEW_MARGIN + REVIEW_GAP) / (width + REVIEW_GAP)));
// look source: the source panel's long edge (px), by default and at the least and most.
export const SOURCE_EDGE = 640;
export const SOURCE_EDGE_RANGE = [320, 1280];
// look board: the page is BOARD_WIDTH px wide and each shot a BOARD_ROW px row (4 rows make a
// 1092 px square, 1,521 image tokens: one per 28 × 28 patch). A row holds the source frame in a
// 439 × 239 box, the cropped still in a 200 × 239 box and a column of words.
export const BOARD_WIDTH = 1092;
export const BOARD_ROW = 273;
export const BOARD_SOURCE = { width: 439, height: 239 };
export const BOARD_STILL = { width: 200, height: 239 };
// The colors of the board's words: plain lines, kino's flags and the agent's reason.
export const BOARD_INK = { line: "#ffffff", flag: "#ffd23f", why: "#b8bcc4" };
// look changed (GAPS round 4): the probe times across a scene and the spans where two versions
// differ. `flags[i]` says the picture at `times[i]` differs; a run of them is one span, from its
// first probe to one probe step after its last (at most `last`). A probe step is the scene over
// CHANGED_PROBES (a guess: fine enough to see a 0.3 s change in a 14 s scene), never under 0.1 s.
export const CHANGED_PROBES = 60;

const MEMORY_FRAMES = 160;
const MEMORY_BYTES = 128 * 1024 * 1024;
const DISK_FRAMES = 4000;
// The most bytes of answered look pictures kept on disk (trimOutPictures).
const OUT_PICTURE_BYTES = 512 * 1024 * 1024;
// look zoom grid:true: how many columns (letters) and rows (numbers) divide a box `width` x
// `height` in the layer's own units: the long side in 8, the short side in as many square-ish
// cells as fit (at least 1), so A-H by 1-8 at most.
const GRID_LONG = 8;
const GRID_LETTERS = "ABCDEFGH";
const gridNumber = (value) => String(Number(value.toFixed(1)));

export const hash = (value) => createHash("sha256").update(value).digest("hex");

export function createFrameCache(directory, { maxMemoryBytes = MEMORY_BYTES, maxMemoryFrames = MEMORY_FRAMES } = {}) {
  const memory = new Map();
  let memoryBytes = 0;
  let writes = 0;
  // The most bytes the disk cache may hold (set from the dashboard's compute settings).
  let maxBytes = Infinity;
  const file = (key) => path.join(directory, `${key}.png`);

  async function get(key) {
    if (memory.has(key)) {
      const value = memory.get(key);
      memory.delete(key);
      memory.set(key, value);
      return value;
    }
    try {
      const buffer = await readFile(file(key));
      remember(key, buffer);
      return buffer;
    } catch (error) {
      if (error.code === "ENOENT") return null;
      throw error;
    }
  }

  function remember(key, buffer) {
    if (memory.has(key)) {
      memoryBytes -= memory.get(key)?.length ?? 0;
      memory.delete(key);
    }
    const size = buffer?.length ?? 0;
    if (size > maxMemoryBytes) return;
    memory.set(key, buffer);
    memoryBytes += size;
    while (memory.size > maxMemoryFrames || memoryBytes > maxMemoryBytes) {
      const oldestKey = memory.keys().next().value;
      if (oldestKey === undefined) break;
      memoryBytes -= memory.get(oldestKey)?.length ?? 0;
      memory.delete(oldestKey);
    }
  }

  async function set(key, buffer) {
    remember(key, buffer);
    await mkdir(directory, { recursive: true, mode: 0o700 });
    const target = file(key);
    const temporary = `${target}.${randomUUID()}.tmp`;
    try {
      await writeFile(temporary, buffer, { mode: 0o600 });
      await rename(temporary, target);
    } catch (error) {
      await rm(temporary, { force: true }).catch(() => {});
      throw error;
    }
    if (++writes % 200 === 0) await prune().catch(() => {});
  }

  // Keeps the newest frames on disk: at most DISK_FRAMES files and at most maxBytes.
  async function prune() {
    const names = await frameFiles();
    if (names.length <= DISK_FRAMES && maxBytes === Infinity) return;
    const dated = await Promise.all(names.map(async (name) => {
      const info = await stat(path.join(directory, name)).catch(() => ({ mtimeMs: 0, size: 0 }));
      return { name, time: info.mtimeMs, size: info.size };
    }));
    dated.sort((a, b) => a.time - b.time);
    let count = dated.length;
    let bytes = dated.reduce((sum, entry) => sum + entry.size, 0);
    for (const entry of dated) {
      if (count <= DISK_FRAMES && bytes <= maxBytes) break;
      await rm(path.join(directory, entry.name), { force: true });
      count -= 1;
      bytes -= entry.size;
    }
  }

  async function frameFiles() {
    try { return (await readdir(directory)).filter((name) => name.endsWith(".png")); }
    catch (error) { if (error.code === "ENOENT") return []; throw error; }
  }

  // How many frames the disk cache holds and their total size.
  async function usage() {
    const names = await frameFiles();
    let bytes = 0;
    for (const name of names) bytes += (await stat(path.join(directory, name)).catch(() => ({ size: 0 }))).size;
    return { frames: names.length, bytes, limitBytes: Number.isFinite(maxBytes) ? maxBytes : null };
  }

  // Removes every cached frame (they are made again when needed).
  async function clear() {
    memory.clear();
    memoryBytes = 0;
    for (const name of await frameFiles()) await rm(path.join(directory, name), { force: true });
  }

  // Sets the size limit in bytes (0 or less: no limit) and trims the cache to it.
  async function limit(bytes) {
    maxBytes = Number.isFinite(bytes) && bytes > 0 ? bytes : Infinity;
    await prune();
  }

  return { get, set, prune, usage, clear, limit, memoryUsage: () => ({ frames: memory.size, bytes: memoryBytes }) };
}

// What a rendered scene depends on besides its JSON: fonts it would draw with a fallback.
export function sceneKey(scene, fonts) {
  const missing = missingDocumentFonts({ scenes: [scene] }, fonts).map((entry) => `${entry.fontFamily}/${entry.fontWeight}/${entry.fontStyle}`);
  return hash(`${RENDERER_VERSION}\n${JSON.stringify(scene)}\n${missing.join(",")}`).slice(0, 32);
}

// The tile size for a scene: its long edge is `longEdge` pixels.
export function tileSize(scene, longEdge = TILE_LONG_EDGE) {
  const scale = longEdge / Math.max(scene.width, scene.height);
  return { width: Math.max(2, Math.round(scene.width * scale)), height: Math.max(2, Math.round(scene.height * scale)), scale };
}

export function evenTimes(start, end, count) {
  if (count <= 1 || end <= start) return [sec(start)];
  return Array.from({ length: count }, (_, index) => sec(start + ((end - start) * index) / (count - 1)));
}

// Every output frame from `start` to `end` (seconds), at most FRAMES_MOST; `rest` is the time of
// the first frame left out (null when all fit).
// `fps` is the project's rate (frameRate.js projectFps); frame times come from its exact fraction,
// so frame 36 at 23.976 is 1.5015 s, not 1.5.
export function everyFrame(start, end, most = FRAMES_MOST, fps = FRAME_RATE) {
  const { num, den } = frameRateFraction(fps);
  const first = Math.floor((start * num) / den + 1e-6), last = Math.floor((end * num) / den + 1e-6);
  const count = Math.max(1, last - first + 1);
  const times = Array.from({ length: Math.min(count, most) }, (_, index) => ((first + index) * den) / num);
  return { times, rest: count > most ? sec(((first + most) * den) / num) : null };
}

// Every `every`-th output frame from `start` to `end` (seconds), at most `most`; `rest` is the
// time of the first frame left out (null when all fit). every 1 is everyFrame.
export function everyNth(start, end, every, most = TIMES_MOST, rate = FRAME_RATE) {
  const step = Math.max(1, Math.round(every));
  const first = Math.floor(start * rate + 1e-6), last = Math.floor(end * rate + 1e-6);
  const count = Math.max(1, Math.floor((last - first) / step) + 1);
  const times = Array.from({ length: Math.min(count, most) }, (_, index) => (first + index * step) / rate);
  return { times, rest: count > most ? sec((first + most * step) / rate) : null };
}

// How chosen times lay out as pages of `tile` sized tiles: { columns, perPage (tiles on the
// fullest page), pages, shown (how many of `count` this call draws) }. Pages are balanced, so 40
// tiles that fit 36 a page come as two of 20, not 36 and 4.
export function timesPlan(count, tile, { pageWidth = PAGE_WIDTH, pagePixels = PAGE_PIXELS, pagesMost = PAGES_MOST } = {}) {
  const fit = Math.max(1, Math.floor((pageWidth + TILE_GAP) / (tile.width + TILE_GAP)));
  const width = fit * (tile.width + TILE_GAP) - TILE_GAP;
  const rows = Math.max(1, Math.floor((pagePixels / width + TILE_GAP) / (tile.height + TILE_GAP)));
  const shown = Math.max(0, Math.min(count, fit * rows * pagesMost));
  const pages = Math.max(1, Math.ceil(shown / (fit * rows)));
  const perPage = Math.max(1, Math.ceil(shown / pages));
  // Rows evenly filled, as columnsFor spreads a sheet: 4 tiles that fit 3 a row come 2 and 2.
  return { columns: Math.ceil(perPage / Math.ceil(perPage / fit)), perPage, pages, shown };
}

// The tile a times look draws for a scene (or a layer's `crop`): `width` px wide, else `longEdge`
// on its long edge. A whole frame is drawn at most at the scene's size; a crop at most 2x (as zoom
// draws it). Returns { tile, scale }.
export function timesTile(scene, crop, { longEdge = TILE_LONG_EDGE, width } = {}) {
  const box = crop ?? { width: scene.width, height: scene.height };
  const wanted = width ? width / box.width : longEdge / Math.max(box.width, box.height);
  const scale = Math.min(wanted, crop ? 2 : 1, 4096 / Math.max(scene.width, scene.height));
  return { tile: { width: Math.max(2, Math.round(box.width * scale)), height: Math.max(2, Math.round(box.height * scale)) }, scale };
}

// The default long edge of a times look's tiles when no width is asked: the largest of 480 down
// to 240 px (in 40 px steps) that still draws all `count` times on one page. A 1920 px frame's 60
// px headline is 7.5 px tall in a 240 px tile, too small to read letters (seen on the product-film
// proof sheet, 2026-11-11), so a few times get bigger tiles; 25 or more of a 16:9 frame stay at
// 240 (the frames look's tile). The steps are a guess.
export function timesEdge(count, scene, crop = null) {
  for (let edge = 480; edge > TILE_LONG_EDGE; edge -= 40) {
    const plan = timesPlan(count, timesTile(scene, crop, { longEdge: edge }).tile);
    if (plan.pages === 1 && plan.shown >= count) return edge;
  }
  return TILE_LONG_EDGE;
}

// The largest label of a times page, in px. Measured on a review sheet (2026-11-11): a title
// cropped to a 475x480 tile got a 43 px label whose 65 px bar hid the bottom of its last line,
// while the crop's own margin (24 scene px) was 31 px there. So a label is at most 18 px (a
// guess that still reads at full size) and, on a crop, its bar fits inside the margin.
export function timesLabel(scale, cropped) {
  return cropped ? Math.max(10, Math.min(18, Math.floor((24 * scale) / 1.5))) : 18;
}

// Sheet times: evenly spread, but never exactly at the end (the last frame is just before it).
export function sheetTimes(duration, count = SHEET_FRAMES) {
  const last = Math.max(0, duration - Math.min(0.05, duration / 100));
  return evenTimes(0, last, count);
}

export function probeTimes(duration) {
  const last = Math.max(0, duration - Math.min(0.05, duration / 100));
  const step = Math.max(0.1, last / CHANGED_PROBES);
  return { times: evenTimes(0, last, Math.max(2, Math.ceil(last / step) + 1)), step, last };
}

export function spansOfFlags(times, flags, step, last) {
  const spans = [];
  let from = null;
  const close = (index) => { spans.push({ from: sec(times[from]), to: sec(Math.min(last, times[index] + step)) }); from = null; };
  flags.forEach((flag, index) => {
    if (flag && from == null) from = index;
    if (!flag && from != null) close(index - 1);
  });
  if (from != null) close(flags.length - 1);
  return spans;
}

// Which frames to draw for changed spans: at most `limit`. Every span gets one frame at its
// middle (the earliest `limit` spans when there are more), the rest go one at a time to the span
// with the most seconds per frame, never more than one frame per 0.1 s of a span. Spans that
// the limit cuts come back as `left`.
export function spanPicks(spans, limit) {
  const shown = spans.slice(0, limit);
  const counts = shown.map(() => 1);
  for (let spare = limit - shown.length; spare > 0; spare -= 1) {
    let best = -1;
    shown.forEach((span, index) => {
      if (counts[index] >= Math.max(1, Math.floor((span.to - span.from) / 0.1 + 1e-6))) return;
      if (best < 0 || (span.to - span.from) / counts[index] > (shown[best].to - shown[best].from) / counts[best]) best = index;
    });
    if (best < 0) break;
    counts[best] += 1;
  }
  const picks = [];
  shown.forEach((span, index) => {
    for (let n = 0; n < counts[index]; n += 1) picks.push({ ...span, time: sec(span.from + ((n + 0.5) * (span.to - span.from)) / counts[index]) });
  });
  return { picks, left: spans.slice(limit) };
}

// The call that draws the spans the frame limit left out: one frame at the middle of each (of the
// first one's scene, at most TIMES_MOST), as look frames times. A from-to stretch would draw only
// FRAMES_MOST frames in a row from the first span and miss the later ones.
export function leftOutCall(left, sceneField = "") {
  const same = left.filter((span) => span.scene === left[0]?.scene).slice(0, TIMES_MOST);
  const times = same.map((span) => sec((span.from + span.to) / 2));
  return { call: `look {mode:"frames"${sceneField}, times:[${times.join(", ")}]}`, count: same.length };
}

// The times and labels of seam rows: SEAM_OFFSETS frames across each cut ([{n, time}]).
export function seamTimes(prepared, cuts) {
  const times = [], labels = [];
  for (const cut of cuts) for (const offset of SEAM_OFFSETS) {
    times.push(sec(Math.max(0, Math.min(prepared.scene.duration, cut.time + offset))));
    labels.push(offset ? `${cut.n} ${offset > 0 ? "+" : ""}${offset}s` : `${cut.n} cut ${cut.time}s`);
  }
  return { times, labels };
}

export function columnsFor(count, tile) {
  const most = tile.height > tile.width ? 6 : 4;
  return Math.ceil(count / Math.ceil(count / most));
}

// The part of a layer that is on screen at `time` (after its own and its groups' move, scale and
// rotation), 24 px of margin around it, clipped to the scene: { left, top, right, bottom } (empty
// when right - left < 1), `at` (the layer's state then) and the corner points `xs`, `ys` before
// clipping. A text layer's part is its box and its letters, which can be drawn past the box (the
// quality model measures text by its letters too). look zoom and look frames with a layer use it.
export function layerBounds(prepared, layer, time) {
  const scene = prepared.scene;
  const evaluate = (item) => evaluateLayer(item, time);
  let at = evaluate(layer);
  let matrix = worldMatrix(layer, scene.layers, evaluate);
  let local = { x0: 0, y0: 0, x1: at.width ?? 0, y1: at.height ?? 0 };
  if (layer.type === "text") {
    try {
      // As the quality model and the renderer lay it out: the text shown then, resized.
      let state = evaluateLayer(layer, time, { unitIndex: 0, unitCount: 1, fonts: prepared.fonts });
      if (hasTextChanges(layer)) state = { ...state, text: shownTextAt(layer, time, prepared.fonts) };
      state = resizeTextLayer(state, prepared.fonts);
      const ink = inkBox(state, prepared.fonts);
      at = state;
      matrix = multiply(parentMatrix(layer, scene.layers, evaluate), layerMatrix(state));
      local = { x0: 0, y0: 0, x1: state.width ?? 0, y1: state.height ?? 0 };
      if (ink) local = { x0: Math.min(local.x0, ink.x0), y0: Math.min(local.y0, ink.y0), x1: Math.max(local.x1, ink.x1), y1: Math.max(local.y1, ink.y1) };
    } catch { /* use the layer's box */ }
  }
  const corners = [[local.x0, local.y0], [local.x1, local.y0], [local.x0, local.y1], [local.x1, local.y1]].map(([x, y]) => point(matrix, x, y));
  const pad = 24;
  const xs = corners.map((corner) => corner.x);
  const ys = corners.map((corner) => corner.y);
  const box = { left: Math.min(...xs) - pad, top: Math.min(...ys) - pad, right: Math.max(...xs) + pad, bottom: Math.max(...ys) + pad };
  return { at, matrix, xs, ys, left: Math.max(0, box.left), top: Math.max(0, box.top), right: Math.min(scene.width, box.right), bottom: Math.min(scene.height, box.bottom) };
}

export function gridCells(width, height) {
  const long = Math.max(width, height), short = Math.min(width, height);
  const count = Math.max(1, Math.min(GRID_LONG, Math.round((GRID_LONG * short) / Math.max(long, 1e-6))));
  return width >= height ? { columns: GRID_LONG, rows: count } : { columns: count, rows: GRID_LONG };
}

// The words that map a grid label to the layer's own coordinates (a path's points and a layer's
// x, y, width and height use them), with one worked cell.
export function gridText({ width, height, columns, rows }) {
  const cellWidth = width / columns, cellHeight = height / rows;
  const column = Math.min(2, columns - 1), row = Math.min(1, rows - 1);
  const span = (index, size, count) => `${gridNumber(index * size)}-${gridNumber(index === count - 1 ? count * size : (index + 1) * size)}`;
  return `grid ${GRID_LETTERS[0]}-${GRID_LETTERS[columns - 1]} × 1-${rows} over the layer's own box ${gridNumber(width)}×${gridNumber(height)} (0,0 is its top left; a path's points use these units), cells ${gridNumber(cellWidth)}×${gridNumber(cellHeight)}: cell ${GRID_LETTERS[column]}${row + 1} is x ${span(column, cellWidth, columns)}, y ${span(row, cellHeight, rows)}. Letters run left to right (x), numbers top to bottom (y). Drawn on this picture only.`;
}

/**
 * Keeps the pictures kino answered looks with (<agent>/out/<project>/*.png) within `maxBytes`
 * (AGENTS.md, Efficiency rules: nothing grows on disk without a limit): the oldest go first, over
 * all projects, and never one written in the last `keepMs` (an agent may still be reading it).
 * A picture that went can be drawn again by the same look. Returns how many were deleted.
 */
export async function trimOutPictures(outDirectory, { maxBytes = OUT_PICTURE_BYTES, keepMs = 10 * 60 * 1000, now = Date.now() } = {}) {
  let folders;
  try { folders = await readdir(outDirectory); }
  catch (error) { if (error.code === "ENOENT") return 0; throw error; }
  const files = [];
  for (const folder of folders) {
    const names = await readdir(path.join(outDirectory, folder)).catch(() => []);
    for (const name of names.filter((entry) => entry.endsWith(".png"))) {
      const file = path.join(outDirectory, folder, name);
      const info = await stat(file).catch(() => null);
      if (info) files.push({ file, time: info.mtimeMs, size: info.size });
    }
  }
  files.sort((a, b) => a.time - b.time);
  let bytes = files.reduce((sum, entry) => sum + entry.size, 0);
  let deleted = 0;
  for (const entry of files) {
    if (bytes <= maxBytes || now - entry.time < keepMs) break;
    await rm(entry.file, { force: true });
    bytes -= entry.size;
    deleted += 1;
  }
  return deleted;
}
