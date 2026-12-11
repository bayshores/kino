import { IDENTITY, multiply } from "./geometry.js";

export const NAMED_COLORS = {
  black: "#000000", white: "#ffffff", red: "#ff0000", green: "#008000", blue: "#0000ff",
  yellow: "#ffff00", cyan: "#00ffff", aqua: "#00ffff", magenta: "#ff00ff", fuchsia: "#ff00ff",
  gray: "#808080", grey: "#808080", silver: "#c0c0c0", maroon: "#800000", olive: "#808000",
  lime: "#00ff00", teal: "#008080", navy: "#000080", purple: "#800080", orange: "#ffa500",
  pink: "#ffc0cb", coral: "#ff7f50", crimson: "#dc143c", gold: "#ffd700", khaki: "#f0e68c",
  violet: "#ee82ee", indigo: "#4b0082", beige: "#f5f5dc", tan: "#d2b48c", salmon: "#fa8072",
  tomato: "#ff6347", turquoise: "#40e0d0", orchid: "#da70d6", plum: "#dda0dd", skyblue: "#87ceeb",
  darkblue: "#00008b", darkgreen: "#006400", darkgray: "#a9a9a9", darkgrey: "#a9a9a9",
  lightgray: "#d3d3d3", lightgrey: "#d3d3d3", slategray: "#708090", slateblue: "#6a5acd",
  rebeccapurple: "#663399",
};

const PRESENTATION_PROPERTIES = new Set([
  "color", "display", "fill", "fill-opacity", "fill-rule", "font-family", "font-size",
  "font-style", "font-weight", "letter-spacing", "mix-blend-mode", "opacity", "stroke",
  "stroke-dasharray", "stroke-dashoffset", "stroke-linecap", "stroke-linejoin", "stroke-miterlimit",
  "stroke-opacity", "stroke-width", "stop-color", "stop-opacity", "text-anchor", "visibility",
  "dominant-baseline", "line-height",
]);

const INHERITED_PROPERTIES = new Set([
  "color", "fill", "fill-opacity", "fill-rule", "font-family", "font-size", "font-style",
  "font-weight", "letter-spacing", "stroke", "stroke-dasharray", "stroke-dashoffset",
  "stroke-linecap", "stroke-linejoin", "stroke-miterlimit", "stroke-opacity", "stroke-width",
  "text-anchor", "visibility", "dominant-baseline", "line-height",
]);

const ALLOWED_ATTRIBUTES = new Set([
  "id", "xmlns", "xmlns:xlink", "x", "y", "width", "height", "x1", "y1", "x2", "y2",
  "cx", "cy", "r", "rx", "ry", "fx", "fy", "points", "d", "transform", "viewBox",
  "preserveAspectRatio", "style", "class", "fill", "fill-opacity", "fill-rule",
  "stroke", "stroke-opacity", "stroke-width", "stroke-linecap", "stroke-linejoin",
  "stroke-miterlimit", "stroke-dasharray", "stroke-dashoffset", "opacity", "display",
  "visibility", "font-family", "font-size", "font-weight", "font-style", "letter-spacing",
  "text-anchor", "dominant-baseline", "color", "mix-blend-mode", "offset",
  "stop-color", "stop-opacity", "gradientUnits", "gradientTransform", "spreadMethod",
  "href", "xlink:href",
]);

const SUPPORTED_BLEND_MODES = new Set([
  "normal", "multiply", "screen", "overlay", "darken", "lighten", "color-dodge",
  "color-burn", "hard-light", "soft-light", "difference", "exclusion", "hue",
  "saturation", "color", "luminosity",
]);

const SVG_TRANSFORMS = /([a-zA-Z]+)\s*\(([^)]*)\)/g;
const NUMBER = /^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i;

export function fail(message) {
  throw new Error(`SVG import: ${message}`);
}

export function getAttribute(element, name) {
  return element?.hasAttribute?.(name) ? element.getAttribute(name) : null;
}

export function finiteNumber(value, label, { min = -1_000_000, max = 1_000_000 } = {}) {
  const number = Number(value);
  if (!Number.isFinite(number) || number < min || number > max)
    fail(`${label} must be a finite number from ${min} to ${max}.`);
  return number;
}

