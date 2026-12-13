import { interpolatePath } from "./vectorPath.js";
import { isEffectAnimation } from "./effects/animation.js";
import { effectiveBoxStyle } from "./boxStyles.js";
import { mediaFrameState, resolvePlayback } from "./playback.js";
import { MAX_MEDIA_SPEED, MAX_VOLUME } from "./mediaTime.js";
import { isAnimationCompatible } from "./animationCompatibility.js";
import { isVisibilityOperation, VISIBILITY_TIME_TOLERANCE, visibleByOperations } from "./visibilityOps.js";
import { enabledAnimations } from "./animationEnabled.js";
import { interpolatePaint, mixHexColor } from "./paintInterpolation.js";
import { SHADOW_CHANNELS, interpolateShadowChannels, normalizeShadowChannels } from "./shadowChannels.js";
import { isResizeAnchor, resizableSides, resizeAnchorShift } from "./resizeAnchor.js";
import { layoutText, resizeTextLayer } from "./textLayout.js";
import { textUnitGroup } from "./textUnitGeometry.js";
import { layerMatrix, pivotOf } from "./geometry.js";
import { interpolateAxes } from "./fontAxes.js";
import { isMoveAnimation, motionEndpoints, motionPathAt } from "./motionPath.js";
import { discreteProgress, presetValues } from "./presetCatalog.js";
import { interpolateReveal, normalizeReveal } from "./reveal.js";
import { scatteredAnimation, textRangeProgress, unitDelay } from "./textTiming.js";
import { usesCurrentInitialValue } from "./animationInitialValue.js";
import { flattenAnimations } from "./animationTree.js";
import { behaviorJumps, behaviorOffset, behaviorTime, hasOffsets, overshootOffset } from "./behavior.js";
import { easingAt } from "./easing.js";
import { LOWPASS_MIN, LOWPASS_OPEN } from "./lowpass.js";
import { HIGHPASS_MAX, HIGHPASS_MIN, HIGHPASS_OPEN } from "./highpass.js";
import { applyPin } from "./pin.js";
import { textLoopOffset, textLoopUnit } from "./textLoop.js";
import { uid } from "./validate.js";

export { EASINGS, easingAt } from "./easing.js";
export { PRESETS, presetAnimation } from "./animationPresets.js";
export { uid };

function assertFinite(value, label) {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new TypeError(`${label} must be a finite number`);
  }
}

// A checked deep copy of JSON-like data: finite numbers, strings, booleans, null, plain objects
// and arrays, with no getters, symbols, cycles or unsafe field names. Every layer is copied this
// way on every frame the preview draws, so the copy is kept cheap: the path in an error message
// ("layer.animations[2].to.x") is only put together when there is an error to report.
function cloneData(value, path = "value") {
  if (value !== null && typeof value === "object" && checkedData.has(value)) return copyData(value);
  const copy = cloneChecked(value, () => path, undefined, []);
  if (value !== null && typeof value === "object") checkedData.add(value);
  return copy;
}

// Objects already checked by cloneChecked. A document's layers are replaced, not changed in
// place, when it is edited, so each is checked once and later frames copy it plainly (the
// check's descriptors and paths were much of each frame's garbage).
const checkedData = new WeakSet();
function copyData(value) {
  if (value === null || typeof value !== "object") return value;
  if (Array.isArray(value)) {
    const copy = new Array(value.length);
    for (let index = 0; index < value.length; index += 1) copy[index] = copyData(value[index]);
    return copy;
  }
  const copy = {};
  for (const field of Object.keys(value)) copy[field] = copyData(value[field]);
  return copy;
}

// The operations that play, and the same sorted by start (both read only).
function listsOf(stored) {
  const animations = enabledAnimations(stored);
  return { animations, ordered: orderedAnimations(animations) };
}

// listsOf, remembered for each animations list. Only for documents that are replaced, never
// changed in place (the live preview's): a list changed in place would keep its old lists.
const rememberedListsOf = new WeakMap();
function rememberedLists(stored) {
  if (!Array.isArray(stored)) return listsOf(stored);
  let lists = rememberedListsOf.get(stored);
  if (!lists) rememberedListsOf.set(stored, lists = listsOf(stored));
  return lists;
}

// The renderer only reads a layer's animations, so its copy of a checked layer shares the
// animations list with the layer instead of copying it (most of each frame's copying).
function cloneSharingAnimations(layer) {
  if (!checkedData.has(layer) || !Array.isArray(layer.animations)) return cloneData(layer, "layer");
  const copy = {};
  for (const field of Object.keys(layer)) copy[field] = field === "animations" ? layer.animations : copyData(layer[field]);
  return copy;
}

