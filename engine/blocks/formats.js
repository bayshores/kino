// Frame formats, the safe area, and slots: a 6×6 grid over the safe area.
// Columns are A–F (left to right) and rows 1–6 (top to bottom); "C2:E3" is the box from
// cell C2 to cell E3. Because slots are relative, the same layout fits 16:9, 9:16 and 1:1.
import { SAFE_ZONES } from "../quality/rules/layout.js";

export const GRID = 6;
const COLUMNS = "ABCDEF";

export const FORMATS = Object.freeze({
  "1920x1080": Object.freeze({ width: 1920, height: 1080 }),
  "1080x1920": Object.freeze({ width: 1080, height: 1920 }),
  "1080x1080": Object.freeze({ width: 1080, height: 1080 }),
  "1080x1350": Object.freeze({ width: 1080, height: 1350 }),
});

/** Shared aspect-ratio and resolution presets for First-Open, Settings, and project creation. */
export const VIDEO_ASPECTS = Object.freeze([
  Object.freeze({ id: "16:9", label: "Landscape", ratio: 16 / 9 }),
  Object.freeze({ id: "9:16", label: "Vertical", ratio: 9 / 16 }),
  Object.freeze({ id: "1:1", label: "Square", ratio: 1 }),
  Object.freeze({ id: "4:5", label: "Portrait", ratio: 4 / 5 }),
]);

export const VIDEO_RESOLUTIONS = Object.freeze([
  Object.freeze({ id: "720p", label: "720p", shortSide: 720 }),
  Object.freeze({ id: "1080p", label: "1080p", shortSide: 1080 }),
  Object.freeze({ id: "4k", label: "4K", shortSide: 2160 }),
]);

export const VIDEO_ASPECT_IDS = Object.freeze(VIDEO_ASPECTS.map((entry) => entry.id));
export const VIDEO_RESOLUTION_IDS = Object.freeze(VIDEO_RESOLUTIONS.map((entry) => entry.id));

const FORMAT_DIMENSIONS = Object.freeze({
  "16:9": Object.freeze({
    "720p": Object.freeze({ width: 1280, height: 720 }),
    "1080p": Object.freeze({ width: 1920, height: 1080 }),
    "4k": Object.freeze({ width: 3840, height: 2160 }),
  }),
  "9:16": Object.freeze({
    "720p": Object.freeze({ width: 720, height: 1280 }),
    "1080p": Object.freeze({ width: 1080, height: 1920 }),
    "4k": Object.freeze({ width: 2160, height: 3840 }),
  }),
  "1:1": Object.freeze({
    "720p": Object.freeze({ width: 720, height: 720 }),
    "1080p": Object.freeze({ width: 1080, height: 1080 }),
    "4k": Object.freeze({ width: 2160, height: 2160 }),
  }),
  "4:5": Object.freeze({
    "720p": Object.freeze({ width: 720, height: 900 }),
    "1080p": Object.freeze({ width: 1080, height: 1350 }),
    "4k": Object.freeze({ width: 2160, height: 2700 }),
  }),
});

/** Even pixel {width, height} for a VIDEO_ASPECTS id and VIDEO_RESOLUTIONS id (defaults to 16:9 1080p). */
export function dimensionsForFormat(aspect = "16:9", resolution = "1080p") {
  const aspectKey = FORMAT_DIMENSIONS[aspect] ? aspect : "16:9";
  const resText = typeof resolution === "string" ? resolution.trim().toLowerCase() : "1080p";
  const resKey = FORMAT_DIMENSIONS[aspectKey][resText] ? resText : "1080p";
  const dims = FORMAT_DIMENSIONS[aspectKey][resKey];
  return { width: dims.width, height: dims.height };
}

/** Matches pixel dimensions to a preset or returns { aspect, resolution, width, height, custom: true }. */
export function matchFormatPreset(width, height) {
  const w = Math.round(Number(width));
  const h = Math.round(Number(height));
  if (!Number.isFinite(w) || !Number.isFinite(h) || w <= 0 || h <= 0) {
    return { aspect: "16:9", resolution: "1080p", width: 1920, height: 1080, custom: false };
  }
  for (const aspect of VIDEO_ASPECTS) {
    for (const res of VIDEO_RESOLUTIONS) {
      const dims = FORMAT_DIMENSIONS[aspect.id][res.id];
      if (dims.width === w && dims.height === h) {
        return { aspect: aspect.id, resolution: res.id, width: w, height: h, custom: false };
      }
    }
  }
  const targetRatio = w / h;
  let nearestAspect = VIDEO_ASPECTS[0];
  let bestAspectDiff = Infinity;
  for (const entry of VIDEO_ASPECTS) {
    const diff = Math.abs(Math.log(targetRatio / entry.ratio));
    if (diff < bestAspectDiff) { bestAspectDiff = diff; nearestAspect = entry; }
  }
  const shortSide = Math.min(w, h);
  let nearestRes = VIDEO_RESOLUTIONS[1];
  let bestResDiff = Infinity;
  for (const entry of VIDEO_RESOLUTIONS) {
    const diff = Math.abs(shortSide - entry.shortSide);
    if (diff < bestResDiff) { bestResDiff = diff; nearestRes = entry; }
  }
  return { aspect: nearestAspect.id, resolution: nearestRes.id, width: w, height: h, custom: true };
}
const FORMAT_ALIASES = {
  "16:9": "1920x1080", landscape: "1920x1080", wide: "1920x1080",
  "9:16": "1080x1920", vertical: "1080x1920", portrait: "1080x1920", story: "1080x1920",
  "1:1": "1080x1080", square: "1080x1080",
  "4:5": "1080x1350",
};

