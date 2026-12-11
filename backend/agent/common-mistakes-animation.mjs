// Animation, preset, and effect mistake fixes extracted from backend/agent/common-mistakes.mjs.
// Handles add_animation and update_animation(s) reshaping, preset/effect name repair, loose-setting
// detection, and clear refusal examples.
import { PRESETS, presetAnimation } from "../../engine/animation.js";
import { PRESET_DEFINITIONS, PRESET_MADE_FIELDS, resolvePreset } from "../../engine/presetCatalog.js";
import { createLayer } from "../../engine/model.js";
import { EFFECTS, isUnchangedAtOne, relativeSetting, unchangedAtOneWords } from "../../engine/effects/catalog.js";
import { seenNames } from "./seen-names.mjs";
import { EFFECT_ANIMATION_FIELDS } from "../../engine/effects/animation.js";
import { COUNTER_FORBIDDEN_FIELDS } from "../../engine/counter.js";
import { TEXT_EFFECT_FIELDS } from "../../engine/textChange.js";
import { TIMED_ANIMATION_FIELDS } from "../../engine/visibilityOps.js";
import { closest, nearMiss } from "./refs.mjs";
import { isRecord } from "../../engine/numbers.js";
import { joinList } from "./describe.mjs";

const quote = (value) => JSON.stringify(value);

/** An Error with the op that works instead, which the refusal sends as `example`. */
export function mistake(message, example, suggestions) {
  return Object.assign(new Error(message), { example, ...(suggestions?.length ? { suggestions } : {}) });
}

/** A number of seconds written as text ("2s", "500ms", "1.5 seconds"), or null. */
export function timeFromText(value) {
  if (typeof value !== "string") return null;
  const match = /^\s*(-?\d*\.?\d+)\s*(ms|milliseconds?|s|secs?|seconds?)\s*$/i.exec(value);
  if (!match) return null;
  const number = Number(match[1]);
  return /^m/i.test(match[2]) ? number / 1000 : number;
}

// ---- presets and animations -----------------------------------------------------------------
const PRESET_BY_ID = new Map(PRESETS.map((preset) => [preset.id, preset]));
// Which layer type each property preset needs (the others work on a rectangle).
export const PRESET_LAYER = Object.freeze({ arc: "ellipse", "star-shape": "star", "letter-spacing": "text", "line-height": "text", speed: "video" });
// The values each property preset animates (move: x and y), read from the presets themselves.
export const PRESET_VALUE_KEYS = Object.freeze(Object.fromEntries(PRESETS
  .filter((preset) => preset.kind === "custom" && !["change-text", "counter"].includes(preset.id))
  .map((preset) => {
    const layer = createLayer(PRESET_LAYER[preset.id] ?? "rectangle");
    const animation = presetAnimation(preset.id, { ...layer, text: "Text" }, 0);
    return [preset.id, Object.freeze([...new Set([...Object.keys(animation.from ?? {}), ...Object.keys(animation.to ?? {})])])];
  })));
// A value to reach for each property preset, for examples (a test checks they run).
export const PRESET_SAMPLE_TO = Object.freeze({
  move: { x: 1600 }, scale: { scaleX: 1.5, scaleY: 1.5 }, resize: { width: 800, height: 450 }, rotate: { rotation: 360 },
  opacity: { opacity: 0 }, blur: { blur: 20 }, color: { fill: "#ff5500" }, stroke: { strokeWidth: 8, stroke: "#ffffff" }, trim: { strokeEnd: 1 },
  corners: { cornerRadii: [40, 40, 40, 40] }, shadow: { shadow: { color: "#00000080", x: 0, y: 12, blur: 24 } },
  arc: { sweep: 0.5 }, "star-shape": { spikes: 8 }, "letter-spacing": { letterSpacing: 20 }, "line-height": { lineHeight: 1.6 },
  "background-blur": { backgroundBlur: { enabled: true, radius: 24 } }, glass: { glass: { enabled: true } }, speed: { speed: 0.25 },
  tilt: { rotateX: 30, rotateY: -20 }, repeat: { repeatCopies: 12 },
});
// Other names agents give those values.
const VALUE_ALIASES = { angle: "rotation", degrees: "rotation", rotate: "rotation", alpha: "opacity", color: "fill", left: "x", top: "y",
  radius: "cornerRadii", width: "width", height: "height", spacing: "letterSpacing", strokeColor: "stroke", borderWidth: "strokeWidth" };
// Catalog presets agents name in other ways.
const PRESET_WORDS = {
  fade: "preset-fade", "fade-up": "slide-up", "fade-in-up": "slide-up", "fade-in-down": "slide-down", "slide-in": "preset-slide",
  "slide-out": ["preset-slide", "out"], zoom: "preset-grow", "zoom-in": "preset-grow", "zoom-out": "shrink-out", pop: "preset-grow",
  "pop-in": "preset-grow", "scale-in": "preset-grow", "scale-up": "preset-grow", "scale-out": "shrink-out", grow: "preset-grow",
  shrink: "preset-shrink", reveal: "preset-mask", "mask-in": "preset-mask", "wipe-in": "preset-wipe", "type-on": "preset-custom-text",
  typewriter: "preset-custom-text", spin: "rotate", "spin-in": "rotate-in", appear: "preset-appear", "blur-in": "blur-in",
  // Other animation tools' and Lottie's words for a stroke drawing on (the trim preset; the move is draw-on).
  "trim-path": "trim", "trim-paths": "trim", "draw-on": "trim", "line-draw": "trim", "stroke-draw": "trim", "write-on": "trim",
  // A shape modifier's names for copies of a layer (the repeat preset).
  repeater: "repeat", "repeat-copies": "repeat", burst: "repeat",
};
const MODE_WORDS = { in: "in", out: "out", enter: "in", entrance: "in", entry: "in", intro: "in", appear: "in", show: "in",
  exit: "out", leave: "out", outro: "out", disappear: "out", hide: "out" };

export function isPreset(id) {
  if (typeof id !== "string") return false;
  if (PRESET_BY_ID.has(id) || id.startsWith("effect:")) return true;
  return Boolean(catalogPreset(id));
}
// The catalog preset a name stands for, or null. preset-custom-text exists only for text
// (resolvePreset refuses it without text: true), so it is looked up as text too.
function catalogPreset(id) {
  for (const options of [{}, { text: true }]) {
    try { return resolvePreset(id, options); } catch { /* try the next */ }
  }
  return null;
}
function resolveCatalog(id) {
  const preset = catalogPreset(id);
  return preset ? PRESET_DEFINITIONS[preset.id] : null;
}
const ALL_PRESETS = [...Object.keys(PRESET_DEFINITIONS).map((id) => `preset-${id}`), ...PRESETS.map((preset) => preset.id)];

/** The preset (and mode) a name stands for: "fadeIn" -> fade-in, "fade" -> preset-fade. Null if none. */
export function presetFromWord(word) {
  if (typeof word !== "string" || isPreset(word)) return null;
  const kebab = word.trim().replace(/([a-z0-9])([A-Z])/g, "$1-$2").toLowerCase().replace(/[\s_]+/g, "-");
  if (isPreset(kebab)) return { preset: kebab };
  if (isPreset(`preset-${kebab}`)) return { preset: `preset-${kebab}` };
  const word2 = PRESET_WORDS[kebab];
  if (word2) return Array.isArray(word2) ? { preset: word2[0], mode: word2[1] } : { preset: word2 };
  const ending = /^(.*)-(in|out)$/.exec(kebab);
  if (ending && isPreset(`preset-${ending[1]}`)) return { preset: `preset-${ending[1]}`, mode: ending[2] };
  return null;
}

// Values of a property preset under its own names: {scale: 1.5} → {scaleX: 1.5, scaleY: 1.5}.
// A plain number is the preset's one value. Returns {values, unknown}.
function presetValues(presetId, given) {
  const keys = PRESET_VALUE_KEYS[presetId] ?? [];
  const values = {};
  const unknown = [];
  if (given === undefined || given === null) return { values, unknown };
  if (!isRecord(given)) {
    if (typeof given === "number" && presetId === "scale") return { values: { scaleX: given, scaleY: given }, unknown };
    if (typeof given === "number" && presetId === "corners") return { values: { cornerRadii: [given, given, given, given] }, unknown };
    if (keys.length === 1) return { values: { [keys[0]]: given }, unknown };
    return { values, unknown: [quote(given)] };
  }
  for (const [key, value] of Object.entries(given)) {
    if (keys.includes(key)) values[key] = value;
    else if (key === "scale" && keys.includes("scaleX")) Object.assign(values, { scaleX: value, scaleY: value });
    else if (VALUE_ALIASES[key] && keys.includes(VALUE_ALIASES[key]))
      values[VALUE_ALIASES[key]] = VALUE_ALIASES[key] === "cornerRadii" && typeof value === "number" ? [value, value, value, value] : value;
    else if (["value", "to", "amount"].includes(key) && keys.length === 1) values[keys[0]] = value;
    else unknown.push(key);
  }
  return { values, unknown };
}

