// Canvas2D compositing for `look` sheets, zoom grids, source frames, storyboard pages, and review
// sheets (backend/agent/look.mjs).
import path from "node:path";
import { fileURLToPath } from "node:url";
import { GlobalFonts, createCanvas, loadImage } from "@napi-rs/canvas";
import { CLIPS_GAP, CLIPS_HEADER } from "./clips-sheet.mjs";
import {
  BOARD_INK, BOARD_ROW, BOARD_SOURCE, BOARD_STILL, BOARD_WIDTH,
  REVIEW_EDGE, REVIEW_GAP, REVIEW_MARGIN, REVIEW_NOTE_LINES, REVIEW_OUTLINE, REVIEW_ROWS, REVIEW_THUMB,
  TILE_GAP, hash, reviewColumns, tileSize,
} from "./look-plan.mjs";

// A pixel counts as changed when a color channel moves more than 20% (the plan's 0.2 threshold);
// a frame counts as changed when at least this many pixels do.
const PIXEL_THRESHOLD = Math.round(0.2 * 255);
const BOX_COLORS = { agent: "#ffd23f", vision: "#2ec4b6" };
const GRID_LETTERS = "ABCDEFGH";
const DARK_BG = "#101114";

const labelFont = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../assets/fonts/Inter-600.ttf");
let labelFontReady = false;
function ensureLabelFont() {
  if (labelFontReady) return;
  try { GlobalFonts.registerFromPath(labelFont, "kino-label"); } catch { /* fall back to default font */ }
  labelFontReady = true;
}

function createDarkCanvas(width, height) {
  ensureLabelFont();
  const canvas = createCanvas(width, height);
  const context = canvas.getContext("2d");
  context.fillStyle = DARK_BG;
  context.fillRect(0, 0, canvas.width, canvas.height);
  return { canvas, context };
}

function drawTileBadge(context, label, x, bottomY, height, padX, textOffsetY) {
  const width = context.measureText(label).width + padX * 2;
  context.fillStyle = "rgba(0,0,0,0.72)";
  context.fillRect(x, bottomY - height, width, height);
  context.fillStyle = "#ffffff";
  context.fillText(label, x + padX, bottomY - textOffsetY);
}

async function decodePng(buffer) {
  const image = await loadImage(buffer);
  const canvas = createCanvas(image.width, image.height);
  const context = canvas.getContext("2d");
  context.drawImage(image, 0, 0);
  return context.getImageData(0, 0, image.width, image.height);
}

// Number of pixels whose color moved past the threshold. Different sizes count as all changed.
export async function changedPixels(first, second) {
  if (first.equals(second)) return 0;
  const [a, b] = await Promise.all([decodePng(first), decodePng(second)]);
  if (a.width !== b.width || a.height !== b.height) return a.width * a.height;
  let count = 0;
  for (let index = 0; index < a.data.length; index += 4) {
    if (Math.abs(a.data[index] - b.data[index]) > PIXEL_THRESHOLD || Math.abs(a.data[index + 1] - b.data[index + 1]) > PIXEL_THRESHOLD ||
        Math.abs(a.data[index + 2] - b.data[index + 2]) > PIXEL_THRESHOLD || Math.abs(a.data[index + 3] - b.data[index + 3]) > PIXEL_THRESHOLD) {
      count += 1;
    }
  }
  return count;
}

// A word on a colored strip just above (x, y), or just below it when there is no room, kept
// inside `area` ({x, y, width, height}).
function drawTag(context, area, word, x, y, background) {
  context.font = "10px kino-label, sans-serif";
  const tagWidth = Math.ceil(context.measureText(word).width) + 8;
  const tagX = Math.min(Math.max(area.x, x), area.x + area.width - tagWidth);
  const tagY = Math.min(y - 14 >= area.y ? y - 14 : y, area.y + area.height - 14);
  context.fillStyle = background;
  context.fillRect(tagX, tagY, tagWidth, 14);
  context.fillStyle = "#000000";
  context.fillText(word, tagX + 4, tagY + 7);
}