// Named slots for common places, in grid cells.
export const NAMED_SLOTS = Object.freeze({
  full: "A1:F6", center: "B2:E5", top: "A1:F2", middle: "A3:F4", bottom: "A5:F6",
  left: "A1:C6", right: "D1:F6", "top-left": "A1:C3", "top-right": "D1:F3", "bottom-left": "A4:C6", "bottom-right": "D4:F6",
});

/** {width, height, name} for "1920x1080", "16:9", "vertical", or any WxH from 64 to 4096. */
export function parseFormat(value) {
  const text = String(value ?? "").trim().toLowerCase();
  const name = FORMAT_ALIASES[text] ?? text;
  if (FORMATS[name]) return { ...FORMATS[name], name };
  const match = /^(\d{2,4})\s*[x×]\s*(\d{2,4})$/.exec(name);
  if (match) {
    const width = Number(match[1]);
    const height = Number(match[2]);
    if (width >= 64 && height >= 64 && width <= 4096 && height <= 4096) return { width, height, name: `${width}x${height}` };
  }
  throw new Error(`Unknown format "${value}". Use 1920x1080, 1080x1920, 1080x1080, 1080x1350, 16:9, 9:16, 1:1, 4:5, or any WxH from 64 to 4096.`);
}

/** True for 9:16 and taller frames (the checker uses the vertical limits for them). */
export const isPortraitFrame = ({ width, height }) => height / width >= 1.5;

/** How much bigger than a 1080-pixel short side the frame is. */
export const frameScale = ({ width, height }) => Math.min(width, height) / 1080;

/** The safe area in pixels: {x, y, width, height}, the same area the checker's safe_zone uses. */
export function safeArea(frame) {
  const zone = isPortraitFrame(frame) ? SAFE_ZONES.portrait : SAFE_ZONES.landscape;
  const x = Math.ceil(zone.left * frame.width);
  const y = Math.ceil(zone.top * frame.height);
  return { x, y, width: Math.floor(frame.width * (1 - zone.right)) - x, height: Math.floor(frame.height * (1 - zone.bottom)) - y };
}

const CELL = /^([A-F])([1-6])$/;

function parseCell(text) {
  const match = CELL.exec(text);
  if (!match) return null;
  return { column: COLUMNS.indexOf(match[1]), row: Number(match[2]) - 1 };
}

/** Reads "C2", "C2:E3" or a named slot into {column0, row0, column1, row1} (inclusive cells). */
export function parseSlot(value) {
  const text = String(value ?? "").trim();
  const named = NAMED_SLOTS[text.toLowerCase()];
  const source = (named ?? text).toUpperCase();
  const [start, end = start, extra] = source.split(":");
  const a = parseCell(start);
  const b = parseCell(end);
  if (!a || !b || extra !== undefined)
    throw new Error(`Unknown slot "${value}". A slot is a cell such as C2, a range such as C2:E3 (columns A–F, rows 1–6, over the safe area), or one of ${Object.keys(NAMED_SLOTS).join(", ")}.`);
  return { column0: Math.min(a.column, b.column), row0: Math.min(a.row, b.row), column1: Math.max(a.column, b.column), row1: Math.max(a.row, b.row) };
}

/** The pixel box {x, y, width, height} of a slot in a frame. */
export function slotBox(frame, value) {
  if (value && typeof value === "object" && !Array.isArray(value)) {
    const box = { x: Number(value.x), y: Number(value.y), width: Number(value.width), height: Number(value.height) };
    if (!Object.values(box).every(Number.isFinite) || box.width <= 0 || box.height <= 0)
      throw new Error("A slot in pixels is {x, y, width, height} with a positive width and height.");
    return box;
  }
  const cells = parseSlot(value);
  const safe = safeArea(frame);
  const cellWidth = safe.width / GRID;
  const cellHeight = safe.height / GRID;
  const x = safe.x + cells.column0 * cellWidth;
  const y = safe.y + cells.row0 * cellHeight;
  return {
    x: Math.round(x), y: Math.round(y),
    width: Math.round((cells.column1 - cells.column0 + 1) * cellWidth),
    height: Math.round((cells.row1 - cells.row0 + 1) * cellHeight),
  };
}

/** Splits a box into rows (heights in shares, gap in pixels). */
export function splitRows(box, shares, gap = 0) {
  const total = shares.reduce((sum, share) => sum + share, 0);
  const free = box.height - gap * (shares.length - 1);
  let y = box.y;
  return shares.map((share) => {
    const height = Math.round((free * share) / total);
    const part = { x: box.x, y, width: box.width, height };
    y += height + gap;
    return part;
  });
}

/** Splits a box into columns (widths in shares, gap in pixels). */
export function splitColumns(box, shares, gap = 0) {
  const total = shares.reduce((sum, share) => sum + share, 0);
  const free = box.width - gap * (shares.length - 1);
  let x = box.x;
  return shares.map((share) => {
    const width = Math.round((free * share) / total);
    const part = { x, y: box.y, width, height: box.height };
    x += width + gap;
    return part;
  });
}
