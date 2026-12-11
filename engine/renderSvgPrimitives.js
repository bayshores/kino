import { evaluateLayer } from "./animation.js";
import { effectsAt } from "./effects/animation.js";
import { cutoutBorderSteps } from "./effects/glow.js";
import { effectiveBoxStyle } from "./boxStyles.js";
import { shadowAlpha, withShadowAlpha } from "./shadowInterpolation.js";
import { shadowStrength, stackedShadows } from "./stackedShadows.js";
import { stackedStrokes } from "./stackedStrokes.js";
import { styledStroke } from "./strokeStyles.js";
import { expandEffectBounds } from "./effectBounds.js";
import { shapePath } from "./shapes.js";
import { contourLengths, hasStrokePattern, trimDash } from "./strokeTrim.js";
import { repeaterOf } from "./repeater.js";
import { hatchOf, modifierReach, modifiersOf, modifyContours, penOf } from "./shapeModifiers.js";
import { penPath } from "./pen.js";
import { hatchPath } from "./hatch.js";
import { gradientCoordinates, isFillEnabled, pathGradientBounds } from "./paints.js";
import { pathBounds, parsePath, serializePath } from "./vectorPath.js";
import { IDENTITY, inverse, layerMatrix, multiply, pivotOf } from "./geometry.js";
import { lineArtPathAt } from "./lineArt.js";

const BLEND_MODES = new Set([
  "normal",
  "multiply",
  "screen",
  "overlay",
  "darken",
  "lighten",
  "color-dodge",
  "color-burn",
  "hard-light",
  "soft-light",
  "difference",
  "exclusion",
  "hue",
  "saturation",
  "color",
  "luminosity",
  // Add (linear dodge): the layer's color is added to what is below it, clipped at white.
  // CSS calls it plus-lighter. Resvg cannot draw it, so exports use Chromium for it
  // (backend/raster-policy.mjs).
  "add",
]);