export function parseNumberList(value, label) {
  const tokens = String(value).trim().replace(/,/g, " ").split(/\s+/).filter(Boolean);
  if (!tokens.length || tokens.some((token) => !NUMBER.test(token)))
    fail(`${label} contains invalid numbers.`);
  if (tokens.length > 20_000) fail(`${label} contains too many coordinate values.`);
  return tokens.map((token) => finiteNumber(token, label));
}

export function parseLength(value, fallback, axisSize, label, { percent = true } = {}) {
  if (value == null || String(value).trim() === "") return fallback;
  const match = String(value).trim().match(/^([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)(px|pt|pc|mm|cm|in|%)?$/i);
  if (!match) fail(`${label} uses an unsupported length unit.`);
  let result = finiteNumber(match[1], label);
  const unit = (match[2] || "").toLowerCase();
  if (unit === "%") {
    if (!percent) fail(`${label} cannot use a percentage here.`);
    result = (result / 100) * axisSize;
  } else if (unit === "pt") result *= 96 / 72;
  else if (unit === "pc") result *= 16;
  else if (unit === "mm") result *= 96 / 25.4;
  else if (unit === "cm") result *= 96 / 2.54;
  else if (unit === "in") result *= 96;
  if (!Number.isFinite(result) || Math.abs(result) > 1_000_000)
    fail(`${label} is outside the supported range.`);
  return result;
}

export function translate(x, y) {
  return [1, 0, 0, 1, x, y];
}

export function scale(x, y = x) {
  return [x, 0, 0, y, 0, 0];
}

export function parseTransform(value) {
  if (!value || !String(value).trim()) return IDENTITY;
  const source = String(value).trim();
  let cursor = 0;
  let matrix = IDENTITY;
  SVG_TRANSFORMS.lastIndex = 0;
  let match;
  while ((match = SVG_TRANSFORMS.exec(source))) {
    if (source.slice(cursor, match.index).replace(/[\s,]/g, ""))
      fail("transform contains unsupported syntax.");
    const args = parseNumberList(match[2], "transform");
    let next;
    const name = match[1];
    if (name === "matrix" && args.length === 6) next = args;
    else if (name === "translate" && (args.length === 1 || args.length === 2))
      next = translate(args[0], args[1] || 0);
    else if (name === "scale" && (args.length === 1 || args.length === 2))
      next = scale(args[0], args[1] ?? args[0]);
    else if (name === "rotate" && (args.length === 1 || args.length === 3)) {
      const radians = (args[0] * Math.PI) / 180;
      const rotation = [Math.cos(radians), Math.sin(radians), -Math.sin(radians), Math.cos(radians), 0, 0];
      next = args.length === 3
        ? multiply(translate(args[1], args[2]), multiply(rotation, translate(-args[1], -args[2])))
        : rotation;
    } else if (name === "skewX" && args.length === 1) {
      next = [1, 0, Math.tan((args[0] * Math.PI) / 180), 1, 0, 0];
    } else if (name === "skewY" && args.length === 1) {
      next = [1, Math.tan((args[0] * Math.PI) / 180), 0, 1, 0, 0];
    } else fail(`transform function ${name} is unsupported or has the wrong arguments.`);
    matrix = multiply(matrix, next);
    cursor = SVG_TRANSFORMS.lastIndex;
  }
  if (!cursor || source.slice(cursor).replace(/[\s,]/g, ""))
    fail("transform contains unsupported syntax.");
  if (matrix.some((item) => !Number.isFinite(item) || Math.abs(item) > 1_000_000))
    fail("transform exceeds the supported range.");
  return matrix;
}

function parseColor(value, label) {
  const source = String(value ?? "").trim().toLowerCase();
  if (source === "none" || source === "transparent")
    return { color: "#000000", alpha: 0 };
  let color = NAMED_COLORS[source] ?? source;
  if (/^#[\da-f]{3,4}$/i.test(color)) {
    const digits = color.slice(1);
    color = `#${[...digits].map((digit) => digit + digit).join("")}`;
  }
  if (/^#[\da-f]{6}$/i.test(color))
    return { color: color.toLowerCase(), alpha: 1 };
  if (/^#[\da-f]{8}$/i.test(color))
    return { color: color.slice(0, 7).toLowerCase(), alpha: parseInt(color.slice(7), 16) / 255 };
  const rgb = color.match(/^rgba?\((.*)\)$/i);
  if (rgb) {
    const parts = rgb[1].trim().replace(/\s*\/\s*/, ",").split(/[\s,]+/).filter(Boolean);
    if (parts.length !== 3 && parts.length !== 4)
      fail(`${label} has an invalid rgb() color.`);
    const channels = parts.slice(0, 3).map((part) => {
      if (part.endsWith("%"))
        return Math.round(Math.max(0, Math.min(100, finiteNumber(part.slice(0, -1), label))) * 2.55);
      return Math.round(Math.max(0, Math.min(255, finiteNumber(part, label))));
    });
    const alpha = parts.length === 4
      ? parts[3].endsWith("%")
        ? Math.max(0, Math.min(100, finiteNumber(parts[3].slice(0, -1), label))) / 100
        : Math.max(0, Math.min(1, finiteNumber(parts[3], label)))
      : 1;
    return {
      color: `#${channels.map((part) => part.toString(16).padStart(2, "0")).join("")}`,
      alpha,
    };
  }
  fail(`${label} uses an unsupported color value (${source || "empty"}).`);
}

function withOpacity(colorValue, opacityValue, label) {
  const { color, alpha } = parseColor(colorValue, label);
  const opacity = Math.max(0, Math.min(1, finiteNumber(opacityValue, `${label} opacity`, { min: 0, max: 1 })));
  const combined = Math.round(alpha * opacity * 255);
  return `${color}${combined.toString(16).padStart(2, "0")}`;
}

function parseStyleAttribute(element, warnings) {
  const result = {};
  const raw = getAttribute(element, "style");
  if (!raw) return result;
  for (const declaration of raw.split(";")) {
    if (!declaration.trim()) continue;
    const colon = declaration.indexOf(":");
    if (colon < 1) {
      warnings.add("An inline style declaration could not be parsed.");
      continue;
    }
    const key = declaration.slice(0, colon).trim().toLowerCase();
    const value = declaration.slice(colon + 1).trim().replace(/\s*!important\s*$/i, "");
    if (!PRESENTATION_PROPERTIES.has(key)) {
      warnings.add(`Inline style property “${key}” is not represented in the layer model.`);
      continue;
    }
    result[key] = value;
  }
  return result;
}

const DEFAULT_STYLE = Object.freeze({
  color: "black",
  fill: "black",
  "fill-opacity": "1",
  "fill-rule": "nonzero",
  "font-family": "Arial",
  "font-size": "16",
  "font-style": "normal",
  "font-weight": "400",
  "letter-spacing": "0",
  opacity: "1",
  stroke: "none",
  "stroke-dasharray": "none",
  "stroke-dashoffset": "0",
  "stroke-linecap": "butt",
  "stroke-linejoin": "miter",
  "stroke-miterlimit": "4",
  "stroke-opacity": "1",
  "stroke-width": "1",
  "text-anchor": "start",
  visibility: "visible",
  "dominant-baseline": "auto",
  "mix-blend-mode": "normal",
});

export function styleFor(element, inherited, warnings) {
  const style = {};
  for (const [key, value] of Object.entries(inherited))
    if (INHERITED_PROPERTIES.has(key)) style[key] = value;
  for (const key of PRESENTATION_PROPERTIES) {
    const value = getAttribute(element, key);
    if (value != null) style[key] = value.trim();
  }
  Object.assign(style, parseStyleAttribute(element, warnings));
  for (const [key, value] of Object.entries(style)) {
    if (value === "inherit" && inherited[key] != null) style[key] = inherited[key];
  }
  const fillRule = String(style["fill-rule"] ?? "nonzero").trim().toLowerCase();
  if (fillRule === "inherit") {
    style["fill-rule"] = inherited["fill-rule"] ?? "nonzero";
  } else if (fillRule === "nonzero" || fillRule === "evenodd") {
    style["fill-rule"] = fillRule;
  } else {
    warnings.add("SVG fill-rule values other than nonzero and evenodd are ignored.");
    style["fill-rule"] = inherited["fill-rule"] ?? "nonzero";
  }
  for (const [key, fallback] of Object.entries(DEFAULT_STYLE)) style[key] ??= fallback;
  return style;
}

export function parseOpacity(style, property) {
  const raw = String(style[property] ?? 1).trim();
  return raw.endsWith("%")
    ? finiteNumber(raw.slice(0, -1), property, { min: 0, max: 100 }) / 100
    : finiteNumber(raw, property, { min: 0, max: 1 });
}

function parseColorPaint(value, opacity, gradients, warnings, label) {
  const source = String(value).trim();
  const url = source.match(/^url\(\s*['"]?#([\w.-]+)['"]?\s*\)$/i);
  if (url) {
    if (label === "stroke") fail("Gradient strokes are not represented by the current layer model.");
    const gradient = gradients.get(url[1]);
    if (!gradient) fail(`${label} references an unknown or unsupported paint server.`);
    if (opacity === 1) return gradient;
    return {
      ...gradient,
      stops: gradient.stops.map((stop) => ({
        ...stop,
        color: withOpacity(stop.color, opacity, `${label} gradient stop`),
      })),
    };
  }
  if (/url\s*\(/i.test(source))
    fail(`${label} contains an external or unsupported paint-server reference.`);
  return withOpacity(source === "currentColor" ? "black" : source, opacity, label);
}

function parseOffset(value, label) {
  const source = String(value ?? "0").trim();
  if (source.endsWith("%"))
    return Math.max(0, Math.min(1, finiteNumber(source.slice(0, -1), label) / 100));
  return Math.max(0, Math.min(1, finiteNumber(source, label)));
}

function gradientNumber(element, name, fallback) {
  const value = getAttribute(element, name);
  if (value == null) return fallback;
  const source = value.trim();
  if (source.endsWith("%")) return finiteNumber(source.slice(0, -1), name) / 100;
  return finiteNumber(source, name);
}

function parseGradient(element, warnings) {
  const tag = element.localName || element.nodeName;
  const type = tag === "linearGradient" ? "linear" : "radial";
  if (getAttribute(element, "href") || getAttribute(element, "xlink:href"))
    fail("Gradient references (href) are unsupported.");
  const units = getAttribute(element, "gradientUnits") || "objectBoundingBox";
  if (units !== "objectBoundingBox")
    fail("userSpaceOnUse gradients cannot be represented faithfully.");
  const transform = getAttribute(element, "gradientTransform");
  if (transform && !/^\s*(?:matrix\(1\s*,?\s*0\s*,?\s*0\s*,?\s*1\s*,?\s*0\s*,?\s*0\s*\))?\s*$/.test(transform))
    fail("gradientTransform cannot be represented by this layer model.");
  if ((getAttribute(element, "spreadMethod") || "pad") !== "pad")
    fail("Only pad-spread gradients are supported.");
  const stops = [];
  for (const child of Array.from(element.childNodes || [])) {
    if (child.nodeType !== 1) continue;
    if ((child.localName || child.nodeName) !== "stop")
      fail("Gradient children other than color stops are unsupported.");
    validateAttributes(child, warnings);
    const stopStyle = {
      ...Object.fromEntries(Array.from(child.attributes || []).map((attribute) => [attribute.name, attribute.value])),
      ...parseStyleAttribute(child, warnings),
    };
    const offset = parseOffset(stopStyle.offset ?? "0", "gradient stop offset");
    const colorValue = stopStyle["stop-color"] || stopStyle.stopColor || "black";
    const opacity = parseOpacity({ opacity: stopStyle["stop-opacity"] ?? stopStyle.stopOpacity ?? 1 }, "opacity");
    const color = withOpacity(colorValue, opacity, "gradient stop color");
    if (stops.length && offset < stops.at(-1).offset)
      fail("Gradient stop offsets must be ordered.");
    stops.push({ offset, color });
  }
  if (stops.length < 2) fail("A used gradient must have at least two color stops.");
  if (type === "linear") {
    const x1 = gradientNumber(element, "x1", 0);
    const y1 = gradientNumber(element, "y1", 0);
    const x2 = gradientNumber(element, "x2", 1);
    const y2 = gradientNumber(element, "y2", 0);
    const dx = x2 - x1;
    const dy = y2 - y1;
    const length = Math.hypot(dx, dy);
    const axisCenter = ((x1 + x2) / 2 - 0.5) * (dx / (length || 1)) +
      ((y1 + y2) / 2 - 0.5) * (dy / (length || 1));
    if (Math.abs(axisCenter) > 1e-6 || Math.abs(length - 1) > 1e-6)
      fail("Only centered, full-span linear gradients can be imported faithfully.");
    return { type, angle: (Math.atan2(dy, dx) * 180) / Math.PI, stops };
  }
  const cx = gradientNumber(element, "cx", 0.5);
  const cy = gradientNumber(element, "cy", 0.5);
  if (
    Math.abs(cx - 0.5) > 1e-6 ||
    Math.abs(cy - 0.5) > 1e-6 ||
    Math.abs(gradientNumber(element, "r", 0.5) - 0.5) > 1e-6 ||
    Math.abs(gradientNumber(element, "fx", cx) - 0.5) > 1e-6 ||
    Math.abs(gradientNumber(element, "fy", cy) - 0.5) > 1e-6
  )
    fail("Only centered, full-span radial gradients can be imported faithfully.");
  return { type, angle: 0, stops };
}

export function collectGradients(root, warnings) {
  const gradients = new Map();
  const visit = (element) => {
    if (element.nodeType !== 1) return;
    const tag = element.localName || element.nodeName;
    if (tag === "linearGradient" || tag === "radialGradient") {
      validateAttributes(element, warnings);
      const id = getAttribute(element, "id");
      if (!id) fail("Gradients need an id.");
      if (gradients.has(id)) fail(`Gradient id “${id}” is duplicated.`);
      gradients.set(id, parseGradient(element, warnings));
      return;
    }
    for (const child of Array.from(element.childNodes || []))
      if (child.nodeType === 1) visit(child);
  };
  visit(root);
  return gradients;
}

export function validateAttributes(element, warnings) {
  for (const attribute of Array.from(element.attributes || [])) {
    const name = attribute.name;
    if (ALLOWED_ATTRIBUTES.has(name) || name.startsWith("data-") || name.startsWith("aria-") || name === "role") continue;
    if (name === "transform-origin" || name === "transform-box")
      fail(`${name} is not represented by the layer transform model.`);
    warnings.add(`Attribute “${name}” is not represented in the imported layers.`);
  }
}

export function gradientPaint(style, gradients, warnings, property, opacityProperty) {
  const value = style[property];
  const opacity = parseOpacity(style, opacityProperty);
  if (value === "currentColor") return withOpacity(style.color || "black", opacity, property);
  return parseColorPaint(value, opacity, gradients, warnings, property);
}

export function unsupportedStrokeAndTextStyle(style, warnings, tag) {
  if (style["stroke-linecap"] !== "butt") warnings.add(`${tag} stroke line caps are not represented.`);
  if (style["stroke-linejoin"] !== "miter") warnings.add(`${tag} stroke joins are not represented.`);
  if (style["stroke-miterlimit"] !== "4") warnings.add(`${tag} stroke miter limits are not represented.`);
  if (style["stroke-dasharray"] !== "none" || style["stroke-dashoffset"] !== "0")
    warnings.add(`${tag} dashed strokes are not represented.`);
  if (!SUPPORTED_BLEND_MODES.has(style["mix-blend-mode"]))
    warnings.add(`${tag} blend mode “${style["mix-blend-mode"]}” may not render the same.`);
  if (tag === "text") {
    if (!/[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?(?:px|pt|pc|mm|cm|in)?$/i.test(style["font-size"]))
      fail("Text font-size must use a numeric length.");
    if (!/^(?:auto|alphabetic|baseline)$/i.test(style["dominant-baseline"]))
      warnings.add("Text dominant-baseline variants may differ from SVG rendering.");
  }
}

export function blendMode(style, warnings) {
  const mode = style["mix-blend-mode"] || "normal";
  // CSS plus-lighter is kino's "add" (linear dodge).
  if (mode === "plus-lighter") return "add";
  if (!SUPPORTED_BLEND_MODES.has(mode)) {
    warnings.add(`Blend mode “${mode}” is not supported; normal blending is used.`);
    return "normal";
  }
  return mode;
}
