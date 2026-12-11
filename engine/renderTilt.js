import { mappedBounds, mergeBounds } from "./effectBounds.js";
import { inverse, layerMatrix, multiply } from "./geometry.js";
import { TILT_TOLERANCE, tiltPivot, tiltTriangles, tiltVisiblePart, tiltedBounds } from "./tilt.js";
import { ancestorsOnlyMove, escapeXml, finite, fmt, idFor, parentWorldMatrix } from "./renderSvgPrimitives.js";

// A live <video> (preview) inside a tilted layer: each triangle's <use> copy of the drawing is a
// new media element with its own decoder, yet Chromium draws no <foreignObject> inside a <use>.
const LIVE_VIDEO_BOX = /<foreignObject\b[^>]*>(?:(?!<\/foreignObject>)[\s\S])*?<video\b(?:(?!<\/foreignObject>)[\s\S])*<\/foreignObject>/g;

// The scene viewport (padded by 8 px) mapped back into this tilted layer's pivot-relative plane space.
function screenPolygonInTiltSpace(state, pivot, context) {
  const back = inverse(parentWorldMatrix(state.parentId, context));
  if (!back) return null;
  const margin = 8;
  return [
    [-margin, -margin],
    [context.width + margin, -margin],
    [context.width + margin, context.height + margin],
    [-margin, context.height + margin],
  ].map(([x, y]) => [back[0] * x + back[2] * y + back[4] - pivot.x, back[1] * x + back[3] * y + back[5] - pivot.y]);
}

// The triangles not wholly off screen (a margin around the scene), for a draft.
function onScreenTriangles(triangles, state, pivot, context) {
  const screen = screenPolygonInTiltSpace(state, pivot, context);
  if (!screen) return triangles;
  const area = screen.reduce((sum, [x, y], index) => {
    const [nx, ny] = screen[(index + 1) % 4];
    return sum + x * ny - nx * y;
  }, 0);
  const turn = area > 0 ? 1 : -1;
  const outside = (points) => screen.some(([x0, y0], index) => {
    const [x1, y1] = screen[(index + 1) % 4];
    return points.every(([x, y]) => turn * ((x1 - x0) * (y - y0) - (y1 - y0) * (x - x0)) < 0);
  });
  return triangles.filter(({ clip }) => !outside(clip));
}

function matrixReach(matrix) {
  const [a, b, c, d] = matrix;
  const sum = a * a + b * b + c * c + d * d;
  const det = a * d - b * c;
  return Math.sqrt((sum + Math.sqrt(Math.max(0, sum * sum - 4 * det * det))) / 2);
}

function triangleTiltTag(tag, layer, state, box, pivot, context) {
  if (context.interactiveMedia) tag = tag.replace(LIVE_VIDEO_BOX, "");
  const [rasterX, , , rasterY] = context.rasterMatrix;
  const outputScale = Math.min(1, Math.abs(rasterX), Math.abs(rasterY));
  let { triangles } = tiltTriangles(state, box, context.draft && outputScale > 0 ? TILT_TOLERANCE / outputScale : TILT_TOLERANCE);
  if (context.draft && !context.capture && ancestorsOnlyMove(state, context)) triangles = onScreenTriangles(triangles, state, pivot, context);
  const source = idFor(context, "tilt");
  const clips = [];
  const uses = [];
  for (const { matrix, clip, cell } of triangles) {
    const id = idFor(context, "tilt-cell");
    clips.push(`<pattern id="${id}" patternUnits="userSpaceOnUse" x="${fmt(cell.x)}" y="${fmt(cell.y)}" width="${fmt(cell.width)}" height="${fmt(cell.height)}" patternTransform="matrix(${matrix.map(fmt).join(" ")})"><use href="#${source}" transform="translate(${fmt(-cell.x)} ${fmt(-cell.y)})"/></pattern>`);
    uses.push(`<path d="M${clip.map(([x, y]) => `${fmt(x)} ${fmt(y)}`).join("L")}Z" fill="url(#${id})" shape-rendering="crispEdges"/>`);
  }
  let flatten = "";
  const outer = matrixReach(multiply(context.rasterMatrix, parentWorldMatrix(state.parentId, context)));
  const most = Math.max(0, ...triangles.map(({ matrix }) => matrixReach(matrix))) * outer;
  if (Number.isFinite(most) && most > 0) flatten = ` data-kino-flatten="${fmt(most)}" data-kino-box="${[box.x, box.y, box.width, box.height].map(fmt).join(" ")}"`;
  const projected = tiltedBounds(state, box);
  const moved = { x: projected.x + pivot.x, y: projected.y + pivot.y, width: projected.width, height: projected.height };
  if (context.renderedBounds.has(layer.id) && context.renderedBounds.get(layer.id)) context.renderedBounds.set(layer.id, moved);
  if (context.drawnBounds.has(layer.id) && context.drawnBounds.get(layer.id)) context.drawnBounds.set(layer.id, moved);
  return `<g data-tilt-layer-id="${escapeXml(String(layer.id ?? ""))}" transform="translate(${fmt(pivot.x)} ${fmt(pivot.y)})"><defs>${clips.join("")}<g id="${source}"${flatten}><g transform="translate(${fmt(-pivot.x)} ${fmt(-pivot.y)})">${tag}</g></g></defs>${uses.join("")}</g>`;
}