// `parentPath` gives the path of the value that holds this one, and `key` this value's field
// name or index in it (undefined for the top value). `ancestors` are the objects being copied
// around this one, to catch a cycle.
function cloneChecked(value, parentPath, key, ancestors) {
  if (value === null || typeof value === "string" || typeof value === "boolean") return value;
  const path = () => key === undefined ? parentPath()
    : typeof key === "number" ? `${parentPath()}[${key}]` : `${parentPath()}.${key}`;
  if (typeof value === "number") {
    if (!Number.isFinite(value)) throw new TypeError(`${path()} must be finite`);
    return value;
  }
  if (typeof value !== "object")
    throw new TypeError(`${path()} must be JSON-compatible`);
  if (ancestors.includes(value)) throw new TypeError(`${path()} cannot be cyclic`);
  ancestors.push(value);
  let copy;
  if (Array.isArray(value)) {
    copy = new Array(value.length);
    for (let index = 0; index < value.length; index += 1) {
      const descriptor = Object.getOwnPropertyDescriptor(value, index);
      if (!descriptor || !("value" in descriptor))
        throw new TypeError(`${path()}[${index}] must be a data value`);
      copy[index] = cloneChecked(descriptor.value, path, index, ancestors);
    }
  } else {
    const prototype = Object.getPrototypeOf(value);
    if (prototype !== Object.prototype && prototype !== null)
      throw new TypeError(`${path()} must be a plain object`);
    copy = {};
    for (const field of Reflect.ownKeys(value)) {
      if (typeof field !== "string")
        throw new TypeError(`${path()} cannot contain symbol fields`);
      // Refused before it is set, so a plain assignment below can never change the copy's prototype.
      if (field === "__proto__" || field === "constructor" || field === "prototype")
        throw new TypeError(`${path()}.${field} is unsafe`);
      const descriptor = Object.getOwnPropertyDescriptor(value, field);
      if (!descriptor || !("value" in descriptor))
        throw new TypeError(`${path()}.${field} must be a data value`);
      copy[field] = cloneChecked(descriptor.value, path, field, ancestors);
    }
  }
  ancestors.pop();
  return copy;
}

function numberForAnimation(value, fallback) {
  return typeof value === "number" && Number.isFinite(value) ? value : fallback;
}

function interpolateValue(from, to, progress) {
  if (typeof from === "number" && typeof to === "number")
    return from + (to - from) * progress;
  if (typeof from === "string" && typeof to === "string") {
    const color = mixHexColor(from, to, progress);
    return color ?? (progress >= 1 ? to : from);
  }
  if (Array.isArray(from) && Array.isArray(to) && from.length === to.length) {
    return from.map((value, index) => interpolateValue(value, to[index], progress));
  }
  if (
    from !== null &&
    to !== null &&
    typeof from === "object" &&
    typeof to === "object" &&
    !Array.isArray(from) &&
    !Array.isArray(to)
  ) {
    const fromKeys = Object.keys(from);
    const toKeys = Object.keys(to);
    if (fromKeys.length !== toKeys.length || fromKeys.some((key) => !Object.hasOwn(to, key))) {
      return progress >= 1 ? cloneData(to) : cloneData(from);
    }
    const result = {};
    for (const key of fromKeys) {
      Object.defineProperty(result, key, {
        value: interpolateValue(from[key], to[key], progress),
        enumerable: true,
        configurable: true,
        writable: true,
      });
    }
    return result;
  }
  return progress >= 1 ? cloneData(to) : cloneData(from);
}

/** The index of the text unit being drawn in the animation's own unit mode (0 for a layer). */
function operationUnitIndex(animation, options) {
  if ((animation.textAnchor != null || animation.textClip != null || animation.preset?.text) && options.unitGroups)
    return options.unitGroups[animation.unit ?? "layer"]?.index ?? 0;
  return options.unit && animation.unit !== options.unit ? 0 : options.unitIndex ?? 0;
}

/** How many text units the animation's own unit mode has (1 for a layer). */
function operationUnitCount(animation, options) {
  if ((animation.textAnchor != null || animation.textClip != null || animation.preset?.text) && options.unitGroups)
    return options.unitGroups[animation.unit ?? "layer"]?.count ?? 1;
  return options.unit && animation.unit !== options.unit ? 1 : Math.max(1, options.unitCount ?? 1);
}

export function operationStagger(animation, options) {
  const stagger = numberForAnimation(animation.stagger, 0);
  // New explicit text settings allow each operation to keep its own unit mode. Old documents
  // still use the first unit mode, including their exact legacy stagger arithmetic.
  if ((animation.textAnchor != null || animation.textClip != null || animation.preset?.text) && options.unitGroups) {
    const group = options.unitGroups[animation.unit ?? "layer"];
    return group ? unitDelay(animation, group.index, group.count) : 0;
  }
  if ((stagger <= 0 && !animation.delays?.length) || (options.unit && animation.unit !== options.unit))
    return 0;
  const count = Math.max(1, options.unitCount);
  return unitDelay(animation, options.unitIndex, count);
}

const orderedAnimations = (animations) => animations.map((animation, index) => ({ animation, index })).sort((left, right) =>
  numberForAnimation(left.animation?.start, 0) - numberForAnimation(right.animation?.start, 0) || left.index - right.index);

function withResolvedFrom(animation, initial) {
  const keys = new Set([...Object.keys(animation.from || {}), ...Object.keys(animation.to || {})]);
  const value = (key) => key === "reveal" ? normalizeReveal(initial.reveal)
    : key === "cornerRadii" && initial.cornerRadii == null ? Array(4).fill(numberForAnimation(initial.radius, 0))
      : initial[key] === undefined ? animation.from?.[key] : initial[key];
  const resolved = { ...animation, from: Object.fromEntries([...keys].map((key) => [key, value(key)])) };
  delete resolved.fromCurrent;
  return resolved;
}

