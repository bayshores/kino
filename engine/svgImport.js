import { createLayer } from "./model.js";
import { IDENTITY, multiply, transformProperties } from "./geometry.js";
import { boxAround, sizedBox } from "./boxes.js";
import { parsePath, pathBounds, serializePath } from "./vectorPath.js";
import {
  blendMode, collectGradients, fail, getAttribute, gradientPaint, parseLength, parseNumberList,
  parseOpacity, parseTransform, scale, styleFor, translate, unsupportedStrokeAndTextStyle, validateAttributes,
} from "./svgStyle.js";
import { parseText } from "./svgText.js";

const SVG_NS = "http://www.w3.org/2000/svg";
const MAX_SOURCE_BYTES = 10 * 1024 * 1024;
const MAX_ELEMENTS = 20_000;
const MAX_DEPTH = 128;
const MAX_LAYERS = 5_000;

const BLOCKED_TAGS = new Set(["script", "foreignObject", "use", "image", "animate", "animateMotion", "animateTransform", "set", "style"]);
const EFFECT_TAGS = new Set(["clipPath", "filter", "mask", "pattern", "marker", "symbol"]);
const SUPPORTED_TAGS = new Set([
  "svg", "g", "defs", "title", "desc", "metadata", "linearGradient", "radialGradient", "stop",
  "rect", "circle", "ellipse", "line", "polygon", "polyline", "path", "text", "tspan", "a",
]);
const NON_RENDERED_TAGS = new Set(["defs", "title", "desc", "metadata", "linearGradient", "radialGradient", "stop"]);

function parsePoints(value) {
  const numbers = parseNumberList(value, "points");
  if (numbers.length < 4 || numbers.length % 2)
    fail("polygon/polyline points must contain at least two coordinate pairs.");
  const points = [];
  for (let index = 0; index < numbers.length; index += 2)
    points.push({ x: numbers[index], y: numbers[index + 1] });
  return points;
}

function localPath(path) {
  let contours;
  let bounds;
  try {
    contours = parsePath(path);
    bounds = pathBounds(path);
  } catch (error) {
    fail(`path data is malformed or unsupported (${error.message}).`);
  }
  if (!contours.length) fail("path data must contain a move command.");
  const width = bounds.width === 0 ? 1 : Math.max(0.001, bounds.width);
  const height = bounds.height === 0 ? 1 : Math.max(0.001, bounds.height);
  const normalized = serializePath(
    contours.map((contour) => ({
      ...contour,
      start: [contour.start[0] - bounds.x, contour.start[1] - bounds.y],
      segments: contour.segments.map((segment) => ({
        c1: [segment.c1[0] - bounds.x, segment.c1[1] - bounds.y],
        c2: [segment.c2[0] - bounds.x, segment.c2[1] - bounds.y],
        end: [segment.end[0] - bounds.x, segment.end[1] - bounds.y],
      })),
    })),
  );
  return { bounds, path: normalized, width, height };
}

function transformBounds(matrix, bounds) {
  const points = [
    [bounds.x, bounds.y],
    [bounds.x + bounds.width, bounds.y],
    [bounds.x, bounds.y + bounds.height],
    [bounds.x + bounds.width, bounds.y + bounds.height],
  ].map(([x, y]) => ({
    x: matrix[0] * x + matrix[2] * y + matrix[4],
    y: matrix[1] * x + matrix[3] * y + matrix[5],
  }));
  return sizedBox(boxAround(points));
}

function unionBounds(bounds) {
  if (!bounds.length) return null;
  const x = Math.min(...bounds.map((item) => item.x));
  const y = Math.min(...bounds.map((item) => item.y));
  const right = Math.max(...bounds.map((item) => item.x + item.width));
  const bottom = Math.max(...bounds.map((item) => item.y + item.height));
  return { x, y, width: right - x, height: bottom - y };
}

function parseViewBox(value) {
  if (!value) return null;
  const values = parseNumberList(value, "viewBox");
  if (values.length !== 4 || values[2] <= 0 || values[3] <= 0 || values[2] > 65_536 || values[3] > 65_536)
    fail("viewBox must contain x, y, width, and height, with positive dimensions.");
  return { x: values[0], y: values[1], width: values[2], height: values[3] };
}

