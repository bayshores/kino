import { normalizeFill } from "./paintValidation.js";
import { isEffectAnimation, normalizeEffectAnimation } from "./effects/animation.js";
import { MAX_TIME } from "./schema.js";
import { normalizeEasing as canonicalEasing, normalizeIntensity } from "./easing.js";
import { TEXT_UNIT_ORDERS, normalizeSmoothing, normalizeTextRange } from "./textTiming.js";
import { isMoveAnimation, normalizeMotionPath } from "./motionPath.js";
import { behaviorKeys, normalizeBehavior } from "./behavior.js";
import { normalizePreset, normalizeDiscrete } from "./presetCatalog.js";
import { normalizeReveal } from "./reveal.js";
import { normalizeEffectPresetValue } from "./effects/presetCatalog.js";
import { parsePath, interpolatePath } from "./vectorPath.js";
import { INITIAL_VALUE_KEYS, SHAPE_PROPERTY_TYPES } from "./animationCompatibility.js";
import { canUseCurrentInitialValue } from "./animationInitialValue.js";
import { TIMED_ANIMATION_FIELDS, VISIBILITY_KINDS } from "./visibilityOps.js";
import { RESIZE_ANCHOR_LIST, isResizeAnchor, resizeProblem } from "./resizeAnchor.js";
import { SHADOW_LIMITS } from "./shadowInterpolation.js";
import { normalizeShadowChannels } from "./shadowChannels.js";
import { LETTER_SPACING_LIMIT } from "./letterSpacing.js";
import { normalizeAxes } from "./fontAxes.js";
import { LINE_HEIGHT_MAX, LINE_HEIGHT_MIN } from "./lineHeight.js";
import {
  DEFAULT_SLIDE_DISTANCE, DEFAULT_TEXT_EFFECT_SECONDS, MAX_SLIDE_DISTANCE, MAX_TEXT_EFFECT_STAGGER, TEXT_CHANGE_FORBIDDEN_FIELDS,
  TEXT_CHANGE_KIND, TEXT_EFFECT_FIELDS, TEXT_EFFECT_ORDERS, TEXT_EFFECT_UNITS, isSlideEffect, textChangeEffectSeconds, textEffectEasing, textEffectPresets,
} from "./textChange.js";
import { COUNTER_FORBIDDEN_FIELDS, COUNTER_KIND, counterValueProblem } from "./counter.js";
import { CORNER_LAYER_TYPES, STROKE_LAYER_TYPES, effectiveBoxStyle } from "./boxStyles.js";
import { BACKDROP_STYLE_KEYS, defaultBackdropStyle, normalizeBackdropStyle } from "./backdropStyles.js";
import { MAX_ANIMATION_GROUP_DEPTH, isComposedAnimation } from "./animationTree.js";
import { LOWPASS_MIN, LOWPASS_OPEN } from "./lowpass.js";
import { HIGHPASS_MAX, HIGHPASS_MIN, HIGHPASS_OPEN } from "./highpass.js";
import { TRIM_KEYS } from "./strokeTrim.js";
import { REPEAT_FRACTION_KEYS, REPEAT_KEYS, REPEAT_LAYER_TYPES, REPEAT_REST, repeatRange } from "./repeater.js";
import { MODIFIER_KEYS, MODIFIER_LAYER_TYPES, MODIFIER_REST, modifierRange } from "./shapeModifiers.js";
import { DEFAULT_PERSPECTIVE, PERSPECTIVE_MAX, PERSPECTIVE_MIN, TILT_LIMIT } from "./tilt.js";
import { MAX_MEDIA_SPEED, MAX_VOLUME, MEDIA_TIMING_TYPES } from "./mediaTime.js";
import { normalizeAnimatedValues } from "./scriptLayer.js";
import {
  MAX_ANIMATIONS_PER_LAYER, MAX_ANIMATIONS_TOTAL, MAX_COORDINATE, MAX_DIMENSION, MAX_STRING_LENGTH,
  fail, requireArray, requireBoolean, requireColor, requireId, requireInteger, requireNumber, requireRecord, requireString,
} from "./validate.js";

const VALUE_KEYS = new Set([
  "x", "y", "width", "height", "rotation", "scaleX", "scaleY",
  // Skew in degrees (geometry.js layerMatrix: rotate, scale, skewX, skewY).
  "skewX", "skewY",
  "opacity", "blur", "backgroundBlur", "glass",
  "radius", "cornerRadii", "donut", "sweep", "startAngle", "spikes", "starThickness",
  "fill", "stroke", "strokeWidth",
  // Trim paths and dashes (strokeTrim.js); only rectangle, ellipse, star and path layers.
  ...TRIM_KEYS,
  "path", "shadow", "reveal", "effectPreset",
  // Percent of the font size (letterSpacing.js); only text layers have letter spacing.
  "letterSpacing",
  // A multiple of the font size (lineHeight.js); only text layers have a line height.
  "lineHeight",
  // Variable font axes {wght, wdth, slnt, opsz} (fontAxes.js); only text layers have them.
  "axes",
  // Sound level 0..MAX_VOLUME, like layer.volume; only video and audio layers have sound.
  "volume",
  // Clip speed 0..16 (mediaTime.js), like layer.mediaSpeed; only video, audio and GIF images play a file.
  "speed",
  // Low-pass and high-pass cutoffs in Hz, 20..20000; only video and audio have sound.
  "lowpass", "highpass",
  // 2.5D tilt (tilt.js): rotateX and rotateY in degrees, perspective in px.
  "rotateX", "rotateY", "perspective",
  // A repeater (repeater.js); only shape, path, text and group layers.
  ...REPEAT_KEYS,
  // Shape modifiers (shapeModifiers.js); only shape and path layers.
  ...MODIFIER_KEYS,
  // A script layer's number and color inputs {key: value} (scriptLayer.js); only script layers.
  "values",
]);