// add_animation reads these fields; any other is refused, so nothing is dropped unseen.
const ANIMATION_FIELDS = new Set(["type", "sceneId", "layerId", "id", "animation", "effect", "preset", "start", "at", "mode", "parameters",
  "easing", "intensity", "unit", "stagger", "order", "orderSeed", "smoothing", "smoothingIntensity", "range", "motionPath", "shadowChannels", "fromCurrent", "textAnchor", "textClip",
  "duration", "keepStill", "from", "behavior", "anchor", "fill", "peak", "return", "hold"]);
const ANIMATION_PROPERTY_FIELDS = new Set(["type", "sceneId", "layerId", "animationId", "animationIds", "properties"]);
const KINDS = ["in", "out", "custom", "hide", "show"];
// The fields an in, out or custom animation keeps (engine/model.js normalizeAnimation). The model
// copies any other key into the saved animation and nothing reads it, so `ease`, `durration`,
// `repeat` or `yoyo` inside an animation was saved and did nothing. `ease` is easing (listed in
// fixed); any other key is refused with the closest fields.
const TIMED_FIELDS = ["id", "name", "kind", "enabled", "start", "fromCurrent", "preset", "discrete", ...TIMED_ANIMATION_FIELDS];
const TIMED_KINDS = ["in", "out", "custom"];
// The fields any kind of animation has (effects, Change text, Counter and Composed groups too).
const ANY_ANIMATION_FIELDS = [...new Set([...TIMED_FIELDS, ...EFFECT_ANIMATION_FIELDS, ...TEXT_EFFECT_FIELDS, ...COUNTER_FORBIDDEN_FIELDS,
  "animations", "step", "in", "out", "text", "overlap", "anchor", "motionPath"])];
// Words for playing an animation again: kino does it with behavior {loop} (engine/behavior.js).
const REPEAT_WORDS = new Set(["repeat", "repeats", "repeatcount", "repeatdelay", "yoyo", "loop", "loops", "iterations", "iterationcount",
  "alternate", "pingpong"]);

const customExample = (layer, name = "Move", from = { x: 100 }, to = { x: 1600 }) =>
  ({ op: "add_animation", layer, animation: { kind: "custom", name, start: 0, duration: 1, from, to } });
export const presetExample = (layer, preset = "preset-fade") => ({ op: "add_animation", layer, preset, start: 0, duration: 0.5 });

// Builds a working update_animation / update_animations refusal example keeping layer and target ref.
function updateAnimationExample(operation, properties, { ref = operation.animationId, includeLayer = true, op = operation.type } = {}) {
  return {
    op,
    ...(includeLayer && typeof operation.layerId === "string" ? { layer: operation.layerId } : {}),
    ...(op === "update_animations" ? { animationIds: operation.animationIds } : { animation: ref }),
    properties,
  };
}

// The effect key named directly via `effect` or via `preset: "effect:<key>"`.
function effectNameOf(operation) {
  if (typeof operation.effect === "string") return operation.effect;
  if (typeof operation.preset === "string" && operation.preset.startsWith("effect:")) return operation.preset.slice("effect:".length);
  return undefined;
}

// ease → easing, in place (listed in fixed).
function fixEase(values, fixes, prefix) {
  if (!isRecord(values) || values.ease === undefined) return;
  if (values.easing !== undefined && quote(values.easing) !== quote(values.ease))
    throw mistake(`${prefix}ease ${quote(values.ease)} and ${prefix}easing ${quote(values.easing)} disagree: send easing only.`, null);
  values.easing ??= values.ease;
  delete values.ease;
  fixes.push(`${prefix}ease → easing`);
}

// Refuses the keys of `values` that are not in `fields`: they would be saved and do nothing.
// `what` names the thing ("a custom animation"), `example` is an op that works.
function refuseUnknownAnimationFields(values, fields, what, example) {
  const unknown = Object.keys(values).filter((key) => !fields.includes(key));
  if (!unknown.length) return;
  const repeats = unknown.filter((key) => REPEAT_WORDS.has(key.toLowerCase().replace(/[\s_-]/g, "")));
  const others = unknown.filter((key) => !repeats.includes(key));
  const suggestions = others.length ? closest(others[0], fields.filter((field) => !["type", "sceneId", "layerId"].includes(field))) : [];
  const parts = [`${unknown.map(quote).join(", ")} ${unknown.length === 1 ? "is not a field" : "are not fields"} of ${what}, so ${unknown.length === 1 ? "it" : "they"} would do nothing.`];
  if (others.length) parts.push(`Did you mean ${suggestions.join(", ")}?`);
  if (repeats.length) parts.push('To play it again and again, add behavior: {loop: {mode: "cycle"}} (or "pingpong" to play forward then backward).');
  throw Object.assign(mistake(parts.join(" "), example ?? undefined, suggestions), example === null ? { noExample: true } : {});
}

// The values whose keys are fields, with a key one letter or two off a field (durration) renamed
// to it when that field is not given too: what an example built from what was sent keeps.
function knownFields(values, fields) {
  const kept = Object.fromEntries(Object.entries(values).filter(([key]) => fields.includes(key)));
  for (const [key, value] of Object.entries(values)) {
    const near = fields.includes(key) ? null : nearMiss(key, fields);
    if (near && kept[near] === undefined) kept[near] = value;
  }
  return kept;
}

// The fields of an in, out or custom animation object, checked once its kind is known.
function checkAnimationObject(animation, fixes, layer, prefix) {
  fixEase(animation, fixes, prefix);
  if (!TIMED_KINDS.includes(animation.kind)) return;
  const kept = knownFields(animation, TIMED_FIELDS);
  const example = isRecord(kept.from) && isRecord(kept.to) ? { op: "add_animation", layer, animation: kept } : customExample(layer);
  refuseUnknownAnimationFields(animation, TIMED_FIELDS, `${animation.kind === "custom" ? "a" : "an"} ${animation.kind} animation`, example);
}

// `scale` in an animation's from or to is scaleX and scaleY (an animation has no scale value):
// from:{scale:1}, to:{scale:1.12} is from:{scaleX:1, scaleY:1}, to:{scaleX:1.12, scaleY:1.12}, and
// {x, y} pairs are scaleX and scaleY. In place; listed in fixed. Anything else is refused with a
// push that works.
function fixScaleValues(target, fixes, prefix, layer) {
  const moved = [];
  for (const end of ["from", "to"]) {
    const values = target[end];
    if (!isRecord(values) || values.scale === undefined) continue;
    const { scale, ...rest } = values;
    const pair = isRecord(scale) ? { scaleX: scale.x ?? scale.scaleX, scaleY: scale.y ?? scale.scaleY } : { scaleX: scale, scaleY: scale };
    if (![pair.scaleX, pair.scaleY].every((value) => typeof value === "number" || (typeof value === "string" && value.trim() !== "")))
      throw mistake('an animation has no scale: animate scaleX and scaleY, such as from:{"scaleX":1,"scaleY":1}, to:{"scaleX":1.12,"scaleY":1.12}.',
        customExample(layer, "Push", { scaleX: 1, scaleY: 1 }, { scaleX: 1.12, scaleY: 1.12 }));
    target[end] = { ...rest, scaleX: rest.scaleX ?? pair.scaleX, scaleY: rest.scaleY ?? pair.scaleY };
    moved.push(end);
  }
  if (moved.length) fixes.push(`${prefix}${moved.join("/")} scale → scaleX, scaleY`);
}

// start, duration, end and delay as numbers ("0.5s" → 0.5), in place; the field names are
// reported as given.
// property:"volume" with from and/or to as plain numbers: a custom animation of that one number
// ({from:{volume:1}, to:{volume:0.2}}). Changes `holder` and returns the property name, else null.
function plainPropertyValues(holder, fixes, prefix) {
  const key = holder.property;
  if (typeof key !== "string" || !key.trim()) return null;
  const number = (value) => typeof value === "number" && Number.isFinite(value);
  const ends = ["from", "to"].filter((end) => holder[end] !== undefined);
  if (!ends.length || !ends.every((end) => number(holder[end]) || isRecord(holder[end]))) return null;
  if (!ends.some((end) => number(holder[end]))) return null;
  for (const end of ["from", "to"]) holder[end] = number(holder[end]) ? { [key]: holder[end] } : isRecord(holder[end]) ? holder[end] : {};
  delete holder.property;
  fixes.push(`${prefix}property ${quote(key)} with numbers → from ${JSON.stringify(holder.from)}, to ${JSON.stringify(holder.to)}`);
  return key;
}