function rootDimensions(root, viewBox, warnings) {
  const defaultWidth = viewBox?.width ?? 300;
  const defaultHeight = viewBox?.height ?? 150;
  const rawWidth = getAttribute(root, "width");
  const rawHeight = getAttribute(root, "height");
  const rootLength = (raw, fallback, axis, label) => {
    if (raw == null || raw.trim().endsWith("%")) {
      if (raw?.trim().endsWith("%"))
        warnings.add(`Root ${label} is percentage-based; the viewBox or default viewport size is used.`);
      return fallback;
    }
    return parseLength(raw, fallback, axis, `root ${label}`, { percent: false });
  };
  let width = rootLength(rawWidth, defaultWidth, defaultWidth, "width");
  let height = rootLength(rawHeight, defaultHeight, defaultHeight, "height");
  if (width < 1 || height < 1) fail("root width and height must be at least one pixel.");
  if (!rawWidth && viewBox && rawHeight) width = height * (viewBox.width / viewBox.height);
  if (!rawHeight && viewBox && rawWidth) height = width * (viewBox.height / viewBox.width);
  if (width > 65_536 || height > 65_536)
    fail("root width and height must fit within the 65,536-pixel project limit.");
  return { width, height };
}

function rootViewBoxMatrix(viewBox, width, height, element, rootTransform) {
  if (!viewBox) return rootTransform;
  const preserve = (getAttribute(element, "preserveAspectRatio") || "xMidYMid meet").trim().split(/\s+/);
  const align = preserve[0] === "defer" ? preserve[1] : preserve[0];
  const mode = preserve.at(-1) === "slice" ? "slice" : "meet";
  if (!/^(?:none|x(?:Min|Mid|Max)Y(?:Min|Mid|Max))$/.test(align))
    fail("preserveAspectRatio has an unsupported alignment value.");
  let sx = width / viewBox.width;
  let sy = height / viewBox.height;
  let ox = 0;
  let oy = 0;
  if (align !== "none") {
    sx = sy = mode === "slice" ? Math.max(sx, sy) : Math.min(sx, sy);
    const freeX = width - viewBox.width * sx;
    const freeY = height - viewBox.height * sy;
    ox = align.includes("xMid") ? freeX / 2 : align.includes("xMax") ? freeX : 0;
    oy = align.includes("YMid") ? freeY / 2 : align.includes("YMax") ? freeY : 0;
  } else if (preserve.length > 1 && !["meet", "slice"].includes(preserve[1])) {
    fail("preserveAspectRatio has an unsupported mode.");
  }
  const viewMap = multiply(translate(ox, oy), multiply(scale(sx, sy), translate(-viewBox.x, -viewBox.y)));
  return multiply(viewMap, rootTransform);
}

function inspectTree(root) {
  let count = 0;
  const visit = (element, depth = 0) => {
    if (element.nodeType !== 1) return;
    count += 1;
    if (count > MAX_ELEMENTS) fail(`the document contains more than ${MAX_ELEMENTS} elements.`);
    if (depth > MAX_DEPTH) fail(`the document is nested more than ${MAX_DEPTH} levels.`);
    const tag = element.localName || element.nodeName;
    if (element.namespaceURI && element.namespaceURI !== SVG_NS)
      fail("elements from non-SVG namespaces are unsupported.");
    if (BLOCKED_TAGS.has(tag))
      fail(`<${tag}> elements are executable, linked, animated, or unsupported.`);
    if (EFFECT_TAGS.has(tag))
      fail(`<${tag}> visual effects are not represented in the layer model.`);
    for (const attribute of Array.from(element.attributes || [])) {
      const name = attribute.name.toLowerCase();
      if (name.startsWith("on")) fail(`event attribute “${attribute.name}” is not allowed.`);
      if (name === "href" || name === "xlink:href")
        fail("SVG href references are not imported; linked media and <use> references are refused.");
    }
    if (!SUPPORTED_TAGS.has(tag)) fail(`<${tag}> elements are not supported.`);
    for (const child of Array.from(element.childNodes || [])) visit(child, depth + 1);
  };
  visit(root);
}