function initialState(layer, ordered, index, start, options, initialStates) {
  const item = ordered[index];
  if (!initialStates.has(item)) {
    const state = { ...layer };
    applyOperations(state, layer, ordered.slice(0, index).filter(({ animation }) => animation?.enabled !== false),
      start, options, { initialStates, includeAlignment: false });
    initialStates.set(item, state);
  }
  return initialStates.get(item);
}

// Ephemeral, explicit values for editor overlays and export event sampling. Never save these
// copies: they are resolved against the original full history before a drawing path filters it.
export function resolveInitialAnimations(layer, options = {}) {
  layer = effectiveBoxStyle(layer);
  const ordered = orderedAnimations(flattenAnimations(layer.animations));
  const context = { ...options, unitIndex: options.unitIndex ?? 0, unitCount: options.unitCount ?? 1 };
  const initialStates = new Map();
  const resolved = new Map();
  for (let index = 0; index < ordered.length; index++) {
    const { animation } = ordered[index];
    if (!usesCurrentInitialValue(animation)) continue;
    const start = numberForAnimation(animation.start, 0) + operationStagger(animation, context);
    resolved.set(animation.id, withResolvedFrom(animation, initialState(layer, ordered, index, start, context, initialStates)));
  }
  return ordered.sort((left, right) => left.index - right.index).map(({ animation }) => resolved.get(animation?.id) ?? animation);
}

export function resolveAnimationInitialValue(layer, animation, options = {}) {
  if (!usesCurrentInitialValue(animation)) return animation;
  return resolveInitialAnimations(layer, options).find((item) => item?.id === animation.id) ?? animation;
}

// Adds the translation that changes a transform's pivot from the layer pivot to a shaped text unit center.
function shiftAroundUnitPivot(evaluated, measured, unitGroup, before, after) {
  const [px, py] = pivotOf(measured);
  const dx = unitGroup.bounds.x + unitGroup.bounds.width / 2 - px;
  const dy = unitGroup.bounds.y + unitGroup.bounds.height / 2 - py;
  evaluated.x += (before[0] - after[0]) * dx + (before[2] - after[2]) * dy;
  evaluated.y += (before[1] - after[1]) * dx + (before[3] - after[3]) * dy;
}

export function evaluateLayer(
  layer,
  time,
  options = { unitIndex: 0, unitCount: 1 },
) {
  assertFinite(time, "time");
  if (!layer || typeof layer !== "object" || Array.isArray(layer))
    throw new TypeError("layer must be an object");
  if (options === null || typeof options !== "object" || Array.isArray(options))
    throw new TypeError("options must be an object");
  const unitIndex = options.unitIndex ?? 0;
  const unitCount = options.unitCount ?? 1;
  if (
    !Number.isInteger(unitIndex) ||
    !Number.isInteger(unitCount) ||
    unitCount < 1 ||
    unitIndex < 0 ||
    unitIndex >= unitCount
  ) {
    throw new RangeError("unitIndex and unitCount must identify an available unit");
  }
  layer = effectiveBoxStyle(layer);
  const evaluated = options.shareAnimations ? cloneSharingAnimations(layer) : cloneData(layer, "layer");
  const playback = resolvePlayback(layer, time);
  // A pin follows its track in scene seconds (pin.js), read before the layer's own clock.
  const pinTime = time;
  time = playback.time;
  const { animations, ordered } = options.shareAnimations === "remember"
    ? rememberedLists(evaluated.animations) : listsOf(evaluated.animations);
  evaluated.visible = playback.visible && mediaFrameState(layer, time).visible &&
    visibleByOperations(animations, time);

  const unitOptions = { ...options, unitIndex, unitCount };
  const sides = resizableSides(layer);
  const resizes = [];
  const pivots = [];
  const initialStates = new Map();
  applyOperations(evaluated, layer, ordered, time, unitOptions, {
    initialStates,
    onTransform(animation, before, after) {
      if (layer.type === "text" && options.textUnit && animation.textAnchor && animation.textAnchor !== "layer")
        pivots.push({ mode: animation.textAnchor, before, after });
    },
    onResize(animation, start, before) {
      if (!isResizeAnchor(animation.anchor)) return;
      const change = {
        width: sides.width ? sizeChange(before.width, evaluated.width) : 0,
        height: sides.height ? sizeChange(before.height, evaluated.height) : 0,
      };
      if (change.width === 0 && change.height === 0) return;
      const transform = transformAt(layer, ordered, start, unitOptions, initialStates);
      resizes.push({ anchor: animation.anchor, change, widths: [before.width, evaluated.width], transform });
    },
  });
  // Each styled run starts a Color/Letter spacing operation from its own value.
  if (layer.type === "text" && layer.textStyleRanges?.length) {
    evaluated.textStyleRanges = layer.textStyleRanges.map((range) => {
      const keys = ["fill", "letterSpacing"].filter((key) => Object.hasOwn(range.style, key));
      if (!keys.length) return range;
      const styled = { ...layer, ...range.style };
      const values = { ...range.style };
      applyOperations(values, styled, rangeRestFill(ordered, layer.fill, range.style.fill), time, unitOptions, { onlyKeys: keys });
      return { ...range, style: Object.fromEntries(Object.keys(range.style).map((key) => [key, values[key]])) };
    });
  }
  if (layer.type === "text" && layer.textResize === "height") addAutoTextHeights(evaluated, resizes, options.fonts);
  if (resizes.length) {
    const shifts = resizes.map((resize) => resizeAnchorShift(resize.anchor, resize.change, resize.transform));
    evaluated.x = numberForAnimation(evaluated.x, 0) + shifts.reduce((sum, shift) => sum + shift.x, 0);
    evaluated.y = numberForAnimation(evaluated.y, 0) + shifts.reduce((sum, shift) => sum + shift.y, 0);
  }
  if (pivots.length) {
    const measured = resizeTextLayer(evaluated, options.fonts);
    const layout = layoutText(measured, options.fonts);
    for (const { mode, before, after } of pivots) {
      const group = textUnitGroup(layout, options.textUnit, mode);
      if (group) shiftAroundUnitPivot(evaluated, measured, group, before, after);
    }
  }
  if (layer.type === "text" && layer.textLoop && options.textUnit) applyTextLoop(evaluated, layer, time, unitOptions);
  if (layer.pin) applyPin(evaluated, layer, pinTime);
  return evaluated;
}