function fixTimes(target, fixes, prefix = "") {
  for (const field of ["start", "duration", "end", "delay", "time"]) {
    const seconds = timeFromText(target[field]);
    if (seconds === null) continue;
    fixes.push(`${prefix}${field} ${quote(target[field])} → ${seconds}`);
    target[field] = seconds;
  }
  // delay → start, time → start, end → duration.
  for (const field of ["delay", "time"]) {
    if (typeof target[field] !== "number") continue;
    if (target.start === undefined || (field === "delay" && typeof target.start === "number")) {
      const start = field === "delay" ? (target.start ?? 0) + target[field] : target[field];
      fixes.push(`${prefix}${field} → start ${start}`);
      target.start = start;
      delete target[field];
    }
  }
  if (typeof target.end === "number") {
    const start = typeof target.start === "number" ? target.start : 0;
    const duration = Math.round((target.end - start) * 1e6) / 1e6;
    if (target.duration === undefined && duration > 0) {
      fixes.push(`${prefix}end ${target.end} → duration ${duration}`);
      target.duration = duration;
      delete target.end;
    } else if (target.duration === duration) delete target.end;
    else throw mistake(`${prefix}end ${target.end} does not fit start ${start} and duration ${target.duration}; send duration only.`, null);
  }
}

// ---- effect names -----------------------------------------------------------------------------
const EFFECT_KEYS = EFFECTS.map((effect) => effect.key);
const EFFECT_BY_FLAT = new Map(EFFECT_KEYS.map((key) => [key.replace(/-/g, ""), key]));
const EFFECT_ALIASES = { bloom: "glow", halation: "glow", flare: "lens-flare", godrays: "light-rays", godray: "light-rays",
  sunrays: "light-rays", lightray: "light-rays", lightleak: "light-leaks", ember: "embers", spark: "sparks", snowflakes: "snow",
  raindrops: "rain", chromaticaberration: "rgb-shift", chromatic: "rgb-shift", rgbsplit: "rgb-shift",
  depthoffield: "focus-band", dof: "focus-band", tiltshift: "focus-band", rackfocus: "focus-band",
  filmgrain: "grain", noisegrain: "grain", vignetting: "vignette", look: "color-look", filmlook: "color-look",
  expression: "field", mathfield: "field" };
// Names that could mean more than one thing, refused with what to use instead.
const BLURS = ["directional-blur", "zoom-blur", "spin-blur"];
const EFFECT_CHOICES = {
  motionblur: { suggestions: ["directional-blur"], message: '"motion-blur" is not an effect: blur from movement is the shutter, update_project {properties:{shutterAngle:180}}; directional-blur smears a layer one way.' },
  radialblur: { suggestions: ["zoom-blur", "spin-blur"], message: '"radial-blur" is zoom-blur (out from a centre) or spin-blur (around a centre).' },
  blur: { suggestions: BLURS, message: '"blur" is not an effect: a plain blur is the layer\'s blur property (update_layer properties {blur:8}, or a custom animation of blur); the blur effects are directional-blur, zoom-blur and spin-blur.' },
  gaussianblur: { suggestions: BLURS, message: '"gaussian-blur" is not an effect: a plain blur is the layer\'s blur property (update_layer properties {blur:8}, or a custom animation of blur).' },
  particles: { suggestions: ["embers", "sparks", "snow", "dust", "rain", "bokeh"], message: '"particles" is a group: choose embers, sparks, snow, dust, rain or bokeh (library {topic:"rules", name:"particles"}).' },
};

// The catalog key an effect name stands for, or null.
function effectKeyOf(word) {
  if (typeof word !== "string") return null;
  if (EFFECT_KEYS.includes(word)) return word;
  const flat = word.trim().toLowerCase().replace(/[\s_-]+/g, "");
  return EFFECT_BY_FLAT.get(flat) ?? EFFECT_ALIASES[flat] ?? null;
}

// effect:"bloom" → glow (named in fixed); an unknown or unclear name is refused with suggestions.
function fixEffectName(word, fixes, field, layer, given) {
  const key = effectKeyOf(word);
  if (key) {
    if (key !== word) fixes.push(`${field} ${quote(word)} → ${key}`);
    return key;
  }
  const choice = EFFECT_CHOICES[String(word).trim().toLowerCase().replace(/[\s_-]+/g, "")];
  // The effects the plain words stand for (SEEN_AS, the map library search uses) come first,
  // then the spelling-closest names: "color-correct" and "brightness" lead to color-grade.
  const meant = seenNames(String(word), { limit: 8 }).map((line) => line.split(" ")[0]).filter((name) => EFFECT_KEYS.includes(name));
  const suggestions = choice?.suggestions ?? [...new Set([...meant, ...closest(String(word), EFFECT_KEYS)])].slice(0, 3);
  const first = EFFECTS.find((effect) => effect.key === suggestions[0]);
  // The settings of the first suggestion where 1 is unchanged, so 0.5 is not sent as "half a stop".
  const ones = first && !choice ? Object.entries(first.parameters).filter(([, field]) => isUnchangedAtOne(field)).map(([name]) => name) : [];
  const fields = ones.length ? ` In ${first.key}, ${ones.join(", ")}: 1 = unchanged.` : "";
  // The settings the op sent that the first suggestion has (effect:"brightness" with
  // {brightness:1.3}) ride along in the ready call, so the retry does what was asked.
  const kept = first && isRecord(given) ? Object.fromEntries(Object.entries(given).filter(([name]) => Object.hasOwn(first.parameters, name))) : {};
  const parameters = choice?.parameters ?? (Object.keys(kept).length ? kept : undefined);
  throw mistake(choice?.message ?? `unknown effect ${quote(word)}. Did you mean ${suggestions.join(", ")}?${fields}${fields ? "" : ' library {topic:"effects"} lists them all.'}`,
    { op: "add_animation", layer, effect: suggestions[0], ...(parameters ? { parameters } : {}) }, suggestions);
}

// An effect with start and end points (lightning: startX, startY, endX, endY, shares of the box)
// sent as from:[x,y] and to:[x,y], at the top or in parameters, the way a two-point call is
// usually written: the four fields (named in fixed). Points outside -0.5..1.5 are refused, since
// they read as pixels.
function fixEffectPoints(operation, fixes, layer) {
  const definition = EFFECTS.find((effect) => effect.key === operation.effect);
  if (!definition || !["startX", "startY", "endX", "endY"].every((key) => Object.hasOwn(definition.parameters, key))) return;
  const point = (value) => Array.isArray(value) && value.length === 2 && value.every(Number.isFinite);
  for (const [end, x, y] of [["from", "startX", "startY"], ["to", "endX", "endY"]]) {
    const parameters = isRecord(operation.parameters) ? operation.parameters : null;
    const where = point(parameters?.[end]) ? "parameters." : point(operation[end]) ? "" : null;
    if (where === null) continue;
    const value = where ? parameters[end] : operation[end];
    if (value.some((share) => share < -0.5 || share > 1.5))
      throw mistake(`${definition.key} ${where}${end} ${quote(value)}: points are shares 0..1 of the layer's box (${x}, ${y}), not pixels.`,
        { op: "add_animation", layer, effect: definition.key, start: operation.start ?? 0, duration: operation.duration ?? 0.3, parameters: { startX: 0.2, startY: 0.5, endX: 0.8, endY: 0.5 } });
    if (where) delete parameters[end];
    else delete operation[end];
    operation.parameters = { ...(isRecord(operation.parameters) ? operation.parameters : {}), [x]: value[0], [y]: value[1] };
    fixes.push(`${where}${end} ${quote(value)} → ${x}, ${y}`);
  }
}

// The receipt says in plain words what a "1 = unchanged" setting did (exposure 0.5: half as
// bright), and what a signed text such as "+0.5 stop" was taken to mean (ceiling studies a and c:
// 0.5 was meant as half a stop up and darkened the shot to near black).
function noteUnchangedValues(effect, values, resolver) {
  const definition = EFFECTS.find((entry) => entry.key === effect);
  if (!definition || !isRecord(values) || !resolver?.notes) return;
  for (const [name, value] of Object.entries(values)) {
    if (!isUnchangedAtOne(definition.parameters[name])) continue;
    const relative = relativeSetting(effect, name, value);
    if (relative?.name === "stops") resolver.notes.push(`${effect} ${name} ${quote(value)}: stops ${relative.value}, ${Math.abs(relative.value)} stop${Math.abs(relative.value) === 1 ? "" : "s"} ${relative.value < 0 ? "darker" : "brighter"} (0 = unchanged)`);
    else if (relative) resolver.notes.push(`${effect} ${name} ${quote(value)}: ${relative.value}, ${unchangedAtOneWords(name, relative.value)} (1 = unchanged)`);
    else if (typeof value === "number" && value !== 1)
      resolver.notes.push(`${effect} ${name} ${value}: ${unchangedAtOneWords(name, value)} (1 = unchanged${name === "exposure" ? '; for half a stop brighter write "+0.5 stop"' : ""})`);
  }
}