const TRIM_KEY_SET = new Set(TRIM_KEYS);
const REPEAT_KEY_SET = new Set(REPEAT_KEYS);
const MODIFIER_KEY_SET = new Set(MODIFIER_KEYS);

// Keys measured in fractions (1 is 100%): a wiggle amount for pixels or degrees is far too big.
const FRACTION_KEYS = new Set(["scaleX", "scaleY", "opacity", "lineHeight", "donut", "starThickness", "bloatAmount", ...REPEAT_FRACTION_KEYS]);

// What a tilt animation starts from when the layer has no tilt of its own.
export const TILT_REST = { rotateX: 0, rotateY: 0, perspective: DEFAULT_PERSPECTIVE };
// What a trim or dash animation starts from when the layer has none of its own (strokeTrim.js).
const TRIM_REST = { strokeStart: 0, strokeEnd: 1, strokeOffset: 0, dash: [], dashOffset: 0 };

const NUMERIC_ANIMATED_RANGES = {
  strokeWidth: [0, 10_000],
  radius: [0, MAX_DIMENSION],
  donut: [0, 1],
  sweep: [0, 1],
  starThickness: [0, 1],
  startAngle: [-360_000, 360_000],
  x: [-MAX_COORDINATE, MAX_COORDINATE],
  y: [-MAX_COORDINATE, MAX_COORDINATE],
  width: [0, MAX_DIMENSION],
  height: [0, MAX_DIMENSION],
  rotation: [-360_000, 360_000],
  skewX: [-89.999, 89.999],
  skewY: [-89.999, 89.999],
  scaleX: [-1_000, 1_000],
  scaleY: [-1_000, 1_000],
  opacity: [0, 1],
  volume: [0, MAX_VOLUME],
  speed: [0, MAX_MEDIA_SPEED],
  lowpass: [LOWPASS_MIN, LOWPASS_OPEN],
  highpass: [HIGHPASS_MIN, HIGHPASS_MAX],
  blur: [0, 1_000],
  letterSpacing: [-LETTER_SPACING_LIMIT, LETTER_SPACING_LIMIT],
  lineHeight: [LINE_HEIGHT_MIN, LINE_HEIGHT_MAX],
};

const TEXT_ONLY_ERRORS = {
  letterSpacing: "a Letter spacing animation needs a text layer; only text has letter spacing",
  lineHeight: "a Line height animation needs a text layer; only text has a line height",
  axes: "an axes animation needs a text layer; only text has font axes",
};
const SOUND_ONLY_LABELS = { volume: "Volume", lowpass: "Lowpass", highpass: "Highpass" };
const AUDIO_FORBIDDEN_ERRORS = {
  shadow: "a Shadow animation needs a layer that is drawn; audio layers have no shadow",
  reveal: "a reveal animation needs a layer that is drawn; audio layers have no reveal",
  effectPreset: "a reveal animation needs a layer that is drawn; audio layers have no reveal",
};

// 2.5D tilt (tilt.js): the plane turns at most TILT_LIMIT degrees, so it is never seen edge-on.
export function requireTilt(value, path) {
  if (typeof value !== "number" || !Number.isFinite(value) || Math.abs(value) > TILT_LIMIT)
    fail(path, `must be a number of degrees from -${TILT_LIMIT} to ${TILT_LIMIT} (at 90 the plane is seen edge-on); try 20 to 45`);
  return value;
}

export function requirePerspective(value, path) {
  if (typeof value !== "number" || !Number.isFinite(value) || value < PERSPECTIVE_MIN || value > PERSPECTIVE_MAX)
    fail(path, `must be the eye's distance in px, from ${PERSPECTIVE_MIN} to ${PERSPECTIVE_MAX} (default ${DEFAULT_PERSPECTIVE}; smaller is a stronger perspective)`);
  return value;
}

// A drop shadow { color (hex, its alpha is the shadow's opacity), x, y (offset in px), blur (px) }:
// a layer's `shadow`, and the from and to values of a Shadow animation. SHADOW_LIMITS
// (shadowInterpolation.js) holds the largest offset and blur, shared with the Shadow preset.
export function normalizeShadow(value, path) {
  requireRecord(value, path);
  return {
    ...value,
    color: requireColor(value.color, `${path}.color`),
    x: requireNumber(value.x, `${path}.x`, -SHADOW_LIMITS.offset, SHADOW_LIMITS.offset),
    y: requireNumber(value.y, `${path}.y`, -SHADOW_LIMITS.offset, SHADOW_LIMITS.offset),
    blur: requireNumber(value.blur, `${path}.blur`, 0, SHADOW_LIMITS.blur),
  };
}