const SAFE_COLOR =
  /^(?:#[\da-f]{3,8}|(?:rgba?|hsla?)\([\d.% ,/+\-]+\)|[a-z]{1,24}|currentColor)$/i;
const PATH_DATA_PATTERN = /^[MmLlHhVvCcSsQqTtAaZz0-9eE ,.\t\r\n+\-]+$/;

// Last filter step of an inverted alpha mask's drawing: black, its alpha kept (maskDefinition).
export const TO_BLACK = '<feColorMatrix type="matrix" values="0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0"/>';

export const finite = (value, fallback = 0) =>
  Number.isFinite(Number(value)) ? Number(value) : fallback;
export const fmt = (value) => String(Math.round(finite(value) * 10000) / 10000);

export function escapeXml(value) {
  return String(value ?? "").replace(
    /[&<>"']/g,
    (character) =>
      ({
        "&": "&amp;",
        "<": "&lt;",
        ">": "&gt;",
        '"': "&quot;",
        "'": "&apos;",
      })[character],
  );
}

export function safeColor(value, fallback = "none") {
  if (typeof value !== "string") return fallback;
  const color = value.trim();
  return SAFE_COLOR.test(color) ? color : fallback;
}

export function checkedNumber(value, fallback = 0, minimum = -1e6, maximum = 1e6) {
  const number = finite(value, fallback);
  return Math.max(minimum, Math.min(maximum, number));
}

export function idFor(context, kind) {
  // Border rendering derives a context with different hit behavior, but shares the same defs.
  // Keep the allocator shared too, so sibling borders cannot reuse a gradient or mask ID.
  context.ids.sequence += 1;
  return `${context.idPrefix}${kind}-${context.ids.sequence}`;
}

export function evaluatedState(layer, context, { unitIndex = 0, unitCount = 1, unit } = {}) {
  const evaluated = evaluateLayer(layer, context.time, {
    unitIndex,
    unitCount,
    ...(unit ? { unit } : {}),
    fonts: context.fonts,
    // The renderer only reads the animations: share them (and, in the live preview, whose
    // documents are replaced and never changed in place, their sorted lists) between frames.
    shareAnimations: context.interactiveMedia ? "remember" : true,
  });
  // evaluateLayer's result is already a new copy of the layer with its values (a script layer's
  // `values` are its inputs, not the layer's state). Traced line art draws the drawing its clip
  // shows now, from the side file the drawing loaded (lineArt.js).
  if (layer.lineArt && layer.type === "path" && context.lineArt) {
    const path = lineArtPathAt(layer, context.lineArt, context.time, context.layersById);
    if (path !== null) evaluated.path = path;
  }
  return evaluated;
}

// A drawing reads a layer several times (backdrops, its children's matrices, bounds), so its
// state at the drawing's time is worked out once. Read only: getAnimatedLayer gives a copy.
export function shownState(layer, context) {
  if (context.design) return effectiveBoxStyle(layer);
  const saved = context.animated.get(layer);
  if (saved && saved.time === context.time) return saved.state;
  const state = evaluatedState(layer, context);
  context.animated.set(layer, { time: context.time, state });
  return state;
}

// The layer at the drawing's time (as designed in Design mode). The drawing's fonts measure
// Auto height text that a Resize rewraps (animation.js addAutoTextHeights).
export function getAnimatedLayer(layer, context, unitIndex = 0, unitCount = 1, unit) {
  if (context.design) return { ...effectiveBoxStyle(layer) };
  if (unitIndex === 0 && unitCount === 1 && !unit) return { ...shownState(layer, context) };
  return evaluatedState(layer, context, { unitIndex, unitCount, unit });
}

export function parentWorldMatrix(id, context) {
  if (!id || !context.layersById.has(id)) return IDENTITY;
  if (!context.worldMatrices.has(id)) {
    const parent = context.layersById.get(id);
    const shown = shownState(parent, context);
    context.worldMatrices.set(id, multiply(parentWorldMatrix(parent.parentId, context), layerMatrix(shown)));
  }
  return context.worldMatrices.get(id);
}

// resvg 2.6.2 aborts in fit_to_rect when an offscreen clipping group's bounds do not
// intersect its raster surface. Transparent geometry around the scene center keeps bounds
// valid. Nested clips share that point; it paints nothing and takes no canvas hits. Keeping
// this in SVG also protects PNG/video/GIF exports without changing the browser's artwork.
function rasterClipRectangle(state, context, extraTransform = IDENTITY) {
  if (context.canvas) return null;
  let matrix = multiply(multiply(parentWorldMatrix(state.parentId, context), layerMatrix(state)), extraTransform);
  if (context.captureInverse) matrix = multiply(context.captureInverse, matrix);
  const local = inverse(matrix);
  if (!local) return null;
  const center = context.captureBounds
    ? { x: context.captureBounds.x + context.captureBounds.width / 2, y: context.captureBounds.y + context.captureBounds.height / 2 }
    : { x: context.width / 2, y: context.height / 2 };
  const cx = local[0] * center.x + local[2] * center.y + local[4];
  const cy = local[1] * center.x + local[3] * center.y + local[5];
  // Retain a nonzero extent in the native renderer's float32 local coordinates even under
  // very large nested scales. A tiny inverse-transformed pixel can otherwise round to zero.
  const halfWidth = Math.max(1, (Math.abs(local[0]) + Math.abs(local[2])) * 2, Math.abs(cx) * 1e-5);
  const halfHeight = Math.max(1, (Math.abs(local[1]) + Math.abs(local[3])) * 2, Math.abs(cy) * 1e-5);
  return { x: cx - halfWidth, y: cy - halfHeight, width: halfWidth * 2, height: halfHeight * 2 };
}

export function rasterClipBounds(state, context, extraTransform = IDENTITY) {
  const box = rasterClipRectangle(state, context, extraTransform);
  return box ? `<rect x="${box.x}" y="${box.y}" width="${box.width}" height="${box.height}" fill="transparent" pointer-events="none"/>` : "";
}

export const hasFilterEffect = (state) =>
  state.blur > 0 || (state.shadow && shadowAlpha(state.shadow.color) > 0) || stackedShadows(state).length > 0;

// Ancestor effects (blur, shadow, copies) can bring an otherwise offscreen child back into view.
// True when every ancestor merely transforms/composites its paint, so offscreen paint can go.
export function ancestorsOnlyMove(state, context) {
  let parent = state.parentId;
  while (parent && context.layersById.has(parent)) {
    const source = context.layersById.get(parent);
    const shown = shownState(source, context);
    if (hasFilterEffect(shown) || shown.effectPreset || effectsAt(source, context.time).length || repeaterOf(shown)) return false;
    parent = source.parentId;
  }
  return true;
}

// Turns about the pivot (geometry.js pivotOf: the anchor, else the center); skewY only when set.
export function transformFor(state) {
  const width = finite(state.width);
  const height = finite(state.height);
  const [px, py] = pivotOf(state, width, height);
  const skewY = state.skewY ? ` skewY(${fmt(state.skewY)})` : "";
  return `translate(${fmt(state.x)} ${fmt(state.y)}) translate(${fmt(px)} ${fmt(py)}) rotate(${fmt(state.rotation)}) scale(${fmt(state.scaleX ?? 1)} ${fmt(state.scaleY ?? 1)}) skewX(${fmt(state.skewX ?? 0)})${skewY} translate(${fmt(-px)} ${fmt(-py)})`;
}

// Our glass design rounds a square box's bevel as Depth grows. Existing larger
// corners remain intact. Other vector shapes keep their exact silhouettes.
export function glassSilhouetteState(state) {
  if (!state.glass?.enabled) return state;
  const radius = Math.min(state.width, state.height) * 0.225 * checkedNumber(state.glass.depth, 50, 0, 100) / 100;
  return {
    ...state,
    radius: Math.max(state.radius ?? 0, radius),
    ...(Array.isArray(state.cornerRadii) ? { cornerRadii: state.cornerRadii.map((value) => Math.max(value, radius)) } : {}),
  };
}

export function paintFor(layer, context, bounds) {
  const fill = layer.fill;
  if (fill && typeof fill === "object") {
    if (!["linear", "radial"].includes(fill.type) || !Array.isArray(fill.stops) || fill.stops.length < 2) {
      throw new Error(`Layer “${layer.name ?? layer.id}” has an invalid gradient.`);
    }
    const id = idFor(context, "gradient");
    const { start, end } = gradientCoordinates(fill, bounds);
    const stops = fill.stops
      .map(
        (stop) =>
          `<stop offset="${fmt(checkedNumber(stop.offset, 0, 0, 1) * 100)}%" stop-color="${escapeXml(safeColor(stop.color, "#000000"))}"/>`,
      )
      .join("");
    const definition =
      fill.type === "radial"
        ? `<radialGradient id="${id}" gradientUnits="userSpaceOnUse" cx="${fmt(start[0])}" cy="${fmt(start[1])}" r="${fmt(Math.hypot(end[0] - start[0], end[1] - start[1]))}">${stops}</radialGradient>`
        : `<linearGradient id="${id}" gradientUnits="userSpaceOnUse" x1="${fmt(start[0])}" y1="${fmt(start[1])}" x2="${fmt(end[0])}" y2="${fmt(end[1])}">${stops}</linearGradient>`;
    context.defs.push(definition);
    return `url(#${id})`;
  }
  return safeColor(fill, "none");
}

// The fill to draw: "none" when the layer's Fill is turned off (its paint stays stored).
export function fillPaintFor(state, context, bounds) {
  return isFillEnabled(state) ? paintFor(state, context, bounds) : "none";
}

export function filterFor(layer, context, bounds = null, last = "") {
  const blur = Math.max(0, checkedNumber(layer.blur, 0, 0, 1000));
  const single =
    layer.shadow && typeof layer.shadow === "object" && shadowAlpha(layer.shadow.color) > 0 ? layer.shadow : null;
  const passes = [...(single ? [single] : []), ...stackedShadows(layer)];
  const shadow = passes.length > 0;
  if (!blur && !shadow && !last) return "";
  const id = idFor(context, "filter");
  const effects = [];
  if (shadow) {
    // Spell out the drop-shadow filter: the rasterizer's feDropShadow shorthand brightens
    // non-primary RGB colors under sRGB filters. Pre-map offsets for resvg rotation/skew.
    const matrix = context.raster ? multiply(parentWorldMatrix(layer.parentId, context), layerMatrix(layer)) : null;
    const border = layer.cutoutOf ? cutoutBorderSteps(finite(layer.width), finite(layer.height), "shadow-border") : [];
    effects.push(...border);
    const paints = passes.map((pass, index) => {
      const tag = index ? `-${index}` : "";
      const shadowColor = withShadowAlpha(pass.color, 1);
      let dx = pass.x;
      let dy = pass.y;
      if (matrix) {
        const [a, b, c, d] = matrix;
        const sx = Math.hypot(a, c);
        const sy = Math.hypot(b, d);
        dx = sx > 1e-12 ? (a * pass.x + c * pass.y) / sx : 0;
        dy = sy > 1e-12 ? (b * pass.x + d * pass.y) / sy : 0;
      }
      effects.push(
        `<feGaussianBlur in="SourceAlpha" stdDeviation="${fmt(Math.max(0, finite(pass.blur)) / 2)}" result="shadow-blur${tag}"/>` +
        `<feOffset in="shadow-blur${tag}" dx="${fmt(dx)}" dy="${fmt(dy)}" result="shadow-offset${tag}"/>` +
        `<feFlood flood-color="${escapeXml(shadowColor)}" flood-opacity="${pass === single ? shadowAlpha(pass.color) : shadowStrength(pass)}" result="shadow-color${tag}"/>` +
        `<feComposite in="shadow-color${tag}" in2="shadow-offset${tag}" operator="in" result="shadow-paint${tag}"/>` +
        (border.length ? `<feComposite in="shadow-paint${tag}" in2="shadow-border" operator="in" result="shadow-paint${tag}"/>` : ""),
      );
      return `<feMergeNode in="shadow-paint${tag}"/>`;
    });
    effects.push(`<feMerge result="shadowed">${paints.join("")}<feMergeNode in="SourceGraphic"/></feMerge>`);
  }
  if (blur)
    effects.push(`<feGaussianBlur in="${shadow ? "shadowed" : "SourceGraphic"}" stdDeviation="${fmt(blur / 2)}" result="blurred"/>`);
  if (last) effects.push(last);
  let region = 'x="-100%" y="-100%" width="300%" height="300%"';
  if (bounds) {
    const box = expandEffectBounds(bounds, layer);
    region = `filterUnits="userSpaceOnUse" x="${fmt(box.x)}" y="${fmt(box.y)}" width="${fmt(Math.max(1, box.width))}" height="${fmt(Math.max(1, box.height))}"`;
  }
  context.defs.push(`<filter id="${id}" ${region} color-interpolation-filters="sRGB">${effects.join("")}</filter>`);
  return ` filter="url(#${id})"`;
}

export function blendStyle(layer) {
  const mode = String(layer.blendMode ?? "normal").toLowerCase();
  if (!BLEND_MODES.has(mode))
    throw new Error(`Layer “${layer.name ?? layer.id}” uses unsupported blend mode “${mode}”.`);
  return mode === "normal" ? "" : ` style="mix-blend-mode:${mode === "add" ? "plus-lighter" : mode}"`;
}

function offFillClickArea(state, context, value) {
  return context.canvas && !isFillEnabled(state) ? ` pointer-events="${value}"` : "";
}

function patternStroke(d, state) {
  return (attributes) => contourLengths(d).map((contour) => {
    const dash = trimDash(contour.length, state);
    if (!dash) return `<path d="${escapeXml(contour.d)}" ${attributes}/>`;
    if (!dash.array.length) return "";
    return `<path d="${escapeXml(contour.d)}" ${attributes} stroke-dasharray="${dash.array.map(fmt).join(" ")}" stroke-dashoffset="${fmt(dash.offset)}"/>`;
  }).join("");
}

function alignedStroke(element, stroked, attributes, alignment, weight, bounds, context) {
  if (alignment === "center") return stroked(attributes);
  const id = idFor(context, "stroke");
  if (alignment === "inside") {
    context.defs.push(`<clipPath id="${id}" clipPathUnits="userSpaceOnUse">${element('fill="white" stroke="none"')}</clipPath>`);
    return `<g clip-path="url(#${id})">${context.rasterClipBounds ?? ""}${stroked(attributes)}</g>`;
  }
  if (alignment !== "outside") throw new Error(`Unsupported stroke position “${alignment}”.`);
  const margin = weight * 10 + 1;
  context.defs.push(`<mask id="${id}" maskUnits="userSpaceOnUse" maskContentUnits="userSpaceOnUse" x="${fmt(bounds.x - margin)}" y="${fmt(bounds.y - margin)}" width="${fmt(bounds.width + margin * 2)}" height="${fmt(bounds.height + margin * 2)}" style="mask-type:luminance"><rect x="${fmt(bounds.x - margin)}" y="${fmt(bounds.y - margin)}" width="${fmt(bounds.width + margin * 2)}" height="${fmt(bounds.height + margin * 2)}" fill="white"/>${element('fill="black" stroke="none"')}</mask>`);
  return `<g mask="url(#${id})">${context.rasterClipBounds ?? ""}${stroked(attributes)}</g>`;
}

export function listStrokes(element, state, context, bounds, pathData = null) {
  return stackedStrokes(state).map((entry) => {
    const alignment = entry.align ?? "center";
    const opacity = entry.opacity ?? 1;
    if (entry.style === "neon" || entry.taper) {
      const blur = (radius) => {
        const id = idFor(context, "stroke-blur");
        const margin = radius * 3 + Math.max(entry.width, entry.glow ?? 0);
        context.defs.push(`<filter id="${id}" filterUnits="userSpaceOnUse" x="${fmt(bounds.x - margin)}" y="${fmt(bounds.y - margin)}" width="${fmt(bounds.width + margin * 2)}" height="${fmt(bounds.height + margin * 2)}" color-interpolation-filters="sRGB"><feGaussianBlur stdDeviation="${fmt(Math.max(0.01, radius))}"/></filter>`);
        return ` filter="url(#${id})"`;
      };
      const marked = styledStroke({ ...entry, color: escapeXml(entry.color) }, { line: element, pathData, blur });
      return alignedStroke(element, () => marked, "", alignment, entry.width, bounds, context);
    }
    const attributes = `fill="none" stroke="${escapeXml(entry.color)}" stroke-width="${fmt(alignment === "center" ? entry.width : entry.width * 2)}"${opacity < 1 ? ` stroke-opacity="${fmt(opacity)}"` : ""} stroke-linecap="${entry.cap ?? "butt"}" stroke-linejoin="${entry.join ?? "miter"}" stroke-miterlimit="10"`;
    const patternState = { ...state, dash: entry.dash ?? [] };
    const stroked = pathData && hasStrokePattern(patternState) ? patternStroke(pathData(), patternState)
      : entry.dash ? (more) => element(`${more} stroke-dasharray="${entry.dash.map(fmt).join(" ")}"`) : element;
    return alignedStroke(element, stroked, attributes, alignment, entry.width, bounds, context);
  }).join("");
}

function singleStrokePainted(element, state, context, fill, bounds, paintBounds, strokeElement) {
  const weight = Math.max(0, finite(state.strokeWidth));
  const alignment = state.strokeAlign ?? "center";
  const fillGraphic = element(`fill="${escapeXml(fill)}" stroke="none"${offFillClickArea(state, context, "visibleFill")}`);
  if (!weight) return fillGraphic;
  const stroke = paintFor({ ...state, fill: state.stroke }, context, paintBounds);
  if (stroke === "none") return fillGraphic;
  const strokeAttributes = `fill="none" stroke="${escapeXml(stroke)}" stroke-width="${fmt(alignment === "center" ? weight : weight * 2)}" stroke-linecap="butt" stroke-linejoin="miter" stroke-miterlimit="10"`;
  if (alignment === "center" && strokeElement) return `${fillGraphic}${strokeElement(strokeAttributes)}`;
  if (alignment === "center")
    return element(`fill="${escapeXml(fill)}" ${strokeAttributes.replace('fill="none" ', "")}${offFillClickArea(state, context, "visible")}`);
  return `${fillGraphic}${alignedStroke(element, strokeElement ?? element, strokeAttributes, alignment, weight, bounds, context)}`;
}

export function paintedVector(element, state, context, fill, bounds, paintBounds = bounds, strokeElement = null, pathData = null) {
  const painted = singleStrokePainted(element, state, context, fill, bounds, paintBounds, strokeElement);
  return stackedStrokes(state).length ? `${painted}${listStrokes(element, state, context, bounds, pathData)}` : painted;
}

// A path layer's data stretched from its pathBounds to the layer's box.
function scaledPathData(layer, state, path, width, height) {
  const bounds = state.pathBounds ?? layer.pathBounds;
  const scaleX = bounds && finite(bounds.width) > 0 ? width / finite(bounds.width) : 1;
  const scaleY = bounds && finite(bounds.height) > 0 ? height / finite(bounds.height) : 1;
  const point = ([x, y]) => [x * scaleX, y * scaleY];
  return scaleX === 1 && scaleY === 1 ? path : serializePath(parsePath(path).map((contour) => ({
    start: point(contour.start),
    closed: contour.closed,
    segments: contour.segments.map((segment) => ({ c1: point(segment.c1), c2: point(segment.c2), end: point(segment.end) })),
  })));
}

// Shared path validation, box scaling, and gradient bounds for plain, modified, and pen paths.
function resolveShapeSource(layer, state, width, height, { validatePath = true } = {}) {
  const box = { x: 0, y: 0, width, height };
  if (layer.type !== "path") return { source: shapePath(layer.type, state), paintBounds: box };
  const path = String(state.path ?? "");
  if (!path.trim()) return { source: null, paintBounds: box };
  if (validatePath && !PATH_DATA_PATTERN.test(path))
    throw new Error(`Path layer “${layer.name ?? layer.id}” contains invalid SVG path data.`);
  const source = scaledPathData(layer, state, path, width, height);
  const paintBounds = layer.convertedFrom ? box : pathGradientBounds(pathBounds(source), box);
  return { source, paintBounds };
}

function modifiedGeometry(layer, state, context, paint, width, height) {
  const { source, paintBounds } = resolveShapeSource(layer, state, width, height);
  if (!source) return "";
  const d = serializePath(modifyContours(parsePath(source), { ...state, type: layer.type }, context.time));
  if (!d.trim()) return "";
  const fillRule = layer.type === "path" && state.fillRule === "evenodd" ? "evenodd" : "nonzero";
  const reach = modifierReach({ ...state, type: layer.type });
  return paint((attributes) => `<path d="${escapeXml(d)}" fill-rule="${fillRule}" ${attributes}/>`, paintBounds, d,
    { x: -reach, y: -reach, width: width + reach * 2, height: height + reach * 2 });
}

function penGeometry(layer, state, context, overrides, width, height) {
  const typed = { ...state, type: layer.type };
  const pen = penOf(typed);
  const hatch = overrides.fill === undefined && isFillEnabled(state) ? hatchOf(typed, context.time) : null;
  const { source, paintBounds } = resolveShapeSource(layer, state, width, height, { validatePath: false });
  const hatchPaint = hatch && source ? paintFor(state, context, paintBounds) : "none";
  const fill = geometry(layer, {
    ...state,
    penSize: 0,
    fillStyle: "solid",
    ...(pen ? { strokeWidth: 0 } : {}),
    ...(hatchPaint !== "none" ? { fillEnabled: false } : {}),
  }, context, overrides);
  if (!source) return fill;
  const hatched = hatchPaint !== "none" ? hatchPath(source, typed, context.time) : "";
  const d = pen ? penPath(source, typed, context.time) : "";
  const stroke = d ? paintFor({ ...state, fill: state.stroke }, context, paintBounds) : "none";
  return `${fill}${hatched ? `<path d="${escapeXml(hatched)}" fill="${escapeXml(hatchPaint)}" fill-rule="nonzero"/>` : ""}${stroke === "none" ? "" : `<path d="${escapeXml(d)}" fill="${escapeXml(stroke)}" fill-rule="nonzero"/>`}`;
}

export function geometry(layer, state, context, overrides = {}) {
  const width = Math.max(0, finite(state.width));
  const height = Math.max(0, finite(state.height));
  if (penOf({ ...state, type: layer.type }) || hatchOf({ ...state, type: layer.type }))
    return penGeometry(layer, state, context, overrides, width, height);
  const patterned = finite(state.strokeWidth) > 0 && hasStrokePattern(state);
  const paint = (element, bounds = { x: 0, y: 0, width, height }, d = null, strokeBounds = bounds) => {
    const fill = overrides.fill ?? fillPaintFor(state, context, bounds);
    const pathData = () => d ?? shapePath(layer.type, state);
    const stroke = patterned ? patternStroke(pathData(), state) : null;
    return paintedVector(element, state, context, fill, strokeBounds, bounds, stroke, pathData);
  };
  if (modifiersOf({ ...state, type: layer.type })) return modifiedGeometry(layer, state, context, paint, width, height);
  if (layer.type === "rectangle") {
    if (Array.isArray(state.cornerRadii))
      return paint((attributes) => `<path d="${escapeXml(shapePath(layer.type, state))}" ${attributes}/>`);
    const radius = Math.max(0, Math.min(finite(state.radius), width / 2, height / 2));
    return paint((attributes) => `<rect x="0" y="0" width="${fmt(width)}" height="${fmt(height)}" rx="${fmt(radius)}" ry="${fmt(radius)}" ${attributes}/>`);
  }
  if (layer.type === "ellipse") {
    if (finite(state.donut) !== 0 || finite(state.sweep, 1) !== 1)
      return paint((attributes) => `<path d="${escapeXml(shapePath(layer.type, state))}" ${attributes}/>`);
    return paint((attributes) => `<ellipse cx="${fmt(width / 2)}" cy="${fmt(height / 2)}" rx="${fmt(width / 2)}" ry="${fmt(height / 2)}" ${attributes}/>`);
  }
  if (layer.type === "star")
    return paint((attributes) => `<path d="${escapeXml(shapePath(layer.type, state))}" ${attributes}/>`);
  if (layer.type === "path") {
    const { source, paintBounds } = resolveShapeSource(layer, state, width, height);
    if (!source) return "";
    const fillRule = state.fillRule === "evenodd" ? "evenodd" : "nonzero";
    return paint((attributes) => `<path d="${escapeXml(source)}" fill-rule="${fillRule}" ${attributes}/>`, paintBounds, source);
  }
  return "";
}