// FNV-1a over a string: tells the page whether a tilted layer's flat drawing changed.
function textHash(text) {
  let hash = 0x811c9dc5;
  for (let index = 0; index < text.length; index += 1) hash = Math.imul(hash ^ text.charCodeAt(index), 0x01000193);
  return (hash >>> 0).toString(36) + text.length.toString(36);
}

// The app's live picture (canvas mode) draws a tilted layer on the GPU (frontend/liveTilt.js).
function liveTiltTag(tag, state, box, pivot, context) {
  if (!context.canvas || context.design) return null;
  if (tag.includes("data-kino-live-tilt=")) {
    tag = tag.replace(/<g data-tilt-layer-id="[^"]*" data-kino-live-tilt="(l\d+)"[\s\S]*?<\/foreignObject><\/g>/g, (whole, key) => context.liveTilts.get(key)?.() ?? whole);
    if (tag.includes("data-kino-live-tilt=")) return null;
  }
  if (/<foreignObject|<text[\s>]|<video|<canvas/.test(tag)) return null;
  for (const match of tag.matchAll(/href="([^"]*)"/g)) if (!match[1].startsWith("#") && !match[1].startsWith("data:")) return null;
  const screen = screenPolygonInTiltSpace(state, pivot, context);
  if (!screen) return null;
  const part = tiltVisiblePart(state, box, screen);
  if (!part) return null;
  const us = part.plane.map(([u]) => u);
  const vs = part.plane.map(([, v]) => v);
  const step = 2 ** Math.ceil(Math.log2(Math.max(1, Math.max(...us) - Math.min(...us), Math.max(...vs) - Math.min(...vs)) / 8));
  const plane = { x: Math.max(box.x, Math.floor(Math.min(...us) / step) * step), y: Math.max(box.y, Math.floor(Math.min(...vs) / step) * step) };
  plane.width = Math.min(box.x + box.width, Math.ceil(Math.max(...us) / step) * step) - plane.x;
  plane.height = Math.min(box.y + box.height, Math.ceil(Math.max(...vs) / step) * step) - plane.y;
  const xs = part.points.map(([x]) => x);
  const ys = part.points.map(([, y]) => y);
  const left = Math.min(...xs);
  const top = Math.min(...ys);
  const width = Math.max(...xs) - left;
  const height = Math.max(...ys) - top;
  if (!(width > 0) || !(height > 0) || !(plane.width > 0) || !(plane.height > 0)) return null;
  const reach = Math.max(...part.points.map(([, , h]) => 1 / h));
  const source = idFor(context, "tilt");
  const attributes = [
    `data-kino-tilt="${source}"`,
    `data-kino-tilt-plane="${[plane.x, plane.y, plane.width, plane.height].map(fmt).join(" ")}"`,
    `data-kino-tilt-points="${part.points.map(([x, y, h], index) => [fmt(x - left), fmt(y - top), h.toFixed(6), fmt(part.plane[index][0]), fmt(part.plane[index][1])].join(" ")).join(" ")}"`,
    `data-kino-tilt-reach="${fmt(reach)}"`,
    `data-kino-tilt-key="${textHash(tag)}"`,
  ].join(" ");
  return `<g data-tilt-layer-id="" transform="translate(${fmt(pivot.x)} ${fmt(pivot.y)})"><defs><g id="${source}"><g transform="translate(${fmt(-pivot.x)} ${fmt(-pivot.y)})">${tag}</g></g></defs>` +
    `<foreignObject x="${fmt(left)}" y="${fmt(top)}" width="${fmt(width)}" height="${fmt(height)}"><canvas xmlns="http://www.w3.org/1999/xhtml" ${attributes} style="display:block;width:100%;height:100%"/></foreignObject></g>`;
}

// A layer turned in 3D (rotateX, rotateY; tilt.js).
export function tiltedTag(tag, node, state, context, paintBoundsInParent) {
  const { layer } = node;
  const pivot = tiltPivot(state);
  const painted = mergeBounds([context.renderedBounds.get(layer.id) ?? paintBoundsInParent(node, context),
    mappedBounds({ x: 0, y: 0, width: Math.max(0, finite(state.width)), height: Math.max(0, finite(state.height)) }, layerMatrix(state))]);
  if (!painted || !(painted.width > 0) || !(painted.height > 0)) return tag;
  const box = { x: painted.x - pivot.x - 2, y: painted.y - pivot.y - 2, width: painted.width + 4, height: painted.height + 4 };
  const live = liveTiltTag(tag, state, box, pivot, context);
  if (live) {
    const projected = tiltedBounds(state, box);
    const moved = { x: projected.x + pivot.x, y: projected.y + pivot.y, width: projected.width, height: projected.height };
    if (context.renderedBounds.get(layer.id)) context.renderedBounds.set(layer.id, moved);
    if (context.drawnBounds.get(layer.id)) context.drawnBounds.set(layer.id, moved);
    const key = `l${context.liveTilts.size}`;
    context.liveTilts.set(key, () => triangleTiltTag(tag, layer, state, box, pivot, context));
    return live.replace('data-tilt-layer-id=""', `data-tilt-layer-id="${escapeXml(String(layer.id ?? ""))}" data-kino-live-tilt="${key}"`);
  }
  return triangleTiltTag(tag, layer, state, box, pivot, context);
}