// A color entrance (In) or exit (Out) rests on the layer's fill. A styled run with its own fill
// rests on that fill instead, so a letter that flashes red lands on its own orange, not on the
// layer's white. Only an endpoint equal to the layer's fill is swapped; explicit others stay shared.
function rangeRestFill(ordered, layerFill, rangeFill) {
  if (rangeFill === undefined || layerFill === undefined) return ordered;
  const layerFillJson = JSON.stringify(layerFill);
  const same = (value) => JSON.stringify(value) === layerFillJson;
  return ordered.map((item) => {
    const { animation } = item;
    const side = animation?.kind === "in" ? "to" : animation?.kind === "out" ? "from" : null;
    if (!side || !animation[side] || !Object.hasOwn(animation[side], "fill") || !same(animation[side].fill)) return item;
    return { ...item, animation: { ...animation, [side]: { ...animation[side], fill: rangeFill } } };
  });
}

// The text loop (textLoop.js) for the unit being drawn: runs from the end of this unit's
// latest in animation to the start of its earliest out.
function applyTextLoop(evaluated, layer, time, options) {
  const loop = layer.textLoop;
  const group = options.unitGroups?.[textLoopUnit(loop)];
  if (!group) return;
  let from = -Infinity;
  let to = Infinity;
  for (const animation of flattenAnimations(layer.animations, { enabledOnly: true })) {
    if (animation?.kind !== "in" && animation?.kind !== "out") continue;
    const begin = numberForAnimation(animation.start, 0) + operationStagger(animation, options);
    if (animation.kind === "in") from = Math.max(from, begin + numberForAnimation(animation.duration, 0));
    else to = Math.min(to, begin);
  }
  const offset = textLoopOffset(loop, group.index, time, from, to);
  if (!offset.x && !offset.y && !offset.rotation && offset.scale === 1) return;
  const before = layerMatrix(evaluated);
  if (offset.rotation || offset.scale !== 1) {
    evaluated.rotation = numberForAnimation(evaluated.rotation, 0) + offset.rotation;
    evaluated.scaleX = numberForAnimation(evaluated.scaleX, 1) * offset.scale;
    evaluated.scaleY = numberForAnimation(evaluated.scaleY, 1) * offset.scale;
    const measured = resizeTextLayer(evaluated, options.fonts);
    const unit = textUnitGroup(layoutText(measured, options.fonts), options.textUnit, textLoopUnit(loop));
    if (unit) shiftAroundUnitPivot(evaluated, measured, unit, before, layerMatrix(evaluated));
  }
  evaluated.x = numberForAnimation(evaluated.x, 0) + before[0] * offset.x + before[2] * offset.y;
  evaluated.y = numberForAnimation(evaluated.y, 0) + before[1] * offset.x + before[3] * offset.y;
}

// Auto height text sets its own height from the lines that fit its width (textLayout.js).
function addAutoTextHeights(evaluated, resizes, fonts) {
  const heightAt = (width) => layoutText({ ...evaluated, width }, fonts).height;
  let total = 0;
  for (const resize of resizes) {
    const [before, after] = resize.widths;
    try {
      resize.change.height = heightAt(after) - heightAt(before);
    } catch {
      resize.change.height = 0;
    }
    total += resize.change.height;
  }
  if (total !== 0) evaluated.height = numberForAnimation(evaluated.height, 0) + total;
}

function sizeChange(before, after) {
  return typeof before === "number" && Number.isFinite(before) &&
    typeof after === "number" && Number.isFinite(after) ? after - before : 0;
}

const TRANSFORM_KEYS = ["rotation", "scaleX", "scaleY", "skewX", "skewY"];

