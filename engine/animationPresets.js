import { createEffectAnimation } from "./effects/animation.js";
import { effectiveBoxStyle, CORNER_LAYER_TYPES, STROKE_LAYER_TYPES } from "./boxStyles.js";
import { readBackdropStyle } from "./backdropStyles.js";
import { createVisibilityOperation } from "./visibilityOps.js";
import { contrastingPaint, isGradientPaint, isSolidPaint } from "./paintInterpolation.js";
import { FILL_LAYER_TYPES } from "./paints.js";
import { shadowPresetValues } from "./shadowInterpolation.js";
import { DEFAULT_RESIZE_ANCHOR, resizePresetValues } from "./resizeAnchor.js";
import { LETTER_SPACING_LIMIT } from "./letterSpacing.js";
import { lineHeightPresetTo } from "./lineHeight.js";
import { createTextChange } from "./textChange.js";
import { createCounter } from "./counter.js";
import { createCatalogAnimation } from "./presetCatalog.js";
import { DEFAULT_PERSPECTIVE } from "./tilt.js";
import { TRIM_LAYER_TYPES } from "./strokeTrim.js";
import { REPEAT_LAYER_TYPES } from "./repeater.js";
import { MAX_MEDIA_SPEED } from "./mediaTime.js";
import { safeClone, uid } from "./validate.js";

const SPEED_LAYER_TYPES = new Set(["video", "audio", "image"]);

const PRESET_ENTRIES = [
  ["fade-in", "Fade In", "in"],
  ["fade-out", "Fade Out", "out"],
  ["slide-up", "Slide Up", "in"],
  ["slide-down", "Slide Down", "in"],
  ["slide-left", "Slide Left", "in"],
  ["slide-right", "Slide Right", "in"],
  ["grow-in", "Grow In", "in"],
  ["shrink-out", "Shrink Out", "out"],
  ["blur-in", "Blur In", "in"],
  ["blur-out", "Blur Out", "out"],
  ["rotate-in", "Rotate In", "in"],
  ["move", "Move", "custom"],
  ["scale", "Scale", "custom"],
  // Resize animates width and height around an anchor point (see resizeAnchor.js).
  ["resize", "Resize", "custom"],
  ["rotate", "Rotate", "custom"],
  // Tilt turns the layer in 3D: rotateX, rotateY (degrees) and perspective (px); see tilt.js.
  ["tilt", "Tilt", "custom"],
  ["opacity", "Opacity", "custom"],
  ["blur", "Blur", "custom"],
  ["background-blur", "Background Blur", "custom"],
  ["glass", "Glass", "custom"],
  // Shadow animates the drop shadow: color with alpha, x, y and blur (see shadowInterpolation.js).
  ["shadow", "Shadow", "custom"],
  ["arc", "Arc", "custom"],
  ["corners", "Corners", "custom"],
  ["star-shape", "Star", "custom"],
  // Color animates the Fill paint (solid, linear or radial; see paintInterpolation.js).
  ["color", "Color", "custom"],
  ["stroke", "Stroke", "custom"],
  // Trim draws a shape's stroke on along its outline: strokeEnd 0 to 1 (strokeTrim.js).
  ["trim", "Trim paths", "custom"],
  // Repeater grows a layer's copies from 1 to its own count, or to 8 turned 45 degrees each (repeater.js).
  ["repeat", "Repeater", "custom"],
  // Letter spacing animates a text layer's letter spacing, in percent of the font size.
  ["letter-spacing", "Letter spacing", "custom"],
  // Line height animates a text layer's line height, a multiple of the font size.
  ["line-height", "Line height", "custom"],
  // Change text swaps a text layer's string, with optional Out and In effects (see textChange.js).
  ["change-text", "Change text", "custom"],
  // Counter counts the number in a text layer's text from one value to another (see counter.js).
  ["counter", "Counter", "custom"],
  // Speed changes how fast a video, audio or GIF plays its file (mediaTime.js).
  ["speed", "Speed", "custom"],
  // Instant operations: a point in time with no duration or easing (see visibilityOps.js).
  ["hide", "Hide", "hide"],
  ["show", "Show", "show"],
];

export const PRESETS = Object.freeze(
  PRESET_ENTRIES.map(([id, name, kind]) => Object.freeze({ id, name, kind })),
);

const PRESET_BY_ID = new Map(PRESETS.map((preset) => [preset.id, preset]));

function currentNumber(layer, property, fallback = 0) {
  return Number.isFinite(layer[property]) ? layer[property] : fallback;
}

function backdropPreset(layer, key, zeroField, label) {
  if (layer.type === "audio")
    throw new TypeError(`${label} animation requires a layer that is drawn`);
  const style = { ...readBackdropStyle(layer, key), enabled: true };
  return { from: { [key]: { ...style, [zeroField]: 0 } }, to: { [key]: style } };
}