// strokeStart and strokeEnd are fractions of each contour; strokeOffset turns it (and wraps);
// dash is [on, off, ...] in px; dashOffset shifts the pattern in px.
export function normalizeTrimValue(key, value, path) {
  if (key === "dash") {
    const list = requireArray(value, path, 16);
    const dash = list.map((entry, index) => requireNumber(entry, `${path}[${index}]`, 0, 100_000));
    if (dash.length && !dash.some((entry) => entry > 0)) fail(path, "needs at least one length above 0, or [] for a solid stroke");
    return dash;
  }
  if (key === "strokeOffset") return requireNumber(value, path, -1_000, 1_000);
  if (key === "dashOffset") return requireNumber(value, path, -1_000_000, 1_000_000);
  return requireNumber(value, path, 0, 1);
}

function validateAnimatedValue(key, value, path) {
  if (!VALUE_KEYS.has(key))
    fail(path, `cannot animate unsupported property "${key}"`);
  if (BACKDROP_STYLE_KEYS.includes(key)) return normalizeBackdropStyle(key, value, path);
  if (key === "fill" || key === "stroke") return normalizeFill(value, path);
  if (key === "reveal") {
    try { return normalizeReveal(value); } catch (error) { fail(path, error.message); }
  }
  if (key === "effectPreset") {
    try { return normalizeEffectPresetValue(value); } catch (error) { fail(path, error.message); }
  }
  if (key === "axes") return normalizeAxes(value, path);
  if (key === "shadow") {
    // null is "no shadow": a Shadow animation fades in from it or out to it (shadowInterpolation.js).
    if (value === null) return null;
    const { color, x, y, blur } = normalizeShadow(value, path);
    return { color, x, y, blur };
  }
  if (key === "path") {
    const d = requireString(value, path, MAX_STRING_LENGTH);
    try { parsePath(d); } catch (error) { fail(path, error.message); }
    return d;
  }
  if (TRIM_KEY_SET.has(key)) return normalizeTrimValue(key, value, path);
  if (REPEAT_KEY_SET.has(key)) return requireNumber(value, path, ...repeatRange(key));
  if (MODIFIER_KEY_SET.has(key)) return requireNumber(value, path, ...modifierRange(key));
  if (key === "cornerRadii") {
    const radii = requireArray(value, path, 4);
    if (radii.length !== 4) fail(path, "must contain four corner radii");
    return radii.map((radius, index) => requireNumber(radius, `${path}[${index}]`, 0, MAX_DIMENSION));
  }
  if (key === "spikes") return requireInteger(value, path, 0, 1_000);
  if (key === "rotateX" || key === "rotateY") return requireTilt(value, path);
  if (key === "perspective") return requirePerspective(value, path);
  const range = NUMERIC_ANIMATED_RANGES[key];
  if (range) return requireNumber(value, path, range[0], range[1]);
  return value;
}

function normalizeEasing(value, path) {
  try { return canonicalEasing(value); }
  catch (error) { fail(path, error.message); }
}

// A custom animation's keys (animation.js keyedStep): 3 to 64 of {t, value, ease?}, t a share
// of the duration (0..1) rising key by key, every value naming the same properties. from and to
// become the first and last value. Returns the keys with their eases checked.
const MAX_ANIMATION_KEYS = 64;
const KEYS_CLASH = ["motionPath", "scatter", "range", "fromCurrent", "preset", "discrete"];
function readAnimationKeys(animation, path) {
  if (animation.kind !== "custom") fail(`${path}.keys`, "only a custom animation has keys");
  for (const field of KEYS_CLASH) if (animation[field] != null) fail(`${path}.keys`, `can't be used with ${field}`);
  const list = requireArray(animation.keys, `${path}.keys`, MAX_ANIMATION_KEYS);
  if (list.length < 3) fail(`${path}.keys`, "needs 3 or more keys (two ends are from and to)");
  let names = null;
  let before = -1;
  const keys = list.map((raw, index) => {
    const at = `${path}.keys[${index}]`;
    requireRecord(raw, at);
    for (const field of Object.keys(raw)) if (!["t", "value", "ease"].includes(field)) fail(`${at}.${field}`, "is not t, value or ease");
    const t = requireNumber(raw.t, `${at}.t`, 0, 1);
    if (t <= before) fail(`${at}.t`, "must be later than the key before it");
    before = t;
    const own = Object.keys(requireRecord(raw.value, `${at}.value`)).sort().join(", ");
    if (!own) fail(`${at}.value`, "must name at least one property");
    names ??= own;
    if (own !== names) fail(`${at}.value`, `must name the same properties as the first key (${names})`);
    return { t, value: { ...raw.value }, ...(raw.ease == null ? {} : { ease: normalizeEasing(raw.ease, `${at}.ease`) }) };
  });
  animation.from = { ...keys[0].value };
  animation.to = { ...keys.at(-1).value };
  return keys;
}

// Missing intensity keeps old documents structurally unchanged and evaluates as 50.
function normalizeAnimationIntensity(animation, path) {
  if (animation.intensity === undefined) return;
  try { animation.intensity = normalizeIntensity(animation.intensity); }
  catch (error) { fail(`${path}.intensity`, error.message); }
}