function transformAt(layer, ordered, time, options, initialStates) {
  const state = {
    rotation: numberForAnimation(layer.rotation, 0),
    scaleX: numberForAnimation(layer.scaleX, 1),
    scaleY: numberForAnimation(layer.scaleY, 1),
    skewX: numberForAnimation(layer.skewX, 0),
    skewY: numberForAnimation(layer.skewY, 0),
    ...(Array.isArray(layer.anchor) ? { anchor: layer.anchor } : {}),
  };
  applyOperations(state, layer, ordered, time, options, { onlyKeys: TRANSFORM_KEYS, initialStates });
  return state;
}

// ---- Sound and speed channel samplers ----

function animatesSoundKey(layer, key) {
  return (layer?.type === "video" || layer?.type === "audio") &&
    enabledAnimations(layer.animations ?? []).some((animation) =>
      Object.hasOwn(animation?.from ?? {}, key) || Object.hasOwn(animation?.to ?? {}, key));
}

/** True when one of the layer's operations that play changes its volume (a Volume animation). */
export function animatesVolume(layer) {
  return animatesSoundKey(layer, "volume");
}

// The layer's sound level from 0 to MAX_VOLUME at scene `time`.
export function volumeAt(layer, time) {
  const state = { volume: numberForAnimation(layer.volume, 1) };
  if (animatesVolume(layer)) {
    const ordered = orderedAnimations(enabledAnimations(layer.animations));
    applyOperations(state, layer, ordered, resolvePlayback(layer, time).time,
      { unitIndex: 0, unitCount: 1 }, { onlyKeys: ["volume"] });
  }
  return Math.max(0, Math.min(MAX_VOLUME, numberForAnimation(state.volume, 1)));
}

// A sampler of a sound filter's cutoff (`key` is "lowpass" or "highpass") in Hz over scene time,
// 0 where `isOpen(hz)` says the filter passes everything. Animations run on log2(Hz) (octaves).
function filterSampler(layer, key, rest, isOpen) {
  const cutoff = (hz) => (isOpen(hz) || !(hz > 0) ? 0 : Math.min(20_000, Math.max(20, hz)));
  if (!animatesSoundKey(layer, key)) return () => cutoff(rest);
  const toOctaves = (values) => values && Object.hasOwn(values, key) ? { ...values, [key]: Math.log2(values[key]) } : values;
  const animations = enabledAnimations(layer.animations).map((animation) => ({
    ...animation,
    from: toOctaves(animation.from),
    to: toOctaves(animation.to),
    ...(animation.keys ? { keys: animation.keys.map((step) => ({ ...step, value: toOctaves(step.value) })) } : {}),
  }));
  const ordered = orderedAnimations(animations);
  const withRest = { ...layer, [key]: Math.log2(rest) };
  return (time) => {
    const state = { [key]: Math.log2(rest) };
    applyOperations(state, withRest, ordered, resolvePlayback(layer, time).time,
      { unitIndex: 0, unitCount: 1 }, { onlyKeys: [key] });
    return cutoff(2 ** numberForAnimation(state[key], Math.log2(rest)));
  };
}

/** True when one of the layer's operations that play changes its low-pass cutoff (a Lowpass animation). */
export function animatesLowpass(layer) {
  return animatesSoundKey(layer, "lowpass");
}

/**
 * A function of scene time that gives the layer's low-pass cutoff in Hz (lowpass.js), with its
 * Lowpass animations applied, or 0 when the filter is off or fully open (LOWPASS_OPEN and up).
 */
export function lowpassSampler(layer) {
  const rest = layer?.lowpass > 0 ? Math.max(LOWPASS_MIN, layer.lowpass) : LOWPASS_OPEN;
  return filterSampler(layer, "lowpass", rest, (hz) => hz >= LOWPASS_OPEN - 0.5);
}

/** True when one of the layer's operations that play changes its high-pass cutoff (a Highpass animation). */
export function animatesHighpass(layer) {
  return animatesSoundKey(layer, "highpass");
}

/**
 * The same for the layer's high-pass cutoff in Hz (highpass.js): 0 when the filter is off or fully
 * open (HIGHPASS_OPEN and below).
 */
export function highpassSampler(layer) {
  const rest = layer?.highpass > 0 ? Math.min(HIGHPASS_MAX, Math.max(HIGHPASS_MIN, layer.highpass)) : HIGHPASS_OPEN;
  return filterSampler(layer, "highpass", rest, (hz) => hz <= HIGHPASS_OPEN + 0.5);
}

const SPEED_LAYER_TYPES = new Set(["video", "audio", "image"]);
const touchesSpeed = (animation) =>
  Object.hasOwn(animation?.from ?? {}, "speed") || Object.hasOwn(animation?.to ?? {}, "speed");

/** The layer's operations that play and change its clip speed (Speed animations), flattened out of groups. */
export function speedAnimations(layer) {
  if (!SPEED_LAYER_TYPES.has(layer?.type)) return [];
  return enabledAnimations(layer.animations ?? []).filter(touchesSpeed);
}

/** True when one of the layer's operations that play changes its clip speed (a Speed animation). */
export function animatesSpeed(layer) {
  return speedAnimations(layer).length > 0;
}