// The marks on a source frame drawn in `panel` ({x, y, width, height}): the crop (`quad`, the
// scene's corners in % of the source) as white dashes over a dark line, the subject `boxes`
// ([{by, box}] in %) in their tag color, and `eyes` ({y, from, to} in %), the eye line, dashed.
// Each is tagged with a word (crop, the box's source, eyes), so no meaning is in color alone.
// look source and look board share it.
function drawMarks(context, panel, { quad, boxes = [], eyes = null }) {
  const at = ([x, y]) => [panel.x + (x / 100) * panel.width, panel.y + (y / 100) * panel.height];
  context.save();
  context.beginPath();
  context.rect(panel.x, panel.y, panel.width, panel.height);
  context.clip();
  // The crop: white dashes over a dark line, so it shows on light and dark footage.
  if (quad) {
    const corners = quad.map(at);
    const trace = () => {
      context.beginPath();
      corners.forEach(([x, y], index) => (index ? context.lineTo(x, y) : context.moveTo(x, y)));
      context.closePath();
    };
    trace();
    context.setLineDash([]);
    context.lineWidth = 4;
    context.strokeStyle = "rgba(0,0,0,0.6)";
    context.stroke();
    trace();
    context.setLineDash([8, 6]);
    context.lineWidth = 2;
    context.strokeStyle = "#ffffff";
    context.stroke();
    context.setLineDash([]);
  }
  for (const entry of boxes) {
    const [x, y] = at([entry.box[0], entry.box[1]]);
    const [x1, y1] = at([entry.box[0] + entry.box[2], entry.box[1] + entry.box[3]]);
    context.lineWidth = 2;
    context.strokeStyle = BOX_COLORS[entry.by] ?? "#ffffff";
    context.strokeRect(x + 1, y + 1, x1 - x - 2, y1 - y - 2);
  }
  if (eyes) {
    const [x0, y] = at([eyes.from, eyes.y]);
    const [x1] = at([eyes.to, eyes.y]);
    context.beginPath();
    context.moveTo(x0, Math.round(y) + 0.5);
    context.lineTo(x1, Math.round(y) + 0.5);
    context.setLineDash([4, 3]);
    context.lineWidth = 1;
    context.strokeStyle = BOX_COLORS.agent;
    context.stroke();
    context.setLineDash([]);
  }
  context.restore();
  // Tags last, so a box never covers another's word. The crop's tag is inside its bottom-left
  // corner, away from the box tags (on the boxes' tops); the eye line's at its right end.
  if (quad) {
    const xs = quad.map(([x]) => x), ys = quad.map(([, y]) => y);
    const [x, y] = at([Math.max(0, Math.min(...xs)), Math.min(100, Math.max(...ys))]);
    drawTag(context, panel, "crop", x + 3, y - 3, "#ffffff");
  }
  for (const entry of boxes) {
    const [x, y] = at([entry.box[0], entry.box[1]]);
    drawTag(context, panel, entry.by, x, y, BOX_COLORS[entry.by] ?? "#ffffff");
  }
  if (eyes) {
    context.font = "10px kino-label, sans-serif";
    const [x1, y] = at([eyes.to, eyes.y]);
    drawTag(context, panel, "eyes", x1 - Math.ceil(context.measureText("eyes").width) - 8, y, BOX_COLORS.agent);
  }
}

// `text` broken at spaces into lines at most `width` px wide (in the context's font), at most
// `most` of them; a cut last line ends with "…".
function wrapText(context, text, width, most) {
  const lines = [];
  let line = "";
  const words = String(text).split(" ");
  for (const [index, word] of words.entries()) {
    const next = line ? `${line} ${word}` : word;
    if (!line || context.measureText(next).width <= width) { line = next; continue; }
    lines.push(line);
    line = word;
    if (lines.length === most) {
      let last = `${lines.pop()} ${words.slice(index).join(" ")}`;
      while (last.length > 1 && context.measureText(`${last}…`).width > width) last = last.slice(0, -1);
      lines.push(`${last.trimEnd()}…`);
      return lines;
    }
  }
  if (line) lines.push(line);
  return lines;
}