// Text delay distribution is independent from each unit's animation progress.
// Missing settings preserve old documents; null explicitly clears a saved setting.
function normalizeTextSmoothing(value, path) {
  if (value.smoothing == null) delete value.smoothing;
  else {
    try { value.smoothing = normalizeSmoothing(value.smoothing); }
    catch (error) { fail(`${path}.smoothing`, error.message); }
  }
  if (value.smoothingIntensity == null) delete value.smoothingIntensity;
  else {
    try { value.smoothingIntensity = normalizeIntensity(value.smoothingIntensity); }
    catch (error) { fail(`${path}.smoothingIntensity`, error.message); }
  }
}

// A random order's seed (textTiming.js unitDelay): a whole number, only with order random.
function normalizeOrderSeed(animation, path) {
  if (animation.orderSeed == null) { delete animation.orderSeed; return; }
  if (animation.order !== "random") fail(`${path}.orderSeed`, "only seeds order random");
  animation.orderSeed = requireNumber(animation.orderSeed, `${path}.orderSeed`, 0, 4294967295);
  if (!Number.isInteger(animation.orderSeed)) fail(`${path}.orderSeed`, "must be a whole number");
}

function checkAnimatedPropertyForLayer(key, layer, path) {
  if ((key === "stroke" || key === "strokeWidth") && !STROKE_LAYER_TYPES.has(layer.type))
    fail(path, `the ${key} property requires a rectangle, ellipse, star, path, text, group, image, or video layer`);
  // A Color (fill) animation on a layer without a Fill (an image, video, audio or component
  // instance) is not refused here so older documents still open; apply_operations refuses new ones.
  if (layer.type === "audio") {
    if (TILT_REST[key] !== undefined) fail(path, `a ${key} animation needs a layer that is drawn; audio layers have no tilt`);
    if (AUDIO_FORBIDDEN_ERRORS[key]) fail(path, AUDIO_FORBIDDEN_ERRORS[key]);
    if (BACKDROP_STYLE_KEYS.includes(key)) fail(path, `a ${key} animation needs a layer that is drawn; audio layers have no backdrop style`);
  }
  if (TEXT_ONLY_ERRORS[key] && layer.type !== "text") fail(path, TEXT_ONLY_ERRORS[key]);
  if (REPEAT_KEY_SET.has(key) && !REPEAT_LAYER_TYPES.has(layer.type))
    fail(path, `a ${key} animation needs a rectangle, ellipse, star, path, text or group layer; a ${layer.type} layer has no repeater`);
  if (MODIFIER_KEY_SET.has(key) && !MODIFIER_LAYER_TYPES.has(layer.type))
    fail(path, `a ${key} animation needs a rectangle, ellipse, star or path layer; a ${layer.type} layer has no outline`);
  if (SOUND_ONLY_LABELS[key] && layer.type !== "video" && layer.type !== "audio")
    fail(path, `a ${SOUND_ONLY_LABELS[key]} animation needs a video or audio layer; a ${layer.type} layer has no sound`);
  if (key === "speed" && !MEDIA_TIMING_TYPES.mediaSpeed.includes(layer.type))
    fail(path, `a Speed animation needs a video, audio or GIF image layer; a ${layer.type} layer plays no file`);
  const requiredType = SHAPE_PROPERTY_TYPES[key];
  const retainedAfterConversion = layer.type === "path" && layer.convertedFrom === requiredType;
  const boxCorner = (key === "radius" || key === "cornerRadii") && CORNER_LAYER_TYPES.has(layer.type);
  if (requiredType && layer.type !== requiredType && !retainedAfterConversion && !boxCorner) {
    const article = requiredType === "ellipse" ? "an" : "a";
    fail(path, `the ${key} property requires ${article} ${requiredType} layer`);
  }
}

function restValueForProperty(key, layer) {
  const layerRest = key === "speed" ? layer.mediaSpeed ?? 1
    : key === "lowpass" ? (layer.lowpass > 0 ? Math.max(LOWPASS_MIN, layer.lowpass) : LOWPASS_OPEN)
      : key === "highpass" ? (layer.highpass > 0 ? Math.max(HIGHPASS_MIN, layer.highpass) : HIGHPASS_OPEN)
        : effectiveBoxStyle(layer)[key];
  if (layerRest !== undefined) return layerRest;
  if (BACKDROP_STYLE_KEYS.includes(key)) return defaultBackdropStyle(key);
  if (TILT_REST[key] !== undefined) return TILT_REST[key];
  if (Object.hasOwn(TRIM_REST, key)) return structuredClone(TRIM_REST[key]);
  if (Object.hasOwn(REPEAT_REST, key)) return REPEAT_REST[key];
  if (Object.hasOwn(MODIFIER_REST, key)) return MODIFIER_REST[key];
  return layerRest;
}