function childElements(element) {
  return Array.from(element.childNodes || []).filter((child) => child.nodeType === 1);
}

function parseShapeGeometry(tag, element, style, gradients, warnings, viewport) {
  const axisLength = (name, fallback, axis) =>
    parseLength(getAttribute(element, name), fallback, axis === "x" ? viewport.width : viewport.height, `${tag} ${name}`);
  if (tag === "rect") {
    const x = axisLength("x", 0, "x");
    const y = axisLength("y", 0, "y");
    const width = axisLength("width", 0, "x");
    const height = axisLength("height", 0, "y");
    if (width < 0 || height < 0) fail("rect width and height cannot be negative.");
    if (!width || !height) return null;
    const rxRaw = getAttribute(element, "rx");
    const ryRaw = getAttribute(element, "ry");
    const rx = parseLength(rxRaw ?? ryRaw, 0, viewport.width, "rect rx");
    const ry = parseLength(ryRaw ?? rxRaw, 0, viewport.height, "rect ry");
    if (Math.abs(rx - ry) > 1e-6) warnings.add("Rounded rectangles with different x/y radii use the x radius.");
    return { type: "rectangle", bounds: { x, y, width, height }, properties: { radius: Math.min(rx, width / 2, height / 2), width, height } };
  }
  if (tag === "circle" || tag === "ellipse") {
    const cx = parseLength(getAttribute(element, "cx"), 0, viewport.width, `${tag} cx`);
    const cy = parseLength(getAttribute(element, "cy"), 0, viewport.height, `${tag} cy`);
    const rx = tag === "circle"
      ? parseLength(getAttribute(element, "r"), 0, Math.hypot(viewport.width, viewport.height) / Math.SQRT2, "circle r")
      : parseLength(getAttribute(element, "rx"), 0, viewport.width, "ellipse rx");
    const ry = tag === "circle" ? rx : parseLength(getAttribute(element, "ry"), 0, viewport.height, "ellipse ry");
    if (rx < 0 || ry < 0) fail(`${tag} radii cannot be negative.`);
    if (!rx || !ry) return null;
    const bounds = { x: cx - rx, y: cy - ry, width: rx * 2, height: ry * 2 };
    return { type: "ellipse", bounds, properties: { width: bounds.width, height: bounds.height } };
  }
  if (tag === "line") {
    const x1 = parseLength(getAttribute(element, "x1"), 0, viewport.width, "line x1");
    const y1 = parseLength(getAttribute(element, "y1"), 0, viewport.height, "line y1");
    const x2 = parseLength(getAttribute(element, "x2"), 0, viewport.width, "line x2");
    const y2 = parseLength(getAttribute(element, "y2"), 0, viewport.height, "line y2");
    const bounds = { x: Math.min(x1, x2), y: Math.min(y1, y2), width: Math.abs(x2 - x1), height: Math.abs(y2 - y1) };
    const width = Math.max(1, bounds.width);
    const height = Math.max(1, bounds.height);
    return {
      type: "path",
      bounds,
      properties: { path: `M ${x1 - bounds.x} ${y1 - bounds.y} L ${x2 - bounds.x} ${y2 - bounds.y}`, width, height, pathBounds: { width, height } },
    };
  }
  if (tag === "polygon" || tag === "polyline") {
    const points = parsePoints(getAttribute(element, "points") || "");
    const bounds = sizedBox(boxAround(points));
    const width = Math.max(1, bounds.width);
    const height = Math.max(1, bounds.height);
    const commands = points.map((point, index) => `${index ? "L" : "M"} ${point.x - bounds.x} ${point.y - bounds.y}`).join(" ");
    return {
      type: "path",
      bounds,
      properties: { path: `${commands}${tag === "polygon" ? " Z" : ""}`, width, height, pathBounds: { width, height } },
    };
  }
  if (tag === "path") {
    const path = getAttribute(element, "d") || "";
    if (path.length > 2_000_000) fail("path data exceeds the model's 2 MB layer text limit.");
    const localized = localPath(path);
    if (/[Aa]/.test(path))
      warnings.add("SVG elliptical arcs are converted to cubic curves and may differ slightly from the source.");
    return {
      type: "path",
      bounds: localized.bounds,
      properties: { path: localized.path, width: localized.width, height: localized.height, pathBounds: { width: localized.width, height: localized.height } },
    };
  }
  if (tag === "text") {
    const text = parseText(element, style, viewport, gradients, warnings);
    if (!text) return null;
    return {
      type: "text",
      bounds: { x: text.x, y: text.y, width: text.width, height: text.height },
      properties: {
        text: text.text,
        width: text.width,
        height: text.height,
        fontSize: text.fontSize,
        fontWeight: text.fontWeight,
        fontFamily: text.fontFamily,
        fontSource: text.fontSource,
        fontStyle: text.fontStyle,
        letterSpacing: text.letterSpacing,
        lineHeight: text.lineHeight,
        ...(text.textStyleRanges?.length ? { textStyleRanges: text.textStyleRanges } : {}),
        textAlign: style["text-anchor"] === "middle" ? "center" : style["text-anchor"] === "end" ? "right" : "left",
      },
    };
  }
  return null;
}