// keyframes:[{time, x, ...}] with times in scene seconds: a custom animation from the first
// time to the last, two frames as from/to, more as keys (t = share of the span). Anything
// else (no or falling times, start or duration beside them, per-frame easing, other
// properties per frame, another animation form) returns false and is refused.
function keyframesAsAnimation(operation, fixes) {
  const frames = operation.keyframes;
  if (!Array.isArray(frames) || frames.length < 2 || frames.length > 64 || !frames.every(isRecord)) return false;
  if (["start", "at", "duration", "animation", "preset", "effect", "from", "to", "keys"].some((field) => operation[field] !== undefined)) return false;
  const times = frames.map((frame) => typeof frame.time === "number" ? frame.time : typeof frame.at === "number" && frame.time === undefined ? frame.at : NaN);
  if (!times.every((time, index) => Number.isFinite(time) && time >= 0 && (index === 0 || time > times[index - 1]))) return false;
  if (frames.some((frame) => ["t", "offset", "easing", "ease", "value"].some((field) => frame[field] !== undefined))) return false;
  const values = frames.map((frame) => Object.fromEntries(Object.entries(frame).filter(([key]) => key !== "time" && key !== "at")));
  const names = (value) => Object.keys(value).sort().join();
  if (!names(values[0]) || values.some((value) => names(value) !== names(values[0]))) return false;
  const [first, span] = [times[0], times.at(-1) - times[0]];
  if (operation.kind !== undefined && !(operation.kind === "custom" || (frames.length === 2 && ["in", "out"].includes(operation.kind)))) return false;
  const kind = operation.kind ?? "custom";
  operation.animation = { kind, name: typeof operation.name === "string" && operation.name.trim() ? operation.name : "Animation",
    start: first, duration: span, ...(operation.easing !== undefined ? { easing: operation.easing } : {}),
    ...(frames.length === 2 ? { from: values[0], to: values[1] }
      : { keys: values.map((value, index) => ({ t: Math.round(((times[index] - first) / span) * 1e6) / 1e6, value })) }) };
  for (const field of ["keyframes", "kind", "easing"]) delete operation[field];
  fixes.push(`keyframes → animation {kind:"${kind}", start ${first}, duration ${Math.round(span * 1e6) / 1e6}, ${frames.length === 2 ? "from, to" : `${frames.length} keys`}}`);
  return true;
}