// Lengths are typical template medians: move 1 s, scale 0.8 s from 0, rotation 1.05 s, fade 0.5 s.
const CUSTOM_PRESET_BUILDERS = {
  move(layer) {
    const x = currentNumber(layer, "x");
    const y = currentNumber(layer, "y");
    return { from: { x: x + 100, y: y + 60 }, to: { x, y }, duration: 1 };
  },
  scale(layer) {
    return {
      from: { scaleX: 0, scaleY: 0 },
      to: { scaleX: currentNumber(layer, "scaleX", 1), scaleY: currentNumber(layer, "scaleY", 1) },
      duration: 0.8,
    };
  },
  rotate(layer) {
    const rotation = currentNumber(layer, "rotation");
    return { from: { rotation: rotation - 45 }, to: { rotation }, duration: 1.05 };
  },
  opacity(layer) {
    const opacity = currentNumber(layer, "opacity", 1);
    return { from: { opacity: 0 }, to: { opacity: opacity > 0 ? opacity : 1 }, duration: 0.5, easing: "linear" };
  },
  blur(layer) {
    const blur = currentNumber(layer, "blur");
    return { from: { blur: blur + 12 }, to: { blur } };
  },
  "background-blur"(layer) {
    return backdropPreset(layer, "backgroundBlur", "radius", "Background Blur");
  },
  glass(layer) {
    return backdropPreset(layer, "glass", "refraction", "Glass");
  },
  arc(layer) {
    if (layer.type !== "ellipse") throw new TypeError("Arc preset requires an ellipse layer");
    const arc = {
      donut: currentNumber(layer, "donut"),
      sweep: currentNumber(layer, "sweep", 1),
      startAngle: currentNumber(layer, "startAngle"),
    };
    return { from: { ...arc }, to: { ...arc }, duration: 0.8 };
  },
  corners(layer) {
    if (!CORNER_LAYER_TYPES.has(layer.type))
      throw new TypeError("Corners preset requires a rectangle, group, image, or video layer");
    const radius = currentNumber(layer, "radius");
    const radii = Array.isArray(layer.cornerRadii) && layer.cornerRadii.length === 4
      ? [...layer.cornerRadii]
      : [radius, radius, radius, radius];
    return { from: { cornerRadii: [...radii] }, to: { cornerRadii: [...radii] }, duration: 0.8 };
  },
  "star-shape"(layer) {
    if (layer.type !== "star") throw new TypeError("Star preset requires a star layer");
    const star = {
      spikes: currentNumber(layer, "spikes", 5),
      starThickness: currentNumber(layer, "starThickness", 0.382),
    };
    return { from: { ...star }, to: { ...star }, duration: 0.8 };
  },
  stroke(layer) {
    if (!STROKE_LAYER_TYPES.has(layer.type))
      throw new TypeError("Stroke preset requires a rectangle, ellipse, star, path, text, group, image, or video layer");
    const sourceStroke = layer.stroke;
    const strokePaint = isSolidPaint(sourceStroke) || isGradientPaint(sourceStroke) ? sourceStroke : "#000000";
    const strokeWidth = currentNumber(layer, "strokeWidth");
    return {
      from: { strokeWidth, stroke: safeClone(strokePaint) },
      to: { strokeWidth, stroke: safeClone(strokePaint) },
      duration: 0.8,
    };
  },
  trim(layer) {
    if (!TRIM_LAYER_TYPES.has(layer.type))
      throw new TypeError("Trim preset requires a rectangle, ellipse, star, or path layer");
    // A draw-on by default: holds From (no stroke) until it starts, arrives fast and settles.
    const start = currentNumber(layer, "strokeStart");
    return {
      from: { strokeStart: start, strokeEnd: start },
      to: { strokeStart: start, strokeEnd: currentNumber(layer, "strokeEnd", 1) },
      duration: 0.8,
      kind: "in",
      easing: "expo-out",
    };
  },
  repeat(layer) {
    if (!REPEAT_LAYER_TYPES.has(layer.type))
      throw new TypeError("Repeater preset requires a rectangle, ellipse, star, path, text, or group layer");
    // A burst: copies appear one after another. A layer without a repeater gets 8 copies a turn apart.
    // Copies are placed by a move, a turn or a scale (the anchor only matters with a turn or scale).
    const copies = currentNumber(layer, "repeatCopies", 1);
    const placed = ["repeatX", "repeatY", "repeatRotation"].some((key) => currentNumber(layer, key) !== 0) ||
      currentNumber(layer, "repeatScale", 1) !== 1;
    const from = { repeatCopies: 1 };
    const to = { repeatCopies: copies > 1 ? copies : 8 };
    if (!placed) from.repeatRotation = to.repeatRotation = 45;
    return { from, to, duration: 0.8 };
  },
  color(layer) {
    if (!FILL_LAYER_TYPES.includes(layer.type))
      throw new TypeError("Color preset requires a rectangle, ellipse, star, path, text, or group layer");
    // From is the layer's current fill; To starts as a visibly different paint of the same
    // shape (contrastingPaint), ready to edit. The Fill's on/off box is never changed.
    const fill = isSolidPaint(layer.fill) || isGradientPaint(layer.fill) ? safeClone(layer.fill) : "#000000";
    return { from: { fill }, to: { fill: contrastingPaint(fill) } };
  },
  resize(layer) {
    // From is the layer's current size and To 1.5 times it; the box grows around its center.
    // Text that sizes itself, groups, audio and component instances are refused there.
    return { ...resizePresetValues(layer), anchor: DEFAULT_RESIZE_ANCHOR };
  },
  shadow(layer) {
    if (layer.type === "audio")
      throw new TypeError("Shadow preset requires a layer that is drawn; audio layers have no shadow");
    // From is the layer's own shadow (or none); To lifts it (shadowPresetValues).
    const shadow = shadowPresetValues(layer.shadow);
    return { from: { shadow: shadow.from }, to: { shadow: shadow.to } };
  },
  speed(layer) {
    if (!SPEED_LAYER_TYPES.has(layer.type))
      throw new TypeError("Speed preset requires a video, audio or GIF image layer; only they play a file");
    // A slow-motion ramp: from the clip's own speed (mediaSpeed) down to a quarter of it.
    const speed = Math.max(0, Math.min(MAX_MEDIA_SPEED, currentNumber(layer, "mediaSpeed", 1)));
    return { from: { speed }, to: { speed: Math.round(speed * 250) / 1000 } };
  },
  "letter-spacing"(layer) {
    if (layer.type !== "text")
      throw new TypeError("Letter spacing preset requires a text layer; only text has letter spacing");
    // Without From, starts from the value the layer has when the animation begins; To adds 20% of font size.
    return { from: {}, to: { letterSpacing: Math.min(LETTER_SPACING_LIMIT, currentNumber(layer, "letterSpacing") + 20) } };
  },
  tilt(layer) {
    if (layer.type === "audio") throw new TypeError("Tilt preset requires a layer that is drawn");
    // A flat layer tilts to a product-shot angle; a tilted one lies back flat.
    const rotateX = currentNumber(layer, "rotateX");
    const rotateY = currentNumber(layer, "rotateY");
    const perspective = currentNumber(layer, "perspective", DEFAULT_PERSPECTIVE);
    const flat = rotateX === 0 && rotateY === 0;
    return {
      from: { rotateX, rotateY, perspective },
      to: flat ? { rotateX: 30, rotateY: -20, perspective } : { rotateX: 0, rotateY: 0, perspective },
      duration: 1.2,
    };
  },
  "line-height"(layer) {
    if (layer.type !== "text")
      throw new TypeError("Line height preset requires a text layer; only text has a line height");
    // Without From, starts from the line height the text has when it starts (+0.4x font size).
    return { from: {}, to: { lineHeight: lineHeightPresetTo(layer) } };
  },
};