// One text effect of a Change text (textChange.js): null for none, or { preset, duration,
// easing, unit, stagger, order, distance? }. Left-out settings get those of a new preset
// animation (0.6 s, smooth, the whole layer, no stagger, forward), so { "preset": "fade-in" } is
// a complete effect. Only a Slide has a distance (pixels; 80 when left out).
function normalizeTextEffect(raw, path, side) {
  if (raw === null || raw === undefined) return null;
  requireRecord(raw, path);
  for (const key of Object.keys(raw)) {
    if (!TEXT_EFFECT_FIELDS.includes(key))
      fail(`${path}.${key}`, `is not a text effect setting; use ${TEXT_EFFECT_FIELDS.join(", ")}`);
  }
  const presets = textEffectPresets(side);
  if (!presets.includes(raw.preset))
    fail(`${path}.preset`, `must be one of ${presets.join(", ")} (or set ${side} to null for no effect)`);
  const effect = {
    preset: raw.preset,
    duration: requireNumber(raw.duration ?? DEFAULT_TEXT_EFFECT_SECONDS, `${path}.duration`, 0.001, MAX_TIME),
    easing: normalizeEasing(raw.easing ?? textEffectEasing(side), `${path}.easing`),
    unit: raw.unit ?? "layer",
    stagger: requireNumber(raw.stagger ?? 0, `${path}.stagger`, 0, MAX_TEXT_EFFECT_STAGGER),
    order: raw.order ?? "forward",
  };
  if (raw.orderSeed != null) effect.orderSeed = raw.orderSeed;
  if (raw.intensity !== undefined) {
    effect.intensity = raw.intensity;
    normalizeAnimationIntensity(effect, path);
  }
  if (raw.smoothing !== undefined) effect.smoothing = raw.smoothing;
  if (raw.smoothingIntensity !== undefined) effect.smoothingIntensity = raw.smoothingIntensity;
  normalizeTextSmoothing(effect, path);
  if (!TEXT_EFFECT_UNITS.includes(effect.unit)) fail(`${path}.unit`, "must be layer, letters, words, or lines");
  if (!TEXT_EFFECT_ORDERS.includes(effect.order)) fail(`${path}.order`, `must be ${TEXT_EFFECT_ORDERS.join(", ")}`);
  normalizeOrderSeed(effect, path);
  // A range selector times each unit in place of the stagger, as on an in or out (textTiming.js).
  if (raw.range != null) {
    if (effect.unit === "layer") fail(`${path}.range`, "requires a unit of letters, words or lines");
    try { effect.range = normalizeTextRange(raw.range, "in"); }
    catch (error) { fail(`${path}.range`, error.message); }
  }
  if (isSlideEffect(effect.preset))
    effect.distance = requireNumber(raw.distance ?? DEFAULT_SLIDE_DISTANCE, `${path}.distance`, 0, MAX_SLIDE_DISTANCE);
  else if (raw.distance !== undefined) fail(`${path}.distance`, "only a Slide effect has a distance");
  return effect;
}

// A Change text (textChange.js): a start time, the new string (with the same limit as a text
// layer's own text), whether the Out and In effects overlap, and the two effects.
function normalizeTextChange(animation, path, layer) {
  if (layer.type !== "text") fail(path, "a Change text operation needs a text layer; only text has a string to change");
  for (const field of TEXT_CHANGE_FORBIDDEN_FIELDS) {
    if (animation[field] !== undefined)
      fail(`${path}.${field}`, `a Change text operation cannot have ${field}; its out and in effects have their own timing`);
  }
  animation.start = requireNumber(animation.start, `${path}.start`, 0, MAX_TIME);
  animation.text = requireString(animation.text, `${path}.text`, MAX_STRING_LENGTH);
  animation.overlap = animation.overlap === undefined ? false : requireBoolean(animation.overlap, `${path}.overlap`);
  animation.out = normalizeTextEffect(animation.out, `${path}.out`, "out");
  animation.in = normalizeTextEffect(animation.in, `${path}.in`, "in");
  if (animation.start + textChangeEffectSeconds(animation) > MAX_TIME)
    fail(path, `start plus the out and in effect durations cannot exceed ${MAX_TIME} seconds`);
  return animation;
}

// A Counter (counter.js): a start, duration and easing like a timed animation, the From, To and
// Step numbers, and the Out and In effects of each step. A text that has no number (any more) is
// not refused here, so the document still opens; it counts in the plain number format, and
// apply_operations refuses adding a Counter to such a text (counter.js counterEditProblem).
function normalizeCounter(animation, path, layer) {
  if (layer.type !== "text") fail(path, "a Counter needs a text layer; only text has a number to count");
  for (const field of COUNTER_FORBIDDEN_FIELDS) {
    if (animation[field] !== undefined)
      fail(`${path}.${field}`, `a Counter cannot have ${field}; its out and in effects have their own units and stagger`);
  }
  animation.start = requireNumber(animation.start, `${path}.start`, 0, MAX_TIME);
  animation.duration = requireNumber(animation.duration, `${path}.duration`, 0.001, MAX_TIME);
  if (animation.start + animation.duration > MAX_TIME)
    fail(path, `start plus duration cannot exceed ${MAX_TIME} seconds`);
  animation.easing = normalizeEasing(animation.easing, `${path}.easing`);
  normalizeAnimationIntensity(animation, path);
  animation.step = animation.step ?? 1;
  for (const field of ["from", "to", "step"]) {
    if (typeof animation[field] !== "number" || !Number.isFinite(animation[field])) fail(`${path}.${field}`, "must be a number");
  }
  const problem = counterValueProblem(animation);
  if (problem) fail(path, problem);
  animation.out = normalizeTextEffect(animation.out, `${path}.out`, "out");
  animation.in = normalizeTextEffect(animation.in, `${path}.in`, "in");
  return animation;
}