function parseShape(element, style, gradients, warnings, viewport) {
  const tag = element.localName || element.nodeName;
  const parsed = parseShapeGeometry(tag, element, style, gradients, warnings, viewport);
  if (!parsed) return null;
  const { type, bounds, properties } = parsed;
  unsupportedStrokeAndTextStyle(style, warnings, tag);
  // fill="none", and a <line>, which has no inside, turn the layer's Fill off.
  const rangeRestoresFill = type === "text" && properties.textStyleRanges?.some(({ style: rangeStyle }) => Object.hasOwn(rangeStyle, "fill"));
  const noFill = tag === "line" || (String(style.fill).trim().toLowerCase() === "none" && !rangeRestoresFill);
  const fill = noFill ? "#000000" : gradientPaint(style, gradients, warnings, "fill", "fill-opacity");
  const noStroke = String(style.stroke).trim().toLowerCase() === "none";
  const stroke = noStroke ? "#000000" : gradientPaint(style, gradients, warnings, "stroke", "stroke-opacity");
  const strokeWidth = noStroke ? 0 : parseLength(style["stroke-width"], 1, Math.hypot(viewport.width, viewport.height) / Math.SQRT2, `${tag} stroke-width`);
  if (strokeWidth < 0 || strokeWidth > 10_000) fail(`${tag} stroke-width must be from 0 to 10,000.`);
  const opacity = parseOpacity(style, "opacity");
  const name = (getAttribute(element, "id") || tag).slice(0, 256);
  return {
    kind: "shape",
    tag,
    type,
    name,
    transform: parseTransform(getAttribute(element, "transform")),
    bounds,
    properties: {
      ...properties,
      name,
      fill,
      fillEnabled: !noFill,
      stroke,
      strokeWidth,
      opacity,
      ...(type === "path" ? { fillRule: style["fill-rule"] } : {}),
      visible: style.visibility !== "hidden" && style.visibility !== "collapse",
      blendMode: blendMode(style, warnings),
    },
  };
}