export function fixAddAnimation(operation, fixes, { layerRef, resolver }) {
  const layer = typeof layerRef === "string" ? layerRef : "title";
  const layerType = () => { try { return resolver?.layerTypeOf(resolver.resolve(operation.layerId ?? layerRef, "layer")); } catch { return null; } };
  for (const field of ["target", "element", "object"]) {
    if (typeof operation[field] === "string" && operation.layerId === undefined) {
      operation.layerId = operation[field];
      delete operation[field];
      fixes.push(`${field} → layer`);
    }
  }
  if (operation.keyframes !== undefined && !keyframesAsAnimation(operation, fixes)) {
    const frames = Array.isArray(operation.keyframes) ? operation.keyframes.filter(isRecord) : [];
    const values = (frame) => Object.fromEntries(Object.entries(frame ?? {}).filter(([key]) => !["time", "t", "at", "offset", "easing"].includes(key)));
    const first = frames[0], last = frames.at(-1);
    let example = customExample(layer, "Move", first ? values(first) : { x: 100 }, last ? values(last) : { x: 1600 });
    if (first && typeof first.time === "number" && typeof last?.time === "number" && last.time > first.time)
      Object.assign(example.animation, { start: first.time, duration: last.time - first.time });
    if (frames.length > 2) {
      // The short form: keys at the top beside start and duration.
      const span = Math.max(1e-3, (typeof last?.time === "number" ? last.time : 1) - (typeof first?.time === "number" ? first.time : 0));
      example = { op: "add_animation", layer, start: example.animation.start, duration: example.animation.duration,
        keys: frames.slice(0, 64).map((frame, index) => ({
          t: typeof frame.time === "number" && typeof first.time === "number" ? Math.min(1, Math.max(0, (frame.time - first.time) / span)) : index / (frames.length - 1),
          value: values(frame) })) };
    }
    throw mistake("keyframes each need a rising time (scene seconds) and the same properties; or send keys:[{t, value, ease?}], t a share 0..1 of the duration.", example);
  }
  fixTimes(operation, fixes);
  fixEase(operation, fixes, "");
  // preset as the object a layer's animation keeps ({id, mode, parameters}): its id is the preset,
  // and its mode and parameters fill the op's own when it gives none.
  if (isRecord(operation.preset) && typeof (operation.preset.id ?? operation.preset.preset) === "string") {
    const { id, preset, mode, parameters } = operation.preset;
    operation.preset = id ?? preset;
    if (mode !== undefined && operation.mode === undefined) operation.mode = mode;
    if (parameters !== undefined && operation.parameters === undefined) operation.parameters = parameters;
    fixes.push(`preset {id:${quote(operation.preset)}} → preset ${quote(operation.preset)}${mode !== undefined ? `, mode ${quote(mode)}` : ""}`);
  }
  // The name the op gives ({name:"Push", from, to}) is the animation's name too, not only its ID.
  let givenName = typeof operation.name === "string" && operation.name.trim() ? operation.name : undefined;
  // {property:"volume", from:1, to:0.2}: numbers for one property are its from and to values.
  if (operation.animation === undefined && operation.preset === undefined && operation.effect === undefined) {
    const key = plainPropertyValues(operation, fixes, "");
    if (key) givenName ??= operation.name = key[0].toUpperCase() + key.slice(1);
  }
  if (isRecord(operation.animation) && operation.animation.property !== undefined) {
    operation.animation = { ...operation.animation };
    const key = plainPropertyValues(operation.animation, fixes, "animation.");
    if (key) operation.animation.name ??= givenName ?? key[0].toUpperCase() + key.slice(1);
  }
  if (typeof operation.effect === "string") operation.effect = fixEffectName(operation.effect, fixes, "effect", layer, operation.parameters);
  fixEffectPoints(operation, fixes, layer);
  if (typeof operation.preset === "string" && operation.preset.startsWith("effect:")) {
    const key = fixEffectName(operation.preset.slice("effect:".length), [], "effect", layer);
    if (`effect:${key}` !== operation.preset) fixes.push(`preset ${quote(operation.preset)} → effect:${key}`);
    operation.preset = `effect:${key}`;
  }
  if (isRecord(operation.animation) && typeof operation.animation.effect === "string")
    operation.animation = { ...operation.animation, effect: fixEffectName(operation.animation.effect, fixes, "animation.effect", layer) };
  noteUnchangedValues(effectNameOf(operation) ?? null, operation.parameters, resolver);
  noteUnchangedValues(isRecord(operation.animation) ? operation.animation.effect : null, operation.animation?.to, resolver);
  if (typeof operation.mode === "string" && MODE_WORDS[operation.mode.toLowerCase()] && operation.mode !== MODE_WORDS[operation.mode.toLowerCase()]) {
    fixes.push(`mode ${quote(operation.mode)} → ${MODE_WORDS[operation.mode.toLowerCase()]}`);
    operation.mode = MODE_WORDS[operation.mode.toLowerCase()];
  }

  // animation: {…}
  if (isRecord(operation.animation)) {
    const animation = { ...operation.animation };
    fixTimes(animation, fixes, "animation.");
    fixEase(animation, fixes, "animation.");
    if (animation.kind === undefined && typeof animation.type === "string") {
      animation.kind = animation.type;
      delete animation.type;
      fixes.push("animation.type → kind");
    }
    // A preset inside the animation is a preset op, or (a property preset with values) a custom
    // animation. A custom animation that names a property preset takes its name.
    if (typeof animation.preset === "string" && animation.kind !== undefined && PRESET_VALUE_KEYS[animation.preset]) {
      animation.name ??= givenName ?? PRESET_BY_ID.get(animation.preset).name;
      delete animation.preset;
      fixes.push("animation.preset → name");
    }
    if (typeof animation.preset === "string") {
      const { preset, kind, ...rest } = animation;
      delete operation.animation;
      for (const [key, value] of Object.entries(rest)) if (operation[key] === undefined) operation[key] = value;
      operation.preset = preset;
      fixes.push("animation.preset → preset");
      // Its kind is read next to the preset below (kind "out" was dropped here, so an exit was
      // made as an entrance).
      if (kind !== undefined && operation.kind === undefined) operation.kind = kind;
    } else {
      const named = typeof animation.kind === "string" ? (presetFromWord(animation.kind)?.preset ?? animation.kind) : null;
      if (named && PRESET_VALUE_KEYS[named]) {
        fixes.push(`animation.kind ${quote(animation.kind)} → custom`);
        animation.name ??= givenName ?? PRESET_BY_ID.get(named).name;
        animation.kind = "custom";
      } else if (typeof animation.kind === "string" && MODE_WORDS[animation.kind.toLowerCase()] && !KINDS.includes(animation.kind)) {
        fixes.push(`animation.kind ${quote(animation.kind)} → ${MODE_WORDS[animation.kind.toLowerCase()]}`);
        animation.kind = MODE_WORDS[animation.kind.toLowerCase()];
      } else if (["tween", "keyframe", "keyframes", "animate", "property", "transition"].includes(String(animation.kind).toLowerCase())) {
        fixes.push(`animation.kind ${quote(animation.kind)} → custom`);
        animation.kind = "custom";
      }
      if (animation.kind === undefined && (animation.from !== undefined || animation.to !== undefined || Array.isArray(animation.keys))) {
        animation.kind = "custom";
        fixes.push(`animation.kind custom (it has ${Array.isArray(animation.keys) ? "keys" : "from/to"})`);
      }
      if (["in", "out", "custom"].includes(animation.kind)) {
        // Top-level timing belongs to the animation.
        for (const field of ["start", "duration", "easing"]) {
          if (animation[field] === undefined && operation[field] !== undefined) {
            animation[field] = operation[field];
            delete operation[field];
          }
        }
        animation.start ??= 0;
        animation.duration ??= 0.6;
        // A missing from starts where the layer is drawn at the animation's start (engine/operations.js
        // fillLeftOutFrom); a missing to ends at the layer's own values. This is documented, so
        // it is not listed in fixed.
        for (const end of ["from", "to"]) animation[end] ??= {};
        if (!isRecord(animation.from) || !isRecord(animation.to))
          throw mistake('animation from and to are objects of layer values, such as {"x":100}.', customExample(layer));
      }
      if (animation.kind === undefined)
        throw mistake('animation needs kind: "custom" with from and to (or use a preset).', customExample(layer));
      operation.animation = animation;
    }
  }

  // No preset and no animation, but from/to: a custom animation. keys at the top is the
  // documented short form of animation {kind:"custom", keys}, so it is not listed in fixed.
  const topKeys = Array.isArray(operation.keys);
  if (operation.animation === undefined && operation.preset === undefined && operation.effect === undefined
    && (isRecord(operation.to) || isRecord(operation.from) || topKeys)) {
    // kind beside from/to ({layer, kind:"out", from, to}) is the animation's kind.
    const kind = ["in", "out", "custom"].includes(operation.kind) ? operation.kind : "custom";
    if (operation.kind === kind) delete operation.kind;
    operation.animation = { kind, name: givenName ?? "Animation", start: typeof operation.start === "number" ? operation.start : 0,
      duration: operation.duration ?? 0.6, ...(operation.easing !== undefined ? { easing: operation.easing } : {}),
      from: operation.from ?? {}, to: operation.to ?? {}, ...(topKeys ? { keys: operation.keys } : {}) };
    for (const field of ["from", "to", "start", "duration", "easing", "keys"]) delete operation[field];
    if (!topKeys) fixes.push(`from/to → animation {kind:"${kind}"}`);
  }

  // preset:"glow" (no animation preset has that name): the glow effect.
  if (typeof operation.preset === "string" && operation.animation === undefined && operation.effect === undefined
    && !isPreset(operation.preset) && !presetFromWord(operation.preset) && effectKeyOf(operation.preset)) {
    operation.effect = effectKeyOf(operation.preset);
    fixes.push(`preset ${quote(operation.preset)} → effect ${operation.effect}`);
    delete operation.preset;
  }
  if (typeof operation.preset === "string" && operation.animation === undefined) {
    let word = presetFromWord(operation.preset);
    // On text, a write-on (or draw-on) is a type-on, not a stroke trim.
    if (word?.preset === "trim" && layerType() === "text") word = { preset: "preset-custom-text" };
    if (word) {
      fixes.push(`preset ${quote(operation.preset)} → ${word.preset}${word.mode && operation.mode === undefined ? ` (mode ${word.mode})` : ""}`);
      operation.preset = word.preset;
      if (word.mode && operation.mode === undefined) operation.mode = word.mode;
    }
    if (!isPreset(operation.preset)) {
      const suggestions = closest(operation.preset, ALL_PRESETS);
      throw mistake(`unknown animation preset ${quote(operation.preset)}. Did you mean ${suggestions.join(", ")}? library {topic:"presets"} lists them all.`,
        presetExample(layer, suggestions[0]), suggestions);
    }
    fixKindNextToPreset(operation, fixes, layer);
    const id = operation.preset;
    // A property preset given the values to reach: a custom animation of exactly those values.
    if (PRESET_VALUE_KEYS[id] && (operation.parameters !== undefined || operation.to !== undefined || operation.from !== undefined)) {
      const parameters = isRecord(operation.parameters) ? { ...operation.parameters } : operation.parameters;
      const nestedTo = isRecord(parameters) && parameters.to !== undefined && (isRecord(parameters.to) || parameters.from !== undefined) ? parameters.to : undefined;
      const nestedFrom = isRecord(parameters) && nestedTo !== undefined ? parameters.from : undefined;
      const to = presetValues(id, operation.to ?? nestedTo ?? (nestedTo === undefined ? parameters : undefined));
      const from = presetValues(id, operation.from ?? nestedFrom);
      const unknown = [...to.unknown, ...from.unknown];
      const name = givenName ?? PRESET_BY_ID.get(id).name;
      const keys = PRESET_VALUE_KEYS[id];
      if (unknown.length || (!Object.keys(to.values).length && !Object.keys(from.values).length))
        throw mistake(`${id} animates ${keys.join(", ")}${unknown.length ? `, not ${unknown.join(", ")}` : ""}: put the values to reach in to (from is optional; left out, it starts where the layer is drawn at its start).`,
          customExample(layer, name, {}, PRESET_SAMPLE_TO[id]));
      // A trim draws on: strokeEnd left out of from starts at the stroke's start (nothing drawn)
      // and holds there until it starts, as an In does; a trim to its start draws the line off.
      let drawsOff = false;
      if (id === "trim" && typeof to.values.strokeEnd === "number" && from.values.strokeEnd === undefined) {
        const startAt = from.values.strokeStart ?? to.values.strokeStart ?? 0;
        drawsOff = to.values.strokeEnd <= startAt;
        from.values.strokeEnd = drawsOff ? 1 : startAt;
      }
      const kind = ["in", "out"].includes(operation.mode) ? operation.mode : id !== "trim" ? "custom" : drawsOff ? "out" : "in";
      operation.animation = { kind, name, start: typeof operation.start === "number" ? operation.start : 0, duration: operation.duration ?? 0.6,
        ...(operation.easing !== undefined ? { easing: operation.easing } : {}), from: from.values, to: to.values };
      for (const field of ["preset", "parameters", "mode", "from", "to", "start", "duration", "easing"]) delete operation[field];
      if (typeof operation.animation.start !== "number") operation.animation.start = 0;
      fixes.push(`${id} with values → animation {kind:"${kind}", name:"${name}", from, to}`);
    } else if (!PRESET_VALUE_KEYS[id] && !id.startsWith("effect:")) {
      // A catalog preset's own settings at the top level (direction, distance, …) are its parameters.
      const definition = resolveCatalog(id);
      if (definition) {
        for (const key of Object.keys(definition.parameters)) {
          if (operation[key] === undefined) continue;
          operation.parameters = { ...(isRecord(operation.parameters) ? operation.parameters : {}), [key]: operation[key] };
          delete operation[key];
          fixes.push(`${key} → parameters.${key}`);
        }
      }
      if (operation.to !== undefined || (operation.from !== undefined && !id.startsWith("effect:")))
        throw mistake(`${id} takes parameters, not from/to. To animate chosen values, send a custom animation.`, customExample(layer));
    }
  }

  if (isRecord(operation.animation) && operation.animation.kind !== "effect" && operation.animation.effect === undefined) {
    operation.animation = { ...operation.animation };
    fixScaleValues(operation.animation, fixes, "animation.", layer);
  }
  if (operation.effect !== undefined || typeof operation.preset === "string") fixKindNextToPreset(operation, fixes, layer);
  // A name for a preset animation names it for later ops (as its ID).
  refuseUnknownAnimationFields(operation, [...ANIMATION_FIELDS, "name"], "add_animation",
    operation.animation ? customExample(layer) : presetExample(layer, typeof operation.preset === "string" ? operation.preset : undefined));
  if (isRecord(operation.animation)) checkAnimationObject(operation.animation, fixes, layer, "animation.");
}