function normalizeUnitOptions(animation, path, layer) {
  animation.unit ??= "layer";
  if (!["layer", "letters", "words", "lines"].includes(animation.unit))
    fail(`${path}.unit`, "must be layer, letters, words, or lines");
  animation.stagger = animation.stagger === undefined ? 0 : requireNumber(animation.stagger, `${path}.stagger`, 0, 60);
  // Each unit's own delay after the start (textTiming.js unitDelay), in place of the stagger.
  if (animation.delays == null) delete animation.delays;
  else {
    if (animation.unit === "layer") fail(`${path}.delays`, "requires a unit of letters, words or lines");
    animation.delays = requireArray(animation.delays, `${path}.delays`, 2000).map((delay, index) => requireNumber(delay, `${path}.delays[${index}]`, 0, 60));
  }
  // Seeded per-unit offsets of the away end (textTiming.js scatteredAnimation).
  if (animation.scatter == null) delete animation.scatter;
  else {
    if (animation.unit === "layer") fail(`${path}.scatter`, "requires a unit of letters, words or lines");
    const scatter = animation.scatter;
    if (!scatter || typeof scatter !== "object" || Array.isArray(scatter)) fail(`${path}.scatter`, "must be {x?, y?, rotation?, scale?, seed?}");
    const most = { x: 10000, y: 10000, rotation: 720, scale: 4, seed: 1e6 };
    for (const key of Object.keys(scatter)) if (!Object.hasOwn(most, key)) fail(`${path}.scatter.${key}`, "is not x, y, rotation, scale or seed");
    animation.scatter = Object.fromEntries(Object.entries(scatter).map(([key, value]) => [key, requireNumber(value, `${path}.scatter.${key}`, 0, most[key])]));
  }
  // A range selector times each unit in place of the stagger (textTiming.js textRangeProgress).
  if (animation.range == null) delete animation.range;
  else {
    if (animation.unit === "layer") fail(`${path}.range`, "requires a unit of letters, words or lines");
    if (animation.delays) fail(`${path}.range`, "and delays both time the units: use one");
    try { animation.range = normalizeTextRange(animation.range, animation.kind); }
    catch (error) { fail(`${path}.range`, error.message); }
  }
  animation.order ??= "forward";
  if (!TEXT_UNIT_ORDERS.includes(animation.order))
    fail(`${path}.order`, `must be ${TEXT_UNIT_ORDERS.join(", ")}`);
  normalizeOrderSeed(animation, path);
  normalizeTextSmoothing(animation, path);
  if (animation.textAnchor == null) delete animation.textAnchor;
  else {
    if (layer.type !== "text") fail(`${path}.textAnchor`, "requires a text layer");
    if (!["layer", "letters", "words", "lines"].includes(animation.textAnchor))
      fail(`${path}.textAnchor`, "must be layer, letters, words, or lines");
  }
  if (animation.textClip == null) delete animation.textClip;
  else {
    if (layer.type !== "text") fail(`${path}.textClip`, "requires a text layer");
    animation.textClip = requireBoolean(animation.textClip, `${path}.textClip`);
  }
}

// Checks one animation the way an operation sent it, before it joins a layer, so a problem names
// the operation's own field ("animation.easing: ...") rather than a path inside the document.
// Returns the problem as text, or null when the animation is valid on this layer.
export function animationProblem(animation, layer) {
  try {
    normalizeAnimation(structuredClone(animation), "animation", new Set(), layer);
    return null;
  } catch (error) {
    return error.message;
  }
}