/**
 * A function of time that gives the layer's clip speed: its mediaSpeed (1 when not set) with its
 * Speed animations applied, from 0 to 16, as evaluateLayer would set `speed`.
 */
export function speedSampler(layer) {
  const rest = Math.max(0, Math.min(MAX_MEDIA_SPEED, numberForAnimation(layer?.mediaSpeed, 1)));
  if (!animatesSpeed(layer)) return () => rest;
  const withSpeed = { ...layer, speed: rest };
  const ordered = orderedAnimations(enabledAnimations(layer.animations));
  return (time) => {
    const state = { speed: rest };
    applyOperations(state, withSpeed, ordered, time, { unitIndex: 0, unitCount: 1 }, { onlyKeys: ["speed"] });
    return Math.max(0, Math.min(MAX_MEDIA_SPEED, numberForAnimation(state.speed, rest)));
  };
}

// ---- Core operation stepping ----

// Equal-power fades, ported from ArtCraft SoundCraft, soundcraft/crates/model/src/clip.rs
// (`FadeShape::gain`, `Fade::gain`; MIT OR Apache-2.0, (c) the ArtCraft authors).
const isPowerFade = (animation, from, to) => (animation.easing ?? "linear") === "linear" && !animation.discrete &&
  typeof from === "number" && typeof to === "number" && from !== to && (from === 0 || to === 0);

function equalPowerProgress(from, to, progress) {
  return from === 0 ? Math.sin(progress * Math.PI / 2) : 1 - Math.cos(progress * Math.PI / 2);
}

function keyedStep(animation, progress) {
  const keys = animation.keys;
  const first = keys[0];
  const last = keys.at(-1);
  if (progress <= first.t) return { from: first.value, to: first.value, eased: 0, ease: null };
  if (progress >= last.t) return { from: last.value, to: last.value, eased: 1, ease: null };
  let index = 0;
  while (index < keys.length - 2 && progress >= keys[index + 1].t) index++;
  const a = keys[index];
  const b = keys[index + 1];
  const share = (progress - a.t) / (b.t - a.t);
  const ease = a.ease ?? animation.easing ?? "linear";
  return { from: a.value, to: b.value, eased: easingAt(ease, share, animation.intensity), ease, index };
}

const END_TIME = 1 / 60;
function overshootMove(animation, duration, options) {
  const step = Math.min(1, END_TIME / duration);
  const keys = Array.isArray(animation.keys) && animation.keys.length > 1 ? animation.keys : null;
  if (keys) {
    const a = keys.at(-2);
    const b = keys.at(-1);
    const ease = a.ease ?? animation.easing ?? "linear";
    const share = Math.min(1, step / (b.t - a.t || 1));
    const slope = (easingAt(ease, 1, animation.intensity) - easingAt(ease, 1 - share, animation.intensity)) / share;
    return { from: a.value, to: b.value, rate: b.t < 1 || !(b.t > a.t) ? 0 : slope / ((b.t - a.t) * duration), step };
  }
  const at = (progress) => {
    const eased = discreteProgress(animation.discrete, easingAt(animation.easing ?? "linear", progress, animation.intensity));
    return animation.range ? textRangeProgress(animation.range, eased, operationUnitIndex(animation, options), operationUnitCount(animation, options)) : eased;
  };
  return { from: null, to: null, rate: (at(1) - at(1 - step)) / (step * duration), at, step };
}

/**
 * Whether an operation shows its From values before it starts. Only `fill: "both"` asks for it:
 * without it the layer keeps its own values until the start. Only the first operation on a key holds.
 */
export function holdsFromBeforeStart(animation) {
  return animation.fill === "both" && !animation.fromCurrent;
}

function shadowChannelsOf(animation) {
  return normalizeShadowChannels(animation.shadowChannels) ?? SHADOW_CHANNELS;
}

function claimKeys(claimed, keys, animation) {
  for (const key of keys) {
    if (key === "shadow") for (const channel of shadowChannelsOf(animation)) claimed.add(`shadow:${channel}`);
    else claimed.add(key);
  }
}