function parseElement(element, inherited, gradients, warnings, viewport, parentDisplayed, depth) {
  if (depth > MAX_DEPTH) fail(`the document is nested more than ${MAX_DEPTH} levels.`);
  const tag = element.localName || element.nodeName;
  if (NON_RENDERED_TAGS.has(tag)) return null;
  const style = styleFor(element, inherited, warnings);
  const displayed = parentDisplayed && style.display !== "none";
  validateAttributes(element, warnings);
  if (tag === "g" || tag === "a" || tag === "svg") {
    if (tag === "a") warnings.add("SVG anchor behavior is dropped; the enclosed drawing remains editable.");
    if (tag === "svg") fail("Nested <svg> viewports are unsupported.");
    const children = childElements(element)
      .map((child) => parseElement(child, style, gradients, warnings, viewport, displayed, depth + 1))
      .filter(Boolean);
    if (!children.length) {
      warnings.add("An empty SVG group was skipped.");
      return null;
    }
    const contentBounds = unionBounds(children.map((child) => child.extent));
    const transform = parseTransform(getAttribute(element, "transform"));
    const extent = transformBounds(transform, contentBounds);
    const name = (getAttribute(element, "id") || "Group").slice(0, 256);
    const opacity = parseOpacity(style, "opacity");
    const fill = gradientPaint(style, gradients, warnings, "fill", "fill-opacity");
    const stroke = gradientPaint(style, gradients, warnings, "stroke", "stroke-opacity");
    const strokeWidth = parseLength(style["stroke-width"], 1, Math.hypot(viewport.width, viewport.height) / Math.SQRT2, "group stroke-width");
    if (strokeWidth < 0 || strokeWidth > 10_000) fail("group stroke-width must be from 0 to 10,000.");
    unsupportedStrokeAndTextStyle(style, warnings, "group");
    return {
      kind: "group",
      tag,
      name,
      transform,
      contentBounds,
      extent,
      children,
      properties: { name, opacity, fill, stroke, strokeWidth, visible: true, blendMode: blendMode(style, warnings) },
      displayed,
    };
  }
  const shape = parseShape(element, style, gradients, warnings, viewport);
  if (!shape) return null;
  shape.displayed = displayed;
  shape.extent = transformBounds(shape.transform, shape.bounds);
  return shape;
}

function layerTransform(matrix, width, height) {
  if (width > 65_536 || height > 65_536)
    fail("an imported layer exceeds the 65,536-pixel project limit.");
  let properties;
  try {
    properties = transformProperties(matrix, width, height);
  } catch {
    fail("zero-scale or singular transforms cannot be imported.");
  }
  if (
    !Number.isFinite(properties.x) ||
    !Number.isFinite(properties.y) ||
    Math.abs(properties.x) > 1_000_000 ||
    Math.abs(properties.y) > 1_000_000 ||
    Math.abs(properties.rotation) > 360_000 ||
    Math.abs(properties.scaleX) > 1_000 ||
    Math.abs(properties.scaleY) > 1_000 ||
    Math.abs(properties.skewX) >= 89.999
  )
    fail("a transformed layer is outside the supported project limits.");
  return properties;
}

function flattenNodes(nodes, parentId, parentBounds, prefix, output) {
  const parentOffset = translate(-parentBounds.x, -parentBounds.y);
  for (const node of nodes) {
    if (!node.displayed) continue;
    if (output.length >= MAX_LAYERS) fail(`the SVG contains more than ${MAX_LAYERS} layers.`);
    const origin = node.kind === "group" ? node.contentBounds : node.bounds;
    const width = Math.max(0.001, node.kind === "group" ? node.contentBounds.width : node.properties.width);
    const height = Math.max(0.001, node.kind === "group" ? node.contentBounds.height : node.properties.height);
    const matrix = multiply(parentOffset, multiply(prefix, multiply(node.transform, translate(origin.x, origin.y))));
    const properties = layerTransform(matrix, width, height);
    if (node.kind === "group") {
      const layer = createLayer("group", {
        ...node.properties,
        // SVG group paints are inherited by children, never a painted group box.
        inactiveBoxStyles: ["fill", "stroke", "corners"],
        ...properties,
        parentId,
        width,
        height,
      });
      output.push(layer);
      flattenNodes(node.children, layer.id, node.contentBounds, IDENTITY, output);
      continue;
    }
    output.push(createLayer(node.type, { ...node.properties, ...properties, parentId, width, height }));
  }
}