export function normalizeAnimation(raw, path, ids, layer, depth = 0, offset = 0) {
  requireRecord(raw, path);
  const animation = { ...raw };
  animation.id = requireId(animation.id, `${path}.id`);
  if (ids.has(animation.id)) fail(`${path}.id`, `duplicate animation ID "${animation.id}"`);
  ids.add(animation.id);
  if (ids.size > MAX_ANIMATIONS_TOTAL) fail(path, `document cannot contain more than ${MAX_ANIMATIONS_TOTAL} animations`);
  animation.name = requireString(animation.name, `${path}.name`, 256);
  // Turned off for playback (animationEnabled.js) is saved as `enabled: false`; on has no field.
  if (animation.enabled === undefined || animation.enabled === true) delete animation.enabled;
  else requireBoolean(animation.enabled, `${path}.enabled`);
  if (animation.fromCurrent == null || animation.fromCurrent === false) delete animation.fromCurrent;
  else {
    requireBoolean(animation.fromCurrent, `${path}.fromCurrent`);
    if (!canUseCurrentInitialValue(animation)) fail(`${path}.fromCurrent`, "requires a custom operation without preset metadata");
  }
  if (isComposedAnimation(animation)) {
    if (depth >= MAX_ANIMATION_GROUP_DEPTH) fail(path, `animation groups cannot exceed ${MAX_ANIMATION_GROUP_DEPTH} levels`);
    animation.start = requireNumber(animation.start, `${path}.start`, 0, MAX_TIME);
    const allowed = new Set(["id", "name", "kind", "start", "enabled", "animations"]);
    for (const key of Object.keys(animation)) if (!allowed.has(key)) fail(`${path}.${key}`, "is not a Composed group field");
    const children = requireArray(animation.animations, `${path}.animations`, MAX_ANIMATIONS_PER_LAYER);
    if (!children.length) fail(`${path}.animations`, "a Composed group needs at least one member");
    animation.animations = children.map((child, index) => normalizeAnimation(child, `${path}.animations[${index}]`, ids, layer, depth + 1, offset + animation.start));
    return animation;
  }
  if (animation.animations !== undefined) fail(`${path}.animations`, "members require a Composed group");
  if (offset + Number(animation.start) + (Number(animation.duration) || 0) > MAX_TIME)
    fail(path, `absolute start plus duration cannot exceed ${MAX_TIME} seconds`);
  if (animation.behavior != null && !["in", "out", "custom", "effect"].includes(animation.kind))
    fail(`${path}.behavior`, "requires a timed in, out, custom or effect operation");
  if (isEffectAnimation(animation)) {
    if (layer.type === "audio") fail(path, "Effects need a layer that is drawn");
    try { return normalizeEffectAnimation(animation, { maxTime: MAX_TIME }); }
    catch (error) { fail(path, error.message); }
  }
  if (animation.effect !== undefined || animation.keepStill !== undefined)
    fail(path, "effect and keepStill fields require kind effect");
  if (!["in", "out", "custom"].includes(animation.kind)) {
    for (const field of ["preset", "discrete", "shadowChannels", "textAnchor", "textClip"])
      if (animation[field] != null) fail(`${path}.${field}`, "requires a timed in, out, or custom operation");
  }
  if (VISIBILITY_KINDS.includes(animation.kind)) {
    // Hide and Show are instant: a start time and nothing that describes a duration or values.
    animation.start = requireNumber(animation.start, `${path}.start`, 0, MAX_TIME);
    for (const field of TIMED_ANIMATION_FIELDS) {
      if (animation[field] !== undefined)
        fail(`${path}.${field}`, `a ${animation.kind} operation is instant and cannot have ${field}`);
    }
    return animation;
  }
  if (animation.kind === TEXT_CHANGE_KIND) {
    const normalized = normalizeTextChange(animation, path, layer);
    if (offset + normalized.start + textChangeEffectSeconds(normalized) > MAX_TIME)
      fail(path, `absolute start plus text effects cannot exceed ${MAX_TIME} seconds`);
    return normalized;
  }
  if (animation.kind === COUNTER_KIND) return normalizeCounter(animation, path, layer);
  if (!["in", "out", "custom"].includes(animation.kind))
    fail(`${path}.kind`, "must be in, out, custom, hide, or show (or change-text for a Change text, counter for a Counter)");
  animation.start = requireNumber(animation.start, `${path}.start`, 0, MAX_TIME);
  animation.duration = requireNumber(animation.duration, `${path}.duration`, 0.001, MAX_TIME);
  if (animation.start + animation.duration > MAX_TIME)
    fail(path, `start plus duration cannot exceed ${MAX_TIME} seconds`);
  animation.easing = normalizeEasing(animation.easing, `${path}.easing`);
  normalizeAnimationIntensity(animation, path);
  if (animation.keys == null) delete animation.keys;
  const keyList = animation.keys ? readAnimationKeys(animation, path) : null;
  const from = requireRecord(animation.from, `${path}.from`);
  const to = requireRecord(animation.to, `${path}.to`);
  // A behavior may name the keys it moves in its amount (behavior.js): they join from and to at
  // the layer's own value, so the layer wiggles (oscillates, ramps...) in place.
  const wiggled = behaviorKeys(animation.behavior);
  const propertyKeys = new Set([...Object.keys(from), ...Object.keys(to), ...wiggled]);
  if (propertyKeys.size === 0) fail(path, "must animate at least one property");
  const normalizedFrom = {};
  const normalizedTo = {};
  for (const key of propertyKeys) {
    if (!VALUE_KEYS.has(key))
      fail(path, `cannot animate unsupported property "${key}"${key === "scale" ? "; animate scaleX and scaleY" : ""}`);
    // A script layer's inputs (scriptLayer.js): from and to name the same keys, each side that
    // leaves one out starts or ends at the layer's own value.
    if (key === "values") {
      if (layer.type !== "script") fail(path, `a values animation needs a script layer; a ${layer.type} layer has no inputs`);
      for (const [side, given] of [["from", from], ["to", to]])
        if (Object.hasOwn(given, "values") && (given.values === null || typeof given.values !== "object" || Array.isArray(given.values)))
          fail(`${path}.${side}.values`, "must be an object {key: value} naming number or color inputs");
      const named = [...new Set([...Object.keys(from.values ?? {}), ...Object.keys(to.values ?? {})])];
      const filled = (given) => Object.fromEntries(named.map((name) =>
        [name, given && Object.hasOwn(given, name) ? given[name] : layer.values?.[name]]));
      normalizedFrom.values = normalizeAnimatedValues(layer.inputs, filled(from.values), `${path}.from.values`);
      normalizedTo.values = normalizeAnimatedValues(layer.inputs, filled(to.values), `${path}.to.values`);
      continue;
    }
    checkAnimatedPropertyForLayer(key, layer, path);
    const rest = restValueForProperty(key, layer);
    const animationRest = key === "cornerRadii" && rest === null
      ? Array(4).fill(effectiveBoxStyle(layer).radius)
      : rest;
    // A Letter spacing or Line height animation's From (its "Initial value") is optional: left
    // out, the animation starts from the value the layer has when it starts.
    if (Object.hasOwn(from, key) || !INITIAL_VALUE_KEYS.has(key))
      normalizedFrom[key] = validateAnimatedValue(key, Object.hasOwn(from, key) ? from[key] : animationRest, `${path}.from.${key}`);
    normalizedTo[key] = validateAnimatedValue(key, Object.hasOwn(to, key) ? to[key] : animationRest, `${path}.to.${key}`);
  }
  animation.from = normalizedFrom;
  animation.to = normalizedTo;
  if (keyList) {
    animation.keys = keyList.map((key, index) => ({ ...key, value: Object.fromEntries(Object.entries(key.value).map(([name, value]) =>
      [name, name === "values" && layer.type === "script"
        ? normalizeAnimatedValues(layer.inputs, value, `${path}.keys[${index}].value.values`)
        : validateAnimatedValue(name, value, `${path}.keys[${index}].value.${name}`)])) }));
    if (Object.hasOwn(normalizedTo, "path")) {
      for (let index = 1; index < animation.keys.length; index++) {
        try { interpolatePath(animation.keys[index - 1].value.path, animation.keys[index].value.path, 0.5); }
        catch (error) { fail(`${path}.keys[${index}].value.path`, error.message); }
      }
    }
  }
  if (animation.behavior === undefined || animation.behavior === null) delete animation.behavior;
  else {
    try { animation.behavior = normalizeBehavior(animation.behavior, (key) => typeof normalizedTo[key] === "number", { duration: animation.duration }); }
    catch (error) { fail(`${path}.behavior`, error.message); }
    const media = ["speed", "volume", "lowpass", "highpass"].filter((key) => propertyKeys.has(key));
    if (media.length) fail(`${path}.behavior`, `can't loop or wiggle ${media.join(", ")}: give each change its own animation`);
    const numeric = Object.keys(normalizedTo).filter((key) => typeof normalizedTo[key] === "number");
    const fractions = numeric.filter((key) => FRACTION_KEYS.has(key));
    for (const [kind, field] of [["wiggle", "amount"], ["oscillate", "amount"], ["randomize", "amount"], ["ramp", "to"]])
      if (typeof animation.behavior[kind]?.[field] === "number" && fractions.length && numeric.length > 1)
        fail(`${path}.behavior.${kind}.${field}`, `one number ${kind === "wiggle" ? "drifts" : "moves"} every key by the same size, but ${fractions.join(", ")} ${fractions.length > 1 ? "are fractions" : "is a fraction"}: give one per key, such as {x:8, ${fractions[0]}:0.05}`);
  }
  if (animation.fill == null) delete animation.fill;
  else if (animation.fill !== "both" && animation.fill !== "forwards") fail(`${path}.fill`, 'must be "both" or "forwards"');
  for (const key of ["peak", "return"]) if (animation[key] != null)
    fail(`${path}.${key}`, "works on an effect animation (effect: glow, zoom-blur, color-grade...); for a property that rises and falls, use keys or two animations");
  delete animation.peak;
  delete animation.return;
  if (animation.shadowChannels === undefined || animation.shadowChannels === null) delete animation.shadowChannels;
  else {
    if (!propertyKeys.has("shadow")) fail(`${path}.shadowChannels`, "requires a Shadow animation");
    try { animation.shadowChannels = normalizeShadowChannels(animation.shadowChannels); }
    catch (error) { fail(`${path}.shadowChannels`, error.message); }
  }
  if (animation.preset === undefined || animation.preset === null) delete animation.preset;
  else {
    try { animation.preset = normalizePreset(animation.preset); } catch (error) { fail(`${path}.preset`, error.message); }
    if (animation.kind !== animation.preset.mode) fail(`${path}.preset.mode`, "must match the operation kind");
    if (layer.type === "audio" && animation.preset.id !== "fade") fail(`${path}.preset`, "presets need a layer that is drawn");
    if (animation.preset.text && layer.type !== "text") fail(`${path}.preset.text`, "requires a text layer");
  }
  if (animation.discrete === undefined || animation.discrete === null) delete animation.discrete;
  else {
    try { animation.discrete = normalizeDiscrete(animation.discrete, [...propertyKeys]); } catch (error) { fail(`${path}.discrete`, error.message); }
  }
  if (animation.motionPath === undefined || animation.motionPath === null) delete animation.motionPath;
  else {
    if (!isMoveAnimation(animation))
      fail(`${path}.motionPath`, "only a custom Move with x and/or y values can have a motion path");
    try { animation.motionPath = normalizeMotionPath(animation.motionPath); }
    catch (error) { fail(`${path}.motionPath`, error.message); }
  }
  if (animation.anchor === null || animation.anchor === undefined) delete animation.anchor;
  else {
    if (!propertyKeys.has("width") && !propertyKeys.has("height"))
      fail(`${path}.anchor`, "only a Resize (an animation of width or height) has an anchor point; a rotate, scale or skew turns about the layer's anchor: update_layer {anchor:[x, y]} (percent of its box)");
    if (!isResizeAnchor(animation.anchor))
      fail(`${path}.anchor`, `must be one of ${RESIZE_ANCHOR_LIST}`);
    if (["group", "audio", "component"].includes(layer.type))
      fail(`${path}.anchor`, resizeProblem(layer, animation));
  }
  if (Object.hasOwn(normalizedFrom, "path") || Object.hasOwn(normalizedTo, "path")) {
    if (layer.type !== "path") fail(path, "morph operations require a path layer");
    try { interpolatePath(normalizedFrom.path ?? layer.path, normalizedTo.path ?? layer.path, 0.5); }
    catch (error) { fail(path, error.message); }
  }
  normalizeUnitOptions(animation, path, layer);
  return animation;
}