function applyBeforeStart(target, animation, from, to, keys, claimed, onlyKeys, start, before, onResize, reportTransform) {
  if (animation.kind === "in") {
    let changed = false;
    for (const key of Object.keys(from)) {
      if (onlyKeys && !onlyKeys.includes(key)) continue;
      if (key === "shadow") {
        const unclaimed = shadowChannelsOf(animation).filter((channel) => !claimed.has(`shadow:${channel}`));
        if (!unclaimed.length) continue;
        changed = true;
        target.shadow = interpolateShadowChannels(target.shadow, from.shadow, to.shadow, 0, unclaimed);
        continue;
      }
      if (claimed.has(key)) continue;
      changed = true;
      target[key] = key === "axes"
        ? { ...target.axes, ...interpolateAxes(from.axes, to.axes, 0, target) }
        : key === "values"
          ? { ...target.values, ...cloneData(from.values, "animation.from.values") }
          : cloneData(from[key], `animation.from.${key}`);
    }
    if (Object.hasOwn(from, "effectPreset") && (!onlyKeys || onlyKeys.includes("effectPreset")) && !claimed.has("effectPreset"))
      target._effectPresetOperation = { id: animation.id, start: animation.start };
    if (keys.includes("opacity") && !claimed.has("opacity")) {
      if (animation.discrete) target._discreteOpacity = `${animation.id}:0`;
      else delete target._discreteOpacity;
    }
    if (changed) {
      onResize?.(animation, start, before);
      reportTransform();
    }
  } else if (holdsFromBeforeStart(animation)) {
    for (const key of keys) {
      if (!Object.hasOwn(from, key)) continue;
      if (key === "shadow") {
        const unclaimed = shadowChannelsOf(animation).filter((channel) => !claimed.has(`shadow:${channel}`));
        if (!unclaimed.length) continue;
        target.shadow = unclaimed.length === SHADOW_CHANNELS.length
          ? cloneData(from.shadow, "animation.from.shadow")
          : interpolateShadowChannels(target.shadow, from.shadow, to.shadow, 0, unclaimed);
        continue;
      }
      if (!claimed.has(key)) {
        target[key] = key === "values"
          ? { ...target.values, ...cloneData(from.values, "animation.from.values") }
          : cloneData(from[key], `animation.from.${key}`);
      }
    }
    reportTransform();
  }
}

function interpolateChannel(key, target, animation, fromValue, toValue, eased, progress, step) {
  if (key === "path") return interpolatePath(fromValue, toValue, eased);
  if (key === "fill" || key === "stroke") return interpolatePaint(fromValue, toValue, eased);
  if (key === "shadow") return interpolateShadowChannels(target.shadow, fromValue, toValue, eased, animation.shadowChannels);
  if (key === "reveal") return interpolateReveal(fromValue, toValue, eased);
  if (key === "axes") return { ...target.axes, ...interpolateAxes(fromValue, toValue, eased, target) };
  if (key === "values") return { ...target.values, ...interpolateValue(fromValue, toValue, eased) };
  if (key === "volume" && !step && isPowerFade(animation, fromValue, toValue))
    return interpolateValue(fromValue, toValue, equalPowerProgress(fromValue, toValue, progress));
  return interpolateValue(fromValue, toValue, eased);
}