export function presetAnimation(presetId, layer, start = 0, scene, options = {}) {
  layer = effectiveBoxStyle(layer);
  if (typeof start !== "number" || !Number.isFinite(start))
    throw new TypeError("animation start must be a finite number");
  if (start < 0) throw new RangeError("animation start cannot be negative");
  if (typeof presetId === "string" && presetId.startsWith("effect:")) {
    if (options.mode !== undefined) throw new TypeError("Effects do not have a preset In/Out mode");
    return createEffectAnimation(presetId.slice(7), layer, start, scene, uid(), options.parameters);
  }
  const catalog = createCatalogAnimation(presetId, layer, start, options, uid());
  if (catalog) return catalog;
  if (options.mode !== undefined || options.parameters !== undefined)
    throw new TypeError("Custom animations do not accept preset mode or parameters");
  const preset = PRESET_BY_ID.get(presetId);
  if (!preset)
    throw new RangeError(`unknown animation preset "${String(presetId)}"`);
  if (!layer || typeof layer !== "object")
    throw new TypeError("layer must be an object");
  if (preset.kind === "hide" || preset.kind === "show")
    return createVisibilityOperation(preset.kind, start, uid());
  if (preset.id === "change-text") return createTextChange(layer, start, uid(), scene);
  if (preset.id === "counter") return createCounter(layer, start, uid());

  const builder = CUSTOM_PRESET_BUILDERS[presetId];
  if (!builder) throw new RangeError(`unknown animation preset "${String(presetId)}"`);
  const built = builder(layer);

  return {
    id: uid(),
    name: preset.name,
    kind: built.kind ?? preset.kind,
    start,
    duration: built.duration ?? 0.6,
    easing: built.easing ?? "smooth",
    from: built.from,
    to: built.to,
    unit: "layer",
    stagger: 0,
    order: "forward",
    ...(built.anchor ? { anchor: built.anchor } : {}),
  };
}