function parseDocument(text, ParserCtor) {
  if (typeof text !== "string") fail("source must be text.");
  const byteLength = new TextEncoder().encode(text).byteLength;
  if (byteLength > MAX_SOURCE_BYTES) fail(`source exceeds ${MAX_SOURCE_BYTES / (1024 * 1024)} MB.`);
  if (/<!\s*(?:doctype|entity)\b/i.test(text))
    fail("DOCTYPE and entity declarations are not allowed.");
  if (typeof ParserCtor !== "function") fail("an XML DOMParser is unavailable.");
  const errors = [];
  const parseWarnings = [];
  let document;
  try {
    const parser = new ParserCtor({
      onError(level, message) {
        if (String(level).toLowerCase().includes("warning")) parseWarnings.push(String(message));
        else errors.push(String(message));
      },
    });
    document = parser.parseFromString(text, "image/svg+xml");
  } catch {
    fail("XML is malformed or could not be parsed.");
  }
  if (errors.length) fail("XML is malformed.");
  const root = document?.documentElement;
  if (!root || (root.localName || root.nodeName) === "parsererror" || root.getElementsByTagName?.("parsererror")?.length)
    fail("XML is malformed.");
  if ((root.localName || root.nodeName) !== "svg") fail("the document root must be <svg>.");
  if (root.namespaceURI && root.namespaceURI !== SVG_NS) fail("the root element must use the SVG namespace.");
  return { root, parseWarnings };
}

/**
 * Import a conservative, editable subset of SVG without inserting the source
 * into a browser document. Unsupported features either fail or appear in the
 * returned warnings so a caller can show the fidelity limits.
 */
export function importSvg(text, { name = "Imported SVG", explicit = false, DOMParser: parserCtor = globalThis.DOMParser } = {}) {
  const { root, parseWarnings } = parseDocument(text, parserCtor);
  const warnings = new Set(parseWarnings.length ? ["XML parser reported non-fatal syntax warnings."] : []);
  inspectTree(root);
  const viewBox = parseViewBox(getAttribute(root, "viewBox"));
  const dimensions = rootDimensions(root, viewBox, warnings);
  const viewport = { width: viewBox?.width ?? dimensions.width, height: viewBox?.height ?? dimensions.height };
  const rootStyle = styleFor(root, {}, warnings);
  validateAttributes(root, warnings);
  const gradients = collectGradients(root, warnings);
  const rootTransform = parseTransform(getAttribute(root, "transform"));
  const rootMatrix = rootViewBoxMatrix(viewBox, dimensions.width, dimensions.height, root, rootTransform);
  if (parseOpacity(rootStyle, "opacity") !== 1)
    warnings.add("Root SVG opacity is applied to top-level layers; overlapping content may blend differently.");
  const displayed = rootStyle.display !== "none";
  const nodes = childElements(root)
    .map((element) => parseElement(element, rootStyle, gradients, warnings, viewport, displayed, 1))
    .filter(Boolean);
  const layers = [];
  flattenNodes(nodes, null, { x: 0, y: 0 }, rootMatrix, layers);
  if (!layers.length) fail("the SVG contains no supported visible vector shapes.");
  if (layers.length > MAX_LAYERS) fail(`the SVG contains more than ${MAX_LAYERS} layers.`);
  if (rootStyle.opacity !== "1") {
    const rootOpacity = parseOpacity(rootStyle, "opacity");
    for (const layer of layers.filter((item) => item.parentId === null))
      layer.opacity *= rootOpacity;
  }
  const roots = layers.filter((layer) => layer.parentId === null);
  if (explicit && name) {
    roots.forEach((layer, index) => { layer.name = (index === 0 ? String(name) : `${name} ${index + 1}`).slice(0, 256); });
  } else if (name && !getAttribute(root, "id") && roots.length === 1) {
    const first = roots[0];
    if (first && ["Group", "rect", "circle", "ellipse", "line", "polygon", "polyline", "path", "text", "a"].includes(first.name))
      first.name = String(name).slice(0, 256);
  }
  return { layers, width: dimensions.width, height: dimensions.height, warnings: [...warnings] };
}

/** Moves the top-level layers of an imported SVG; child layers stay relative to their group. */
export function moveRootLayers(layers, dx, dy) {
  if (!dx && !dy) return layers;
  return layers.map((layer) => (layer.parentId ? layer : { ...layer, x: layer.x + dx, y: layer.y + dy }));
}