// Runs the timed operations `ordered` (sorted by start) on `target` at `time`.
function applyOperations(target, layer, ordered, time, options, {
  onlyKeys = null, onResize = null, onTransform = null, initialStates = new Map(), includeAlignment = true,
} = {}) {
  let alignment = null;
  const claimed = new Set();
  // An entrance (kind: "in") or fill: "both" after a Hide belongs to a later appearance of the
  // layer, so it must not hold its From values back across that Hide into an earlier appearance.
  let hiddenAhead = false;
  for (let index = 0; index < ordered.length; index++) {
    let animation = ordered[index].animation;
    if (!animation || typeof animation !== "object") continue;
    if (isVisibilityOperation(animation)) {
      if (animation.kind === "hide") {
        const hideStart = numberForAnimation(animation.start, 0);
        let canceled = false;
        for (let next = index + 1; next < ordered.length; next++) {
          const item = ordered[next].animation;
          if (!item || numberForAnimation(item.start, 0) > hideStart + 1e-6) break;
          if (item.kind === "show") { canceled = true; break; }
        }
        if (!canceled) {
          if (hideStart > time + VISIBILITY_TIME_TOLERANCE) hiddenAhead = true;
          else claimed.clear();
        }
      }
      continue;
    }
    if (isEffectAnimation(animation)) continue;
    if (!isAnimationCompatible(layer, animation)) continue;
    if (animation.preset?.text) {
      const values = presetValues(animation.preset, layer);
      const from = { ...animation.from };
      const to = { ...animation.to };
      for (const key of ["x", "y"]) {
        if (!Object.hasOwn(values.from, key)) continue;
        const delta = values.from[key] - values.to[key];
        if (animation.kind === "in") from[key] = numberForAnimation(to[key], layer[key]) + delta;
        else to[key] = numberForAnimation(from[key], layer[key]) - delta;
      }
      animation = { ...animation, from, to };
    }
    if (animation.scatter) animation = scatteredAnimation(animation, operationUnitIndex(animation, options));
    const start = numberForAnimation(animation.start, 0) + operationStagger(animation, options);
    if (usesCurrentInitialValue(animation) && time >= start)
      animation = withResolvedFrom(animation, initialState(layer, ordered, index, start, options, initialStates));
    let from = animation.from && typeof animation.from === "object" ? animation.from : {};
    let to = animation.to && typeof animation.to === "object" ? animation.to : {};
    let keys = [...new Set([...Object.keys(from), ...Object.keys(to)])];
    const followsPath = isMoveAnimation(animation) && animation.motionPath?.points?.length > 0;
    const aligns = followsPath && animation.motionPath.alignToPath && (!onlyKeys || onlyKeys.includes("rotation"));
    if (onlyKeys) keys = keys.filter((key) => onlyKeys.includes(key));
    if (keys.length === 0 && !aligns) continue;
    const before = onResize ? { width: target.width, height: target.height } : null;
    const beforeTransform = onTransform && keys.some((key) => TRANSFORM_KEYS.includes(key)) ? layerMatrix(target) : null;
    const reportTransform = () => { if (beforeTransform) onTransform(animation, beforeTransform, layerMatrix(target)); };

    if (time < start) {
      if (!hiddenAhead) {
        applyBeforeStart(target, animation, from, to, keys, claimed, onlyKeys, start, before, onResize, reportTransform);
        claimKeys(claimed, keys, animation);
      }
      continue;
    }
    claimKeys(claimed, keys, animation);

    const duration = numberForAnimation(animation.duration, 0);
    const local = behaviorTime(animation, time - start, duration);
    const offsets = hasOffsets(animation.behavior) ? animation.behavior : null;
    const after = time - start - duration;
    const overshoot = after > 0 && duration > 0 && after < (animation.behavior?.overshoot?.settle ?? 0) ? animation.behavior.overshoot : null;
    const lastMove = overshoot ? overshootMove(animation, duration, options) : null;
    if (animation.behavior?.loop?.mode === "cycle" && duration > 0)
      target._loopPass = `${target._loopPass ?? ""}${animation.id}:${Math.floor((time - start) / duration)};`;
    let progress = duration <= 0 ? 1 : Math.max(0, Math.min(1, local / duration));
    if (progress > 1 - 1e-12) progress = 1;
    let eased = discreteProgress(animation.discrete, easingAt(animation.easing ?? "linear", progress, animation.intensity));
    const step = Array.isArray(animation.keys) && animation.keys.length > 1 ? keyedStep(animation, progress) : null;
    if (step) ({ from, to, eased } = step);
    if ((step ? step.ease : animation.easing) === "steps")
      target._stepsAt = `${target._stepsAt ?? ""}${animation.id}:${step ? `${step.index}/` : ""}${eased};`;
    const jumps = offsets ? behaviorJumps(offsets, local, duration) : "";
    if (jumps) target._stepsAt = `${target._stepsAt ?? ""}${animation.id}:${jumps};`;
    if (animation.range) eased = textRangeProgress(animation.range, eased, operationUnitIndex(animation, options), operationUnitCount(animation, options));
    if (keys.includes("opacity")) {
      if (animation.discrete) target._discreteOpacity = `${animation.id}:${eased}`;
      else delete target._discreteOpacity;
    }
    for (const key of keys) {
      if (followsPath && (key === "x" || key === "y")) continue;
      const fromValue = Object.hasOwn(from, key) ? from[key] : target[key];
      const toValue = Object.hasOwn(to, key) ? to[key] : target[key];
      target[key] = interpolateChannel(key, target, animation, fromValue, toValue, eased, progress, step);
      if (offsets && typeof target[key] === "number") {
        target[key] += behaviorOffset(offsets, key, Math.min(local, duration), duration);
        if (key === "opacity") target[key] = Math.max(0, Math.min(1, target[key]));
      }
      const lastFrom = lastMove?.from && Object.hasOwn(lastMove.from, key) ? lastMove.from[key] : fromValue;
      const lastTo = lastMove?.to && Object.hasOwn(lastMove.to, key) ? lastMove.to[key] : toValue;
      if (overshoot && typeof target[key] === "number" && typeof lastFrom === "number" && typeof lastTo === "number") {
        target[key] += overshootOffset(overshoot, after, lastTo - lastFrom, (lastTo - lastFrom) * lastMove.rate);
        if (key === "opacity") target[key] = Math.max(0, Math.min(1, target[key]));
      }
    }
    if (keys.includes("effectPreset")) target._effectPresetOperation = { id: animation.id, start: animation.start };
    if (followsPath) {
      const { start: pathStart, end: pathEnd } = motionEndpoints(layer, animation);
      const pose = motionPathAt(pathStart, pathEnd, animation.motionPath, eased);
      if (overshoot && lastMove.at) {
        const near = motionPathAt(pathStart, pathEnd, animation.motionPath, lastMove.at(1 - lastMove.step));
        for (const axis of ["x", "y"])
          pose[axis] += overshootOffset(overshoot, after, pathEnd[axis] - pathStart[axis], (pose[axis] - near[axis]) / (lastMove.step * duration));
      }
      if (!onlyKeys || onlyKeys.includes("x")) target.x = pose.x;
      if (!onlyKeys || onlyKeys.includes("y")) target.y = pose.y;
      if (aligns) alignment = pose.angle + (animation.motionPath.alignmentOffset ?? 0);
    }
    onResize?.(animation, start, before);
    reportTransform();
  }
  if (includeAlignment && alignment !== null) target.rotation = numberForAnimation(target.rotation, 0) + alignment;
}

export function evaluateScene(scene, time) {
  assertFinite(time, "time");
  if (!scene || typeof scene !== "object" || Array.isArray(scene))
    throw new TypeError("scene must be an object");
  const evaluated = cloneData(scene, "scene");
  if (!Array.isArray(evaluated.layers))
    throw new TypeError("scene.layers must be an array");
  const unitCount = Math.max(1, evaluated.layers.length);
  evaluated.layers = evaluated.layers.map((layer, unitIndex) =>
    evaluateLayer(layer, time, { unitIndex, unitCount, unit: "layer" }),
  );
  return evaluated;
}