// kind belongs to animation:{kind, from, to}. Next to a preset or an effect it is read as what
// it says, and listed in fixed: kind "in" is a preset's default (dropped), kind "out" is
// mode:"out", and a kind that names the preset or effect itself ("effect", "preset", "fade") is
// dropped. Anything else (kind "custom" with a preset, kind "out" with an effect) is refused
// with both ways written out. Before, every one was refused with '"kind" is not a field of
// add_animation. Did you mean id, at, easing?'.
function fixKindNextToPreset(operation, fixes, layer) {
  if (operation.kind === undefined) return;
  const { kind } = operation;
  delete operation.kind;
  const word = String(kind).trim().toLowerCase();
  const effect = effectNameOf(operation);
  if (effect !== undefined) {
    if (word === "effect" || effectKeyOf(word) === effect) {
      fixes.push(`kind ${quote(kind)} dropped (an effect takes no kind)`);
      return;
    }
    throw mistake(`kind ${quote(kind)} does not go with an effect: an effect has no in or out and takes no kind. `
      + `Send {layer, effect:${quote(effect)}, start, duration}; to show or hide the layer around it, add a preset such as preset-fade (mode "out" for an exit).`,
      { op: "add_animation", layer, effect, start: 0, duration: 1 });
  }
  const preset = operation.preset;
  // The example keeps the times, easing and settings that were sent (an exit at 4 s stays at
  // 4 s), as the unknown-field refusal does.
  const sent = knownFields(operation, ["start", "at", "duration", "easing", "parameters", "intensity", "smoothing", "smoothingIntensity", "name"]);
  const base = presetExample(layer, preset);
  if (sent.at !== undefined && sent.start === undefined) delete base.start;
  const exitExample = { ...base, ...sent, mode: "out" };
  const mode = MODE_WORDS[word];
  if (mode) {
    if (operation.mode !== undefined && operation.mode !== mode)
      throw mistake(`kind ${quote(kind)} and mode ${quote(operation.mode)} disagree. A preset takes mode ("in", the default, or "out"), not kind.`, exitExample);
    if (mode === "out" && !PRESET_VALUE_KEYS[preset] && !resolveCatalog(preset))
      throw mistake(`${preset} has no in or out, so it takes neither kind nor mode. Send {layer, preset:${quote(preset)}, start}.`,
        { op: "add_animation", layer, preset, start: 0 });
    if (mode === "out") {
      operation.mode = "out";
      fixes.push(`kind ${quote(kind)} → mode "out"`);
    } else fixes.push(`kind ${quote(kind)} dropped (a preset is an entrance unless mode is "out")`);
    return;
  }
  if (word === "preset" || word === preset || (presetFromWord(word)?.preset ?? word) === preset) {
    fixes.push(`kind ${quote(kind)} dropped (a preset takes no kind)`);
    return;
  }
  throw mistake(`kind ${quote(kind)} does not go with a preset. A preset takes mode ("in", the default, or "out"), not kind (example: an exit). `
    + 'For values you choose, send animation:{kind:"custom", from, to} without a preset.', exitExample);
}

// ---- update_animation(s) ----------------------------------------------------------------------
const EFFECT_FIELD_WORDS = { ease: "easing", delay: "start", length: "duration" };
const EDITABLE_EFFECT_FIELDS = [...EFFECT_ANIMATION_FIELDS].filter((field) => !["id", "kind", "effect", "from", "to"].includes(field));
const SETTINGS_GO_IN_TO = "An effect's settings go in properties.to (the values it ends at) and properties.from (where it starts).";

// The effect animation field a mistyped key stands for, or null.
function effectFieldFor(key) {
  const lower = key.toLowerCase();
  const exact = EDITABLE_EFFECT_FIELDS.find((field) => field.toLowerCase() === lower);
  if (exact || EFFECT_FIELD_WORDS[lower]) return exact ?? EFFECT_FIELD_WORDS[lower];
  const prefixed = lower.length >= 3 ? EDITABLE_EFFECT_FIELDS.filter((field) => field.toLowerCase().startsWith(lower)) : [];
  return prefixed.length === 1 ? prefixed[0] : nearMiss(key, EDITABLE_EFFECT_FIELDS);
}

// The setting of `settings` a key names: exactly, in another case, or one letter off.
const settingFor = (key, settings) => settings.find((name) => name === key)
  ?? settings.find((name) => name.toLowerCase() === key.toLowerCase()) ?? nearMiss(key, settings);

// What the loose keys of an effect animation's properties stand for: settings moved into `to`,
// renamed animation fields, and keys that are neither, with the reason in sentences.
function sortLooseEffectKeys(properties, effectKey) {
  const loose = Object.keys(properties).filter((key) => !EFFECT_ANIMATION_FIELDS.has(key));
  const settings = Object.keys(EFFECTS.find((effect) => effect.key === effectKey)?.parameters ?? {});
  const kept = Object.fromEntries(Object.entries(properties).filter(([key]) => !loose.includes(key)));
  const moved = {};
  const parts = [];
  const exact = [];
  for (const key of loose) {
    const setting = settingFor(key, settings);
    const field = setting ? null : effectFieldFor(key);
    if (setting) moved[setting] = properties[key];
    if (setting === key) exact.push(key);
    else if (setting) parts.push(`${key} is not a ${effectKey} setting or an animation field. Did you mean the setting ${setting}?`);
    else if (field) {
      if (kept[field] === undefined) kept[field] = properties[key];
      parts.push(`${key} is not an effect animation field. Did you mean ${field}?`);
    } else {
      parts.push(`${key} is neither a ${effectKey} setting nor an animation field (its settings: ${settings.join(", ")}; fields: ${EDITABLE_EFFECT_FIELDS.join(", ")}).`);
    }
  }
  if (exact.length) {
    const named = exact.join(exact.length === 2 ? " and " : ", ");
    parts.unshift(`${named} ${exact.length > 1 ? "are" : "is a"} ${effectKey} setting${exact.length > 1 ? "s" : ""}, not ${exact.length > 1 ? "animation fields" : "an animation field"}.`);
  }
  return { loose, kept, moved, parts, settingLike: Object.keys(moved).length > 0 || parts.some((part) => part.includes("neither")) };
}

function refuseLooseEffectSettings(operation, properties, target, parameters) {
  const { loose, kept, moved, parts, settingLike } = sortLooseEffectKeys(properties, target.effect);
  if (!loose.length) return;
  // A `to` that was sent wins over a loose key with the same setting.
  const to = { ...(isRecord(parameters) ? parameters : {}), ...moved, ...(isRecord(kept.to) ? kept.to : {}) };
  const changes = { ...kept, ...(Object.keys(to).length ? { to } : {}) };
  const message = `${parts.join(" ")}${settingLike ? ` ${SETTINGS_GO_IN_TO}` : ""}`;
  if (!Object.keys(changes).length) throw Object.assign(mistake(message), { noExample: true });
  throw mistake(message, updateAnimationExample(operation, changes, { op: "update_animation" }));
}

// update_animations {animationIds:["A1"], properties:{gamma:0.6}} on effects: the same mistake.
// Its fix is one update_animation for each effect, because update_animations replaces the whole
// of to (so the effect's other settings would go back to their defaults) and update_animation
// keeps the settings it does not name.
function refuseLooseEffectSettingsOnMany(operation, targets) {
  const properties = operation.properties;
  const effects = targets.map((target, index) => ({ target, ref: operation.animationIds[index] })).filter(({ target }) => target.kind === "effect");
  if (!effects.length) return;
  const sorted = effects.map((entry) => ({ ...entry, ...sortLooseEffectKeys(properties, entry.target.effect) }));
  const moving = sorted.filter((entry) => Object.keys(entry.moved).length);
  if (!moving.length) return;
  const ops = moving.map(({ ref, kept, moved }) => ({ op: "update_animation", animation: typeof ref === "string" ? ref : ref?.animationId,
    properties: { ...kept, to: { ...moved, ...(isRecord(kept.to) ? kept.to : {}) } } }));
  throw mistake(`${moving[0].parts.join(" ")} ${SETTINGS_GO_IN_TO} update_animations replaces all of to, so send one update_animation for each effect: it keeps the settings it does not name.`,
    ops.length === 1 ? ops[0] : ops);
}