// Draws the labeled grid on the zoom crop `context` (`width`×`height` px): the layer's own box
// divided as gridCells says, put through the layer's matrix (so a turned or scaled layer's grid
// turns and scales with it). `toCrop(x, y)` maps a layer-local point to crop pixels.
export function drawGrid(context, { width, height, columns, rows }, toCrop, canvasWidth, canvasHeight) {
  ensureLabelFont();
  // The layer's own right and down directions on the crop, as unit steps, and a cell's size in px.
  const origin = toCrop(0, 0), right = toCrop(width, 0), down = toCrop(0, height);
  const unit = (to) => { const length = Math.max(Math.hypot(to.x - origin.x, to.y - origin.y), 1e-6); return { x: (to.x - origin.x) / length, y: (to.y - origin.y) / length }; };
  const along = unit(right), below = unit(down);
  const cellPixels = Math.min(Math.hypot(right.x - origin.x, right.y - origin.y) / columns, Math.hypot(down.x - origin.x, down.y - origin.y) / rows);
  const size = Math.round(Math.min(18, Math.max(11, Math.min(canvasWidth, canvasHeight) / 28)));
  const line = (a, b) => { context.beginPath(); context.moveTo(a.x, a.y); context.lineTo(b.x, b.y); context.stroke(); };
  const lines = () => {
    for (let column = 0; column <= columns; column += 1) line(toCrop((width * column) / columns, 0), toCrop((width * column) / columns, height));
    for (let row = 0; row <= rows; row += 1) line(toCrop(0, (height * row) / rows), toCrop(width, (height * row) / rows));
  };
  context.save();
  context.lineJoin = "round";
  context.strokeStyle = "rgba(0,0,0,0.55)";
  context.lineWidth = 3;
  lines();
  context.strokeStyle = "rgba(255,43,214,0.95)";
  context.lineWidth = 1;
  lines();
  // Labels sit just inside the top edge (letters) and the left edge (numbers), at each cell's middle.
  if (cellPixels >= size + 2) {
    context.font = `600 ${size}px kino-label, sans-serif`;
    context.textAlign = "center";
    context.textBaseline = "middle";
    context.lineWidth = 3;
    const inset = size * 0.8;
    const label = (text, target) => {
      const x = Math.min(Math.max(target.x, size), canvasWidth - size), y = Math.min(Math.max(target.y, size), canvasHeight - size);
      context.strokeStyle = "rgba(0,0,0,0.85)";
      context.strokeText(text, x, y);
      context.fillStyle = "#ff2bd6";
      context.fillText(text, x, y);
    };
    for (let column = 0; column < columns; column += 1) {
      const top = toCrop((width * (column + 0.5)) / columns, 0);
      label(GRID_LETTERS[column], { x: top.x + below.x * inset, y: top.y + below.y * inset });
    }
    for (let row = 0; row < rows; row += 1) {
      const left = toCrop(0, (height * (row + 0.5)) / rows);
      label(String(row + 1), { x: left.x + along.x * inset, y: left.y + along.y * inset });
    }
  }
  context.restore();
}

export async function composeSheet(tiles, { columns, tile, labelMost = Infinity }) {
  const rows = Math.ceil(tiles.length / columns);
  const { canvas, context } = createDarkCanvas(columns * tile.width + (columns - 1) * TILE_GAP, rows * tile.height + (rows - 1) * TILE_GAP);
  const labelSize = Math.max(10, Math.min(labelMost, Math.round(Math.min(tile.width, tile.height) / 11)));
  context.font = `${labelSize}px kino-label, sans-serif`;
  for (const [index, entry] of tiles.entries()) {
    const x = (index % columns) * (tile.width + TILE_GAP);
    const y = Math.floor(index / columns) * (tile.height + TILE_GAP);
    const image = await loadImage(entry.png);
    // `crop` ({x, y, width, height} in scene px) shows only that part of the frame (one layer).
    if (entry.crop) {
      const k = image.width / entry.crop.sceneWidth;
      context.drawImage(image, entry.crop.x * k, entry.crop.y * k, entry.crop.width * k, entry.crop.height * k, x, y, tile.width, tile.height);
    } else context.drawImage(image, x, y, tile.width, tile.height);
    drawTileBadge(context, entry.label, x, y + tile.height, labelSize * 1.5, labelSize * 0.4, labelSize * 0.45);
  }
  return canvas.toBuffer("image/png");
}

export async function composeClipsImage(page, blocks) {
  const { canvas, context } = createDarkCanvas(page.width, Math.max(2, page.height));
  context.textBaseline = "alphabetic";
  for (const place of page.places) {
    const block = blocks[place.index];
    context.font = "13px kino-label, sans-serif";
    let header = block.header;
    while (header.length > 4 && context.measureText(header).width > place.width) header = `${header.slice(0, -2)}…`;
    context.fillStyle = "#ffffff";
    context.fillText(header, place.x, place.y + 15);
    context.font = "11px kino-label, sans-serif";
    for (const [index, entry] of block.tiles.entries()) {
      const x = place.x + index * (place.tile.width + CLIPS_GAP);
      const y = place.y + CLIPS_HEADER;
      context.drawImage(await loadImage(entry.png), x, y, place.tile.width, place.tile.height);
      drawTileBadge(context, entry.label, x, y + place.tile.height, 16, 4, 4);
    }
  }
  return canvas.toBuffer("image/png");
}