// update_animation(s) properties that the animations it changes do not have (`loop`,
// `durration`) were saved and did nothing; they are refused. `parameters` on a preset animation
// is its preset.parameters (listed in fixed). When every target is known and is
// an in, out or custom animation, its own fields are the measure; otherwise (an effect is checked
// by refuseLooseEffectSettings, and one made in the same edit is not known yet) any animation's.
function refuseUnknownUpdateFields(operation, targets, fixes) {
  if (targets?.some((animation) => animation?.kind === "effect")) return;
  const timed = targets?.length && targets.every((animation) => TIMED_KINDS.includes(animation?.kind));
  // A preset's settings are its preset.parameters, as add_animation's parameters are.
  const { properties } = operation;
  // The keys sent that change the preset, for a refusal that names them.
  const presetKeys = isRecord(properties.preset) ? ["preset"] : [];
  if (timed && targets.every((animation) => isRecord(animation.preset)) && isRecord(properties.parameters) && properties.preset === undefined) {
    properties.preset = { parameters: properties.parameters };
    delete properties.parameters;
    fixes.push("properties.parameters → preset.parameters");
    presetKeys.push("parameters");
  }
  // So are its mode and its own settings sent beside the other fields: {mode:"in"} was refused
  // with "Did you mean id, name, order?" and {direction:"left"} with "Did you mean duration,
  // discrete, anchor?". A setting is moved only when every target's preset has it.
  if (timed && targets.every((animation) => isRecord(animation.preset)) && (properties.preset === undefined || isRecord(properties.preset))) {
    const settings = Object.keys(properties).filter((key) => !TIMED_FIELDS.includes(key)
      && targets.every((animation) => Object.hasOwn(PRESET_DEFINITIONS[animation.preset.id]?.parameters ?? {}, key)));
    const mode = properties.mode !== undefined && !TIMED_FIELDS.includes("mode");
    // {direction:"up", preset:{parameters:{direction:"left"}}} kept "left" and said direction was
    // moved: two values for one setting are refused, naming both, and nothing is saved.
    refuseTwoValues(operation, properties, mode ? ["mode", ...settings] : settings, presetKeys.includes("parameters") ? "parameters" : "preset.parameters");
    if (mode || settings.length) {
      const preset = { ...(properties.preset ?? {}) };
      if (mode) {
        preset.mode ??= properties.mode;
        delete properties.mode;
        fixes.push("mode → preset.mode");
        presetKeys.push("mode");
      }
      if (settings.length) {
        preset.parameters = { ...Object.fromEntries(settings.map((key) => [key, properties[key]])), ...(isRecord(preset.parameters) ? preset.parameters : {}) };
        for (const key of settings) {
          delete properties[key];
          fixes.push(`${key} → preset.parameters.${key}`);
        }
        presetKeys.push(...settings);
      }
      properties.preset = preset;
    }
  }
  readKindAsMode(operation, fixes);
  const fields = timed ? TIMED_FIELDS : ANY_ANIMATION_FIELDS;
  refusePresetWithValues(operation, presetKeys, fields);
  const kept = knownFields(operation.properties, fields);
  const example = Object.keys(kept).length ? updateAnimationExample(operation, kept, { includeLayer: false }) : null;
  const kinds = timed ? [...new Set(targets.map((animation) => animation.kind))] : null;
  refuseUnknownAnimationFields(operation.properties, fields, kinds ? `${kinds.length === 1 ? (kinds[0] === "custom" ? "a custom" : `an ${kinds[0]}`) : "an in, out or custom"} animation` : "an animation", example);
}

// The value a loose preset setting or mode stands beside in the preset sent with it.
function refuseTwoValues(operation, properties, keys, parametersName) {
  const preset = isRecord(properties.preset) ? properties.preset : {};
  const nested = isRecord(preset.parameters) ? preset.parameters : {};
  const clashes = keys.map((key) => (key === "mode" ? ["mode", "preset.mode", preset.mode] : [key, `${parametersName}.${key}`, nested[key]]))
    .filter(([key, , value]) => value !== undefined && quote(value) !== quote(properties[key]));
  if (!clashes.length) return;
  const loose = new Set(clashes.map(([key]) => key));
  const kept = Object.fromEntries(Object.entries(properties).filter(([key]) => !loose.has(key)));
  const example = updateAnimationExample(operation, kept);
  throw mistake(`${joinList(clashes.map(([key, where, value]) => `${key} ${quote(properties[key])} and ${where} ${quote(value)}`))} give one setting two values, so nothing was saved. `
    + "Send each value once, in the preset (example: the preset's values), or beside it without the preset.", example);
}

// {preset:{mode:"out"}, kind:"out"}: a kind of "in" or "out" next to a preset is its mode, as
// the docs say. It was refused as a value the preset works out itself. A kind that disagrees with
// a mode sent with it is refused, naming both.
function readKindAsMode(operation, fixes) {
  const { properties } = operation;
  if (!isRecord(properties.preset) || !["in", "out"].includes(properties.kind)) return;
  const { kind } = properties;
  const { mode } = properties.preset;
  if (mode !== undefined && mode !== kind) {
    const { kind: _kind, ...kept } = properties;
    throw mistake(`kind ${quote(kind)} and preset.mode ${quote(mode)} disagree, so nothing was saved. Next to a preset, kind is read as its mode: send one of them (example: the mode).`,
      updateAnimationExample(operation, kept));
  }
  properties.preset = { ...properties.preset, mode: kind };
  delete properties.kind;
  fixes.push(`kind ${quote(kind)} → preset.mode ${quote(kind)}`);
}

// update_animation {direction:"up", to:{y:100}} on a slide exit was saved with fixed ["direction
// → preset.parameters.direction"] and the to thrown away: a preset works out its from and to
// itself (engine/presetCatalog.js patchPresetAnimation). A preset change (preset, parameters, mode
// or one of the preset's settings) sent with from, to, kind, discrete, motionPath, anchor or
// fromCurrent is refused. Its example keeps the preset change; the reason also gives the op that
// keeps the values instead, which makes the animation a plain one. Both keep the other fields.
function refusePresetWithValues(operation, presetKeys, fields) {
  const { properties } = operation;
  if (!isRecord(properties.preset)) return;
  const values = PRESET_MADE_FIELDS.filter((key) => Object.hasOwn(properties, key));
  if (!values.length) return;
  // A key that is not an animation field is left out of both ops, and named.
  const unknown = Object.keys(properties).filter((key) => !fields.includes(key));
  const { preset, ...rest } = Object.fromEntries(Object.entries(properties).filter(([key]) => fields.includes(key)));
  const others = Object.fromEntries(Object.entries(rest).filter(([key]) => !values.includes(key)));
  const sent = Object.fromEntries(values.map((key) => [key, properties[key]]));
  // from, to, kind, discrete and motionPath make a preset a plain animation; anchor and
  // fromCurrent alone do not, so preset:null does it then.
  const detaches = values.some((key) => ["from", "to", "kind", "discrete", "motionPath"].includes(key));
  const named = presetKeys.length ? presetKeys : ["preset"];
  const plain = updateAnimationExample(operation, { ...others, ...(detaches ? {} : { preset: null }), ...sent });
  const settings = updateAnimationExample(operation, { ...others, preset });
  throw mistake(`${joinList(named.map(quote))} change${named.length === 1 ? "s" : ""} the preset, which works out the animation's from and to itself, so the ${joinList(values)} sent with ${named.length === 1 ? "it" : "them"} would be lost. `
    + `Send one of the two. The preset's settings alone: ${quote(settings)}. Or your ${joinList(values)} without the preset, which makes it a plain animation (a later preset change then needs the preset's id): ${quote(plain)}`
    + `${unknown.length ? `. ${joinList(unknown.map(quote))} ${unknown.length === 1 ? "is not a field" : "are not fields"} of an animation, so both leave ${unknown.length === 1 ? "it" : "them"} out.` : ""}`,
  settings);
}