export async function composeSourceImage(source, result, { time, panel, header, quad, boxes = [], caption, vision, renderFrame }) {
  ensureLabelFont();
  const drawn = await renderFrame(source, 0, panel.width, panel.height);
  const sourcePicture = await loadImage(drawn.png);
  let found = null;
  if (vision) {
    const pixels = await decodePng(drawn.png);
    found = await vision({ rgba: pixels.data, width: pixels.width, height: pixels.height });
  }
  const allBoxes = [...boxes, ...(found?.boxes ?? [])];
  const resultWidth = Math.max(2, Math.round((result.scene.width * panel.height) / result.scene.height));
  const shown = await renderFrame(result, time, resultWidth, panel.height);
  const resultPicture = await loadImage(shown.png);

  const pad = 8, headerHeight = 20, left = 26, top = 16, gap = 12;
  const measure = createCanvas(1, 1).getContext("2d");
  measure.font = "12px kino-label, sans-serif";
  const captionWidth = measure.measureText(caption).width;
  const headerWidth = measure.measureText(header).width;
  const panelX = pad + left, panelY = pad + headerHeight + top;
  const resultX = panelX + panel.width + gap;
  const width = Math.ceil(Math.max(resultX + Math.max(resultPicture.width, captionWidth), pad + headerWidth) + pad);
  const height = panelY + panel.height + pad;
  const { canvas, context } = createDarkCanvas(width, height);

  context.font = "12px kino-label, sans-serif";
  context.fillStyle = "#ffffff";
  context.textBaseline = "middle";
  context.fillText(header, pad, pad + headerHeight / 2 - 2);
  context.drawImage(sourcePicture, panelX, panelY, panel.width, panel.height);

  // The grid every 10%, labeled along the top and the left.
  context.font = "10px kino-label, sans-serif";
  context.lineWidth = 1;
  context.strokeStyle = "rgba(255,255,255,0.28)";
  context.fillStyle = "rgba(255,255,255,0.75)";
  for (let tenth = 0; tenth <= 10; tenth += 1) {
    const x = Math.round(panelX + (panel.width * tenth) / 10) - (tenth === 10 ? 1 : 0) + 0.5;
    const y = Math.round(panelY + (panel.height * tenth) / 10) - (tenth === 10 ? 1 : 0) + 0.5;
    context.beginPath();
    context.moveTo(x, panelY);
    context.lineTo(x, panelY + panel.height);
    context.moveTo(panelX, y);
    context.lineTo(panelX + panel.width, y);
    context.stroke();
    const label = String(tenth * 10);
    context.textAlign = "center";
    context.fillText(label, Math.min(x, panelX + panel.width - context.measureText(label).width / 2), panelY - top / 2);
    context.textAlign = "right";
    context.fillText(label, panelX - 4, y);
  }
  context.textAlign = "left";
  drawMarks(context, { x: panelX, y: panelY, width: panel.width, height: panel.height }, { quad, boxes: allBoxes });

  context.font = "12px kino-label, sans-serif";
  context.fillStyle = "#ffffff";
  context.fillText(caption, resultX, panelY - top / 2);
  context.drawImage(resultPicture, resultX, panelY, resultPicture.width, resultPicture.height);
  return { png: canvas.toBuffer("image/png"), frames: [{ time: 0, key: drawn.key, width: panel.width }, { time, key: shown.key, width: resultWidth }], vision: found };
}

export async function composeBoardImage(rows, { renderFrame }) {
  const pad = 8, headerHeight = 18, gap = 12, lineHeight = 16;
  const sourceX = pad, stillX = sourceX + BOARD_SOURCE.width + gap, textX = stillX + BOARD_STILL.width + gap;
  const textWidth = BOARD_WIDTH - pad - textX;
  const { canvas, context } = createDarkCanvas(BOARD_WIDTH, rows.length * BOARD_ROW);
  const frames = [];
  for (const [index, row] of rows.entries()) {
    const top = index * BOARD_ROW;
    if (index) {
      context.fillStyle = "#2a2d33";
      context.fillRect(0, top, BOARD_WIDTH, 1);
    }
    const panelY = top + 1 + pad + headerHeight;
    context.font = "12px kino-label, sans-serif";
    context.fillStyle = "#ffffff";
    context.textBaseline = "middle";
    context.textAlign = "left";
    context.fillText(row.header, pad, top + 1 + pad + headerHeight / 2 - 2);

    // The source frame, as large as fits its box, with the crop, the boxes and the eye line.
    if (row.source) {
      const fit = Math.min(BOARD_SOURCE.width / row.source.scene.width, BOARD_SOURCE.height / row.source.scene.height);
      const panel = { x: sourceX, y: panelY, width: Math.max(2, Math.round(row.source.scene.width * fit)), height: Math.max(2, Math.round(row.source.scene.height * fit)) };
      const drawn = await renderFrame(row.source, 0, panel.width, panel.height);
      context.drawImage(await loadImage(drawn.png), panel.x, panel.y, panel.width, panel.height);
      drawMarks(context, panel, { quad: row.quad, boxes: row.boxes, eyes: row.eyes });
      frames.push({ time: 0, key: drawn.key, width: panel.width });
    } else {
      context.strokeStyle = "#2a2d33";
      context.lineWidth = 1;
      context.strokeRect(sourceX + 0.5, panelY + 0.5, BOARD_SOURCE.width - 1, BOARD_SOURCE.height - 1);
      context.font = "12px kino-label, sans-serif";
      context.fillStyle = "#b8bcc4";
      context.textAlign = "center";
      context.fillText(row.note ?? "no footage", sourceX + BOARD_SOURCE.width / 2, panelY + BOARD_SOURCE.height / 2);
      context.textAlign = "left";
    }

    // The still: the video's frame as the shot will show it, with the real font and text.
    const scene = row.still.scene;
    const fit = Math.min(BOARD_STILL.width / scene.width, BOARD_STILL.height / scene.height);
    const still = { x: stillX + Math.floor((BOARD_STILL.width - Math.round(scene.width * fit)) / 2), y: panelY, width: Math.max(2, Math.round(scene.width * fit)), height: Math.max(2, Math.round(scene.height * fit)) };
    const shown = await renderFrame(row.still, 0, still.width, still.height);
    context.drawImage(await loadImage(shown.png), still.x, still.y, still.width, still.height);
    frames.push({ time: 0, key: shown.key, width: still.width });
    if (row.covered) {
      // One L-shaped area (the right strip and the bottom band), so where they meet is not
      // darkened twice; dashed and tagged "app".
      const right = still.x + still.width, bottom = still.y + still.height;
      const left = right - Math.round(still.width * row.covered.right);
      const band = bottom - Math.round(still.height * row.covered.bottom);
      context.beginPath();
      context.moveTo(left, still.y);
      context.lineTo(right, still.y);
      context.lineTo(right, bottom);
      context.lineTo(still.x, bottom);
      context.lineTo(still.x, band);
      context.lineTo(left, band);
      context.closePath();
      context.fillStyle = "rgba(0,0,0,0.45)";
      context.fill();
      context.setLineDash([4, 3]);
      context.lineWidth = 1;
      context.strokeStyle = "rgba(255,255,255,0.7)";
      context.stroke();
      context.setLineDash([]);
      drawTag(context, still, "app", still.x + 2, band + 16, "#ffffff");
    }

    // The words, wrapped to the column; the last line that fits says how many were left out.
    context.font = "12px kino-label, sans-serif";
    const most = Math.floor(BOARD_SOURCE.height / lineHeight);
    const wrapped = [];
    for (const line of row.lines) for (const text of wrapText(context, line.text, textWidth, line.most ?? 1)) wrapped.push({ text, ink: line.ink });
    if (wrapped.length > most) wrapped.splice(most - 1, wrapped.length, { text: `… ${wrapped.length - most + 1} more lines in the look's text`, ink: BOARD_INK.why });
    for (const [place, line] of wrapped.entries()) {
      context.fillStyle = BOARD_INK[line.ink] ?? BOARD_INK.line;
      context.fillText(line.text, textX, panelY + place * lineHeight + lineHeight / 2);
    }
  }
  return { png: canvas.toBuffer("image/png"), frames };
}