// update_animation {preset:{parameters:{distance:80}}} on an animation whose from or to was set
// (which makes a preset a plain animation, though it keeps its name "Slide In ↑") was refused
// with "Unknown preset id undefined". Now the refusal says why, and its example gives the preset
// back: the id its name starts with, its kind as mode, and the direction and distance its from
// and to move by (a slide's distance is a share of the layer's height or width).
function refuseNoPreset(operation, targets, resolver) {
  const preset = operation.properties?.preset;
  if (!isRecord(preset) || preset.id !== undefined || !targets?.length) return;
  const index = targets.findIndex((animation) => TIMED_KINDS.includes(animation?.kind) && !isRecord(animation.preset));
  if (index < 0) return;
  const plain = targets[index];
  const ref = operation.animationId ?? operation.animationIds?.[index];
  const id = Object.values(PRESET_DEFINITIONS).map((definition) => definition.id)
    .filter((each) => typeof plain.name === "string" && ["In", "Out"].some((way) => `${plain.name} `.startsWith(`${PRESET_DEFINITIONS[each].name} ${way} `)))
    .sort((a, b) => PRESET_DEFINITIONS[b].name.length - PRESET_DEFINITIONS[a].name.length)[0];
  const sent = isRecord(preset.parameters) ? preset.parameters : {};
  const parameters = { ...(id ? slideSettings(id, plain, resolver) : {}), ...sent };
  const mode = preset.mode ?? (["in", "out"].includes(plain.kind) ? plain.kind : undefined);
  const whole = { id: id ?? "slide", ...(mode ? { mode } : {}), ...(Object.keys(parameters).length ? { parameters } : {}) };
  const named = typeof ref === "string" ? quote(ref) : "This animation";
  // A from or to sent beside the preset would be lost (refusePresetWithValues): the op that makes
  // it a preset again leaves them out, and the one that keeps them leaves out the preset.
  const { preset: _preset, ...rest } = operation.properties;
  const values = PRESET_MADE_FIELDS.filter((key) => Object.hasOwn(rest, key));
  const kept = Object.fromEntries(Object.entries(rest).filter(([key]) => !values.includes(key)));
  // A custom animation, or one whose name is no preset's, never had a preset: the example that
  // gave it one ("slide") replaced its own move. Its from and to are what change it.
  if (plain.kind === "custom" || !id) {
    const timed = (entries) => Object.fromEntries(entries.filter(([key]) => key !== "preset" && TIMED_FIELDS.includes(key)));
    const current = Object.fromEntries(["from", "to"].filter((key) => isRecord(plain[key]) && Object.keys(plain[key]).length).map((key) => [key, plain[key]]));
    const changes = values.length ? timed(Object.entries(rest)) : { ...timed(Object.entries(kept)), ...current };
    const example = Object.keys(current).length || values.length ? updateAnimationExample(operation, changes, { ref }) : null;
    const now = Object.entries(current).map(([key, value]) => `${key} ${quote(value)}`).join(", ");
    const text = `${named} is a plain animation with no preset${typeof plain.name === "string" ? ` (named ${quote(plain.name)})` : ""}: it moves between the from and to it was given, so it has no preset settings to change. `
      + `To change how it moves, send its from or to with the values it should have${now ? ` (now ${now})` : ""}${example ? `: ${quote(example)}` : "."}`;
    if (!example || operation.type !== "update_animation") throw Object.assign(mistake(text), { noExample: true });
    throw mistake(text, example);
  }
  const message = `${named} is not a preset any more: setting its from or to made it a plain animation${typeof plain.name === "string" ? ` (it kept the name ${quote(plain.name)})` : ""}, so it has no preset settings to change. `
    + `To make it a preset again, give the preset's id: ${quote({ preset: whole })}; its from and to are then worked out from the layer's place.`
    + `${id ? "" : ' library {topic:"rules", name:"presets"} lists the ids.'}`
    + `${values.length ? ` To keep it plain with your ${values.join(" and ")}, leave out preset: ${quote(updateAnimationExample(operation, rest, { ref }))}` : ""}`;
  if (!id || operation.type !== "update_animation") throw Object.assign(mistake(message), { noExample: true });
  throw mistake(message, updateAnimationExample(operation, { ...kept, preset: whole }, { ref, op: "update_animation" }));
}

// The direction and distance a plain animation made from a slide (or blur & slide) moves by, as
// that preset's settings: an entrance moves into place, an exit away from it. {} for another
// preset, or when its from and to do not move one way.
function slideSettings(id, animation, resolver) {
  if (!["slide", "blur-slide"].includes(id)) return {};
  const step = (key) => (typeof animation.from?.[key] === "number" && typeof animation.to?.[key] === "number" ? animation.to[key] - animation.from[key] : 0);
  const [dx, dy] = [step("x"), step("y")];
  if ((dx !== 0) === (dy !== 0)) return {};
  // Into place: an entrance moves the way it is named, an exit the other way.
  const into = animation.kind === "out" ? -1 : 1;
  const direction = dy ? (dy * into < 0 ? "up" : "down") : (dx * into < 0 ? "left" : "right");
  const layer = resolver?.objects?.animations?.find((entry) => entry.animation === animation || entry.animation?.id === animation.id)?.layer;
  const size = layer && layer.type !== "text" ? Number(layer[dy ? "height" : "width"]) : NaN;
  const distance = Number.isFinite(size) && size > 0 ? Math.round(Math.abs(dy || dx) / size * 1000) / 10 : undefined;
  return { direction, ...(distance !== undefined && distance <= 1000 ? { distance } : {}) };
}

function targetAnimations(operation, resolver) {
  const refs = operation.animationId !== undefined ? [operation.animationId] : Array.isArray(operation.animationIds) ? operation.animationIds : [];
  if (!refs.length) return null;
  let layerId;
  try { if (typeof operation.layerId === "string") layerId = resolver.resolve(operation.layerId, "layer"); } catch { /* checked later */ }
  const found = refs.map((ref) => {
    try {
      const id = resolver.resolve(ref, "animation", { layerId });
      return resolver.objects.animations.find((entry) => entry.id === id)?.animation ?? null;
    } catch { return null; }
  });
  return found.every(Boolean) ? found : null;
}

/** Fixes update_animation and update_animations in place, resolving target animations once. */
export function fixUpdateAnimation(operation, fixes, resolver) {
  const loose = Object.keys(operation).filter((key) => !ANIMATION_PROPERTY_FIELDS.has(key));
  if (loose.length) {
    operation.properties = { ...(isRecord(operation.properties) ? operation.properties : {}) };
    for (const key of loose) {
      if (operation.properties[key] === undefined) operation.properties[key] = operation[key];
      delete operation[key];
    }
    fixes.push(`${loose.join(", ")} → properties`);
  }
  if (!isRecord(operation.properties)) return;
  fixTimes(operation.properties, fixes, "properties.");
  fixEase(operation.properties, fixes, "properties.");
  // Resolve target animations once and reuse across all checks (previously resolved up to 5 times).
  const targets = targetAnimations(operation, resolver);
  // from or to as a number, on an animation of one property: that property's value.
  if (["from", "to"].some((end) => typeof operation.properties[end] === "number")) {
    const keys = (targets ?? []).map((animation) => [...new Set([...Object.keys(animation?.from ?? {}), ...Object.keys(animation?.to ?? {})])]);
    const only = keys[0]?.length === 1 && keys.every((list) => list.length === 1 && list[0] === keys[0][0]) ? keys[0][0] : null;
    if (only) {
      operation.properties = { ...operation.properties };
      for (const end of ["from", "to"]) if (typeof operation.properties[end] === "number") operation.properties[end] = { [only]: operation.properties[end] };
      fixes.push(`properties from/to number → ${only} value`);
    }
  }
  refuseNoPreset(operation, targets, resolver);
  refuseUnknownUpdateFields(operation, targets, fixes);
  if (operation.properties.effect === undefined && !(targets ?? []).some((animation) => animation?.kind === "effect"))
    fixScaleValues(operation.properties, fixes, "properties.", typeof operation.layerId === "string" ? operation.layerId : "title");
  if (operation.type === "update_animations" && Array.isArray(operation.animationIds) && targets)
    refuseLooseEffectSettingsOnMany(operation, targets);
  const [target] = operation.type === "update_animation" ? (targets ?? []) : [];
  if (target?.kind === "effect" && (operation.properties.effect === undefined || operation.properties.effect === target.effect)) {
    const { parameters, ...rest } = operation.properties;
    refuseLooseEffectSettings(operation, rest, target, parameters);
    if (isRecord(parameters)) fixes.push("parameters → to (an effect's settings)");
    if (isRecord(parameters) || isRecord(rest.to))
      operation.properties = { ...rest, to: { ...(isRecord(target.to) ? target.to : {}), ...(isRecord(parameters) ? parameters : {}), ...(isRecord(rest.to) ? rest.to : {}) } };
  }
}