export async function buildReviewThumb(png) {
  const thumbCanvas = createCanvas(REVIEW_THUMB.width, REVIEW_THUMB.height);
  const thumbContext = thumbCanvas.getContext("2d");
  thumbContext.drawImage(await loadImage(png), 0, 0, REVIEW_THUMB.width, REVIEW_THUMB.height);
  const rgba = thumbContext.getImageData(0, 0, REVIEW_THUMB.width, REVIEW_THUMB.height).data;
  const thumb = new Uint8Array(REVIEW_THUMB.width * REVIEW_THUMB.height);
  for (let index = 0; index < thumb.length; index += 1) {
    thumb[index] = Math.round(0.299 * rgba[index * 4] + 0.587 * rgba[index * 4 + 1] + 0.114 * rgba[index * 4 + 2]);
  }
  return { thumb, digest: hash(png).slice(0, 24) };
}

export async function composeReviewPages(prepared, entries, { longEdge = REVIEW_EDGE, rows: most = REVIEW_ROWS, renderFrame }) {
  ensureLabelFont();
  const scene = prepared.scene;
  const tile = tileSize(scene, Math.min(longEdge, Math.max(scene.width, scene.height)));
  const perRow = reviewColumns(tile.width);
  const perPage = perRow * most;
  const pad = 10, labelSize = 22, noteSize = 20, lineHeight = 28;
  const pages = [];
  for (let first = 0; first < entries.length; first += perPage) {
    const chunk = entries.slice(first, first + perPage);
    const columns = Math.min(perRow, chunk.length);
    const rows = Math.ceil(chunk.length / columns);
    const measure = createCanvas(1, 1).getContext("2d");
    // Each frame's strip: the label line and up to REVIEW_NOTE_LINES finding lines.
    const strips = chunk.map((entry) => {
      measure.font = `${labelSize}px kino-label, sans-serif`;
      const label = wrapText(measure, entry.label, tile.width - pad * 2, 2);
      measure.font = `${noteSize}px kino-label, sans-serif`;
      const notes = (entry.notes ?? []).slice(0, REVIEW_NOTE_LINES).flatMap((note) => wrapText(measure, note, tile.width - pad * 2, 1));
      return { label, notes };
    });
    const stripHeight = pad + lineHeight * Math.max(...strips.map((strip) => strip.label.length + strip.notes.length)) + pad / 2;
    const cell = { width: tile.width, height: tile.height + stripHeight };
    const { canvas, context } = createDarkCanvas(columns * cell.width + (columns - 1) * REVIEW_GAP + 2 * REVIEW_MARGIN, rows * cell.height + (rows - 1) * REVIEW_GAP + 2 * REVIEW_MARGIN);
    context.textBaseline = "middle";
    const frames = [];
    for (const [index, entry] of chunk.entries()) {
      const x = REVIEW_MARGIN + (index % columns) * (cell.width + REVIEW_GAP);
      const y = REVIEW_MARGIN + Math.floor(index / columns) * (cell.height + REVIEW_GAP);
      const rendered = entry.png ? { png: entry.png, key: entry.key } : await renderFrame(prepared, entry.time, tile.width, tile.height);
      // A gray line just outside the tile: each tile is the whole frame, never a crop, and a
      // dark frame's edges still show on the dark page (a centered card reads as centered).
      context.strokeStyle = REVIEW_OUTLINE;
      context.lineWidth = 2;
      context.strokeRect(x - 1, y - 1, tile.width + 2, tile.height + 2);
      context.drawImage(await loadImage(rendered.png), x, y, tile.width, tile.height);
      frames.push({ time: entry.time, key: rendered.key, width: tile.width, label: entry.label });
      let line = 0;
      const lineY = () => y + tile.height + pad + lineHeight * line + lineHeight / 2 - 4;
      context.font = `${labelSize}px kino-label, sans-serif`;
      context.fillStyle = "#ffffff";
      for (const text of strips[index].label) { context.fillText(text, x + pad, lineY()); line += 1; }
      context.font = `${noteSize}px kino-label, sans-serif`;
      context.fillStyle = BOARD_INK.flag;
      for (const text of strips[index].notes) { context.fillText(text, x + pad, lineY()); line += 1; }
    }
    pages.push({ png: canvas.toBuffer("image/png"), frames });
  }
  return pages;
}
