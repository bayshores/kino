// Turns an agent's operations into engine operations: `op` may stand for `type`, names and
// short codes become real IDs, and a missing sceneId (or the layerId of an animation) is
// filled in from what it points at. Common spellings of colors ("white", "rgba(...)",
// "transparent") and easings ("easeOutBack") become the engine's values, and each change is
// reported in `fixes`. Every problem names the operation's number. Other common first-try
// mistakes (add_text, layer:{...}, "48px", a property preset given values) are fixed or explained
// in common-mistakes.mjs.
import { randomUUID } from "node:crypto";
import { EASINGS, normalizeEasing } from "../../engine/easing.js";
import { PRESETS } from "../../engine/animation.js";
import { OPERATION_TYPES, SERVICE_OPERATION_TYPES } from "../operation-guide.mjs";
import { closest, ReferenceError } from "./refs.mjs";
import { BLOCK_OPERATION_TYPES, blockCreatedIds, blockReferencedIds, isBlockOperation, translateBlock } from "./blocks.mjs";
import { durationFromToken, easingFromToken } from "../../engine/blocks/tokens.js";
import { MOVES } from "../../engine/blocks/moves/index.js";
import { effectDefinition, EFFECTS } from "../../engine/effects/catalog.js";
import { defaultHold, restsAtZero, SHORT_EFFECT } from "../../engine/effects/animation.js";
import { copyName, MAX_COPIES } from "../../engine/duplicate.js";
import { REACH_OPERATIONS } from "./reach-operations.mjs";
import { moveRetry } from "./move-retry.mjs";
import { unknownFieldsNote } from "./unknown-fields.mjs";
import { animationPartners, moveLeftovers } from "../../engine/animationPartners.js";
import { bezierFromCss, fixOperation, gradientFromCss, hexFromHsl, isLayerFieldAlias, LAYER_TYPES as LAYER_TYPE_LIST, reshapeOperation, timeFromText } from "./common-mistakes.mjs";
import { SUBJECT_WAIVERS, VIEWER_WAIVERS, resolveWaiver } from "./translate-waivers.mjs";
import { LAYER_PROPERTIES, LAYER_PROPERTY_NAMES, checkLayerProperties, checkMediaSource, checkSpecialOperation } from "./translate-checks.mjs";

export { LAYER_PROPERTY_NAMES, ReferenceError, SUBJECT_WAIVERS, VIEWER_WAIVERS };

export class OperationError extends Error {
  constructor(index, operation, error) {
    super(error.message);
    this.name = "OperationError";
    this.index = index;
    this.type = operation?.op ?? operation?.type ?? null;
    this.suggestions = error.suggestions ?? [];
    // A refused waiver: its code and the video layers it named (the service offers the fix for them).
    if (error.waive) this.waive = error.waive;
    // A waiver for a shot nobody looked at: the code says to look first.
    if (error.code === "look_first") this.code = "look_first";
    // One op that works instead (null: the op's usual example), sent with the refusal.
    if (error.example !== undefined) this.example = error.example;
    // No example at all: no op would do what was sent (an empty one would change nothing).
    if (error.noExample) this.noExample = true;
    // The layer as the agent named it, for the example.
    const layer = operation?.layer ?? operation?.layerId;
    if (typeof layer === "string") this.layer = layer;
    // A move's refusal shows that move's own example.
    if (this.type === "move" && typeof operation?.name === "string") this.moveName = operation.name;
    // And the retry is the agent's own op with the failing field fixed (or named), not that example.
    if (this.type === "move" && this.example === undefined && !this.noExample && !(error instanceof ReferenceError)) {
      const own = moveRetry(operation, error.message, error.suggestions);
      if (own) this.example = own;
    }
    this.cause = error;
  }
}

// set_font is handled by the agent service (it may download the font first); every other
// type goes to the engine.
// The building-block ops (blocks.mjs), the reach ops (reach-operations.mjs), isolate_voice and
// cut_out (SERVICE_OPERATION_TYPES) are handled there too.
export const AGENT_OPERATION_TYPES = Object.freeze([...new Set([...OPERATION_TYPES, "set_font", ...SERVICE_OPERATION_TYPES, ...BLOCK_OPERATION_TYPES, ...REACH_OPERATIONS])]);

const NO_SCENE = new Set(["rename_project", "update_project", "waive_check", "unwaive_check", "add_scene", "set_cues", "add_sequence"]);
// Fields that name one layer.
const LAYER_FIELDS = ["layerId", "referenceId", "parentId", "maskLayerId", "speechId", "toId", "duckId"];
const LAYER_TYPES = new Set(LAYER_TYPE_LIST);
// Short field names agents often use, and the engine field each stands for. They are the
// documented way to write these fields, so renaming them is not reported.
const FIELD_ALIASES = [["layer", "layerId"], ["scene", "sceneId"], ["layers", "layerIds"], ["parent", "parentId"], ["component", "componentSceneId"]];
const MAKES_ONE = new Set(["add_layer", "add_scene", "insert_component", "add_sequence"]);
// add_layer and update_layer read only these fields (and `animations` on add_layer, which
// becomes add_animation ops). A layer field at the top level, such as add_layer {text}, goes
// into properties and is reported; any other field is refused, so nothing is dropped unseen.
const OPERATION_FIELDS = {
  add_layer: new Set(["type", "sceneId", "layerType", "properties", "animations"]),
  update_layer: new Set(["type", "sceneId", "layerId", "properties"]),
};
// Shorthands checkLayerProperties turns into layer fields, so they may sit at the top level too.
const SHORTHANDS = new Set(["splatter", "generate", "doodle", "poses"]);

// Renames the short field names. Only a rename that is not the documented spelling (add_captions
// "animation" for "appear") is reported in `fixes`.
function applyAliases(operation, fixes) {
  for (const [short, field] of FIELD_ALIASES) {
    if (operation[short] === undefined || operation[field] !== undefined) continue;
    operation[field] = operation[short];
    delete operation[short];
  }
  // place_broll {speech, clips:{"<layer>":"<its words>"}}: the voice, and each clip's layer and words.
  if (operation.type === "place_broll" && operation.clips && typeof operation.clips === "object" && !Array.isArray(operation.clips) && operation.layerIds === undefined) {
    operation.layerIds = Object.keys(operation.clips);
    operation.about = Object.values(operation.clips);
    delete operation.clips;
  }
  // add_captions {speech}: the voice layer whose transcript the captions come from.
  if ((operation.type === "add_captions" || operation.type === "place_broll") && operation.speech !== undefined && operation.speechId === undefined) {
    operation.speechId = operation.speech;
    delete operation.speech;
  }
  // add_captions {song}: the song layer whose sung words are the text (the same field as speech: a sound layer).
  if (operation.type === "add_captions" && operation.song !== undefined && operation.speechId === undefined) {
    operation.speechId = operation.song;
    delete operation.song;
  }
  // keep_line {duck}: the music layer to dip ("none" or false: no dip); {subtitle:false} stays as it is.
  if (operation.type === "keep_line" && operation.duck !== undefined && operation.duckId === undefined) {
    if (operation.duck === "none" || operation.duck === false) operation.duckNone = true;
    else operation.duckId = operation.duck;
    delete operation.duck;
  }
  // sync_clips and match_color {to}: the clip to play in step with, or to match (duck_audio's `to` is a volume).
  if ((operation.type === "sync_clips" || operation.type === "match_color") && operation.to !== undefined && operation.toId === undefined) {
    operation.toId = operation.to;
    delete operation.to;
  }
  // On add_captions, "animation":"fade" (or "cut") means how pages appear.
  if (operation.type === "add_captions" && ["cut", "fade"].includes(operation.animation) && operation.appear === undefined) {
    operation.appear = operation.animation;
    delete operation.animation;
    fixes.push("animation → appear");
  }
  // cut_out {above}: the layer the new layer goes above, a layer reference like any other.
  if (operation.type === "cut_out" && operation.above !== undefined && operation.referenceId === undefined) {
    operation.referenceId = operation.above;
    delete operation.above;
  }
  // cut_out {behind}: the text that goes behind the subject; the cut-out goes above it.
  if (operation.type === "cut_out" && operation.behind !== undefined && operation.referenceId === undefined) {
    operation.referenceId = operation.behind;
    operation.behindText = true;
    delete operation.behind;
  }
  // `animation` names an animation everywhere except add_animation, where it is the animation itself.
  if (typeof operation.animation === "string" && operation.type !== "add_animation" && operation.animationId === undefined) {
    operation.animationId = operation.animation;
    delete operation.animation;
  }
  if (MAKES_ONE.has(operation.type)) {
    for (const key of ["name", ...(operation.type === "add_scene" ? ["width", "height", "duration", "background"] : [])]) {
      if (operation[key] === undefined || operation.properties?.[key] !== undefined) continue;
      operation.properties = { ...(operation.properties ?? {}), [key]: operation[key] };
      delete operation[key];
    }
  }
}

function liftLayerFields(operation, fixes) {
  const own = OPERATION_FIELDS[operation.type];
  if (!own) return;
  const loose = Object.keys(operation).filter((key) => !own.has(key));
  if (!loose.length) return;
  if (operation.type === "update_layer" && loose.includes("animations"))
    throw new Error("update_layer has no animations field: add animations with add_animation ops (properties.animations replaces the whole list).");
  // Another name for a layer field (color, colour, font) goes into properties too, where it
  // becomes the field (color → fill) as it does inside properties, or is refused there when the
  // layer does not use that field (align on a rectangle: align_layers lines layers up).
  const unknown = loose.filter((key) => !LAYER_PROPERTIES.has(key) && !isLayerFieldAlias(key) && !SHORTHANDS.has(key));
  if (unknown.length) {
    const suggestions = closest(unknown[0], [...own, ...LAYER_PROPERTY_NAMES].filter((key) => key !== "type"));
    // A layer has no times of its own: they are animations (a start and duration on the layer was the common slip).
    const timed = operation.type === "add_layer" && unknown.some((key) => ["start", "duration", "end", "delay", "from", "to"].includes(key))
      ? ' A layer has no start or duration: its times are animations. The retry keeps yours as {preset:"show", start} and {preset:"hide", start:<start + duration>} (a cut in and out); an entrance such as {preset:"fade", start:2, duration:0.5} can take the show\'s place.' : "";
    throw Object.assign(new Error(`${unknown.map((key) => `"${key}"`).join(", ")} ${unknown.length === 1 ? "is not a field" : "are not fields"} of ${operation.type} or of a layer.${suggestions.length ? ` Did you mean ${suggestions.join(", ")}?` : ""}${timed}`), { suggestions });
  }
  const properties = { ...(operation.properties ?? {}) };
  for (const key of loose) {
    // The same value in both places (name at the top level and in properties) is one field.
    if (properties[key] !== undefined && JSON.stringify(properties[key]) === JSON.stringify(operation[key])) {
      delete operation[key];
      continue;
    }
    if (properties[key] !== undefined) throw new Error(`${key} is given twice: at the top level and in properties. Keep the one in properties.`);
    properties[key] = operation[key];
    delete operation[key];
    fixes.push(`${key} → properties.${key}`);
  }
  operation.properties = properties;
}

// ---- colors and easings -------------------------------------------------------------------
const NAMED_COLORS = {
  transparent: "#00000000", none: "#00000000", white: "#ffffff", black: "#000000", red: "#ff0000", green: "#008000",
  lime: "#00ff00", blue: "#0000ff", yellow: "#ffff00", orange: "#ffa500", purple: "#800080", pink: "#ffc0cb",
  gray: "#808080", grey: "#808080", silver: "#c0c0c0", cyan: "#00ffff", magenta: "#ff00ff", navy: "#000080", teal: "#008080",
};
// Fields that hold a color or paint: fill, stroke, background, color, shadowColor, …
const COLOR_KEY = /^(?:fill|stroke|background|color)$|Color$/;
const HEX = /^#(?:[\da-f]{3}|[\da-f]{4}|[\da-f]{6}|[\da-f]{8})$/i;
const byte = (value) => Math.round(Math.min(255, Math.max(0, value))).toString(16).padStart(2, "0");

/** The hex color for a color word, rgb()/rgba(), hsl()/hsla() or a hex without "#"; null if none applies. */
export function colorFromText(text) {
  const value = text.trim().toLowerCase();
  if (HEX.test(value)) return null;
  if (NAMED_COLORS[value]) return NAMED_COLORS[value];
  if (/^(?:[\da-f]{6}|[\da-f]{8})$/.test(value)) return `#${value}`;
  if (value.startsWith("hsl")) return hexFromHsl(value);
  const rgb = /^rgba?\(\s*([\d.]+%?)\s*[,\s]\s*([\d.]+%?)\s*[,\s]\s*([\d.]+%?)\s*(?:[,/]\s*([\d.]+%?)\s*)?\)$/.exec(value);
  if (!rgb) return null;
  const channel = (part) => (part.endsWith("%") ? parseFloat(part) * 2.55 : parseFloat(part));
  const alpha = rgb[4] === undefined ? 1 : rgb[4].endsWith("%") ? parseFloat(rgb[4]) / 100 : parseFloat(rgb[4]);
  return `#${byte(channel(rgb[1]))}${byte(channel(rgb[2]))}${byte(channel(rgb[3]))}${alpha >= 1 ? "" : byte(alpha * 255)}`;
}

const EASING_NAMES = EASINGS.map((easing) => easing.id).filter((id) => id !== "custom");

/** kino's easing for a name from CSS or animation libraries ("easeOutBack" -> overshoot). */
export function easingFromText(text) {
  try { normalizeEasing(text); return null; } catch { /* not one of kino's names */ }
  const token = text.toLowerCase().replace(/[^a-z0-9]/g, "");
  if (/back|overshoot/.test(token)) return "overshoot";
  if (/elastic|spring|wobble/.test(token)) return "elastic";
  if (/bounce/.test(token)) return "bounce";
  if (/inout|^ease$|^standard$|^sine$|^cubic$/.test(token)) return "smooth";
  if (/^(?:ease)?out|out$|decel/.test(token)) return "ease-out";
  if (/^(?:ease)?in|in$|accel/.test(token)) return "ease-in";
  if (/^linear/.test(token)) return "linear";
  throw new Error(`Unknown easing "${text}". Easings: ${EASING_NAMES.join(", ")}, or a cubic bezier [x1, y1, x2, y2].`);
}

// "steps-4", "steps(4)" or "steps 4": the steps easing with that count (its intensity).
const STEPS_TEXT = /^\s*steps?\s*[-(:\s]\s*(\d+)\s*\)?\s*$/i;
const STEPS_HOW = '"steps-4" (4 held poses, 1 to 100), or easing "steps" with intensity 4';
// A bare "steps" (easing, or a key's ease) needs a count: without an intensity in the op or on
// the saved animation it would hold 50 poses. Checked once references are IDs.
const BARE_STEPS = /^\s*(?:steps|stepped)\s*$/i;
// "field:option" for every effect parameter that is a list of choices: kept as written.
const EFFECT_CHOICES = new Set(EFFECTS.flatMap((effect) => Object.entries(effect.parameters)
  .filter(([, field]) => field.type === "enum").flatMap(([name, field]) => field.options.map(([option]) => `${name}:${option}`))));

// The steps shorthand on an object that holds easing (an animation, its properties or an op).
function stepsEasing(value, result) {
  const steps = typeof value.easing === "string" ? STEPS_TEXT.exec(value.easing) : null;
  if (steps) {
    const count = Number(steps[1]);
    if (count < 1 || count > 100) throw new Error(`easing "${value.easing}": steps take a count from 1 to 100, such as ${STEPS_HOW}.`);
    if (value.intensity !== undefined && value.intensity !== count) throw new Error(`easing "${value.easing}" and intensity ${value.intensity} disagree: the intensity is the step count. Send one.`);
    result.easing = "steps";
    result.intensity = count;
  }
  // A key's ease has no intensity of its own: the animation's intensity counts its steps.
  if (typeof value.ease === "string" && STEPS_TEXT.test(value.ease) && value.t !== undefined)
    throw new Error(`a key's ease "${value.ease}": write ease "steps" and give the animation intensity ${STEPS_TEXT.exec(value.ease)[1]} (the step count).`);
}

function checkStepsCount(operation, type, document) {
  const savedAnimation = (id) => {
    for (const scene of document?.scenes ?? []) for (const layer of scene.layers ?? []) {
      const stack = [...(layer.animations ?? [])];
      while (stack.length) {
        const entry = stack.pop();
        if (entry?.id === id) return entry;
        if (Array.isArray(entry?.animations)) stack.push(...entry.animations);
      }
    }
    return null;
  };
  const check = (fields, saved) => {
    if (!fields || typeof fields !== "object" || !["easing", "keys", "intensity"].some((key) => fields[key] !== undefined)) return;
    const pick = (key) => (fields[key] !== undefined ? fields[key] : saved?.[key]);
    const keys = Array.isArray(pick("keys")) ? pick("keys") : [];
    const bare = [pick("easing"), ...keys.map((key) => key?.ease)].find((easing) => typeof easing === "string" && BARE_STEPS.test(easing));
    if (bare === undefined || pick("intensity") != null) return;
    if (bare === pick("easing")) throw new Error(`easing "${bare}" needs its count: ${STEPS_HOW}.`);
    throw new Error(`a key's ease "${bare}" counts by the animation's intensity: give intensity 4 for 4 held poses (1 to 100).`);
  };
  if (type === "add_animation") {
    const animation = operation.animation && typeof operation.animation === "object" ? operation.animation : {};
    check({ easing: animation.easing ?? operation.easing, intensity: animation.intensity ?? operation.intensity, keys: animation.keys ?? operation.keys }, null);
  } else if (type === "update_animation") check(operation.properties, savedAnimation(operation.animationId));
  else if (type === "update_animations" && Array.isArray(operation.animationIds))
    for (const id of operation.animationIds) check(operation.properties, savedAnimation(typeof id === "string" ? id : id?.animationId));
}

// Fixes color and easing spellings anywhere in an operation (properties, from/to, keyframes).
function normalizeValues(value, fixes, depth = 0, parentKey = null) {
  if (!value || typeof value !== "object" || depth > 8) return value;
  if (Array.isArray(value)) return value.map((entry) => normalizeValues(entry, fixes, depth + 1));
  const result = {};
  for (const [key, entry] of Object.entries(value)) {
    if (key === "easing" && typeof entry === "string" && STEPS_TEXT.test(entry)) {
      result[key] = entry;
    } else if (parentKey === "parameters" && EFFECT_CHOICES.has(`${key}:${entry}`)) {
      // An effect's own choice that reads like a color word (edge-lines background "transparent").
      result[key] = entry;
    } else if (typeof entry === "string" && COLOR_KEY.test(key) && /gradient\(/i.test(entry)) {
      // CSS "linear-gradient(90deg, #f00, #00f)" → kino's gradient paint.
      const gradient = gradientFromCss(entry, colorFromText, key);
      if (gradient) fixes.push(`${key} CSS gradient → {type:"${gradient.type}"${gradient.angle !== undefined ? `, angle:${gradient.angle}` : ""}, ${gradient.stops.length} stops}`);
      result[key] = gradient ?? entry;
    } else if (typeof entry === "string" && COLOR_KEY.test(key)) {
      const color = colorFromText(entry);
      if (color) fixes.push(`${key} "${entry}" → ${color}`);
      result[key] = color ?? entry;
    } else if (key === "easing" && typeof entry === "string" && bezierFromCss(entry)) {
      const easing = bezierFromCss(entry);
      fixes.push(`easing "${entry}" → [${easing.join(", ")}]`);
      result[key] = easing;
    } else if ((key === "duration" || key === "start") && timeFromText(entry) !== null) {
      // "2s" and "500ms" are seconds.
      const seconds = timeFromText(entry);
      fixes.push(`${key} "${entry}" → ${seconds}`);
      result[key] = seconds;
    } else if (key === "easing" && easingFromToken(entry)) {
      // A motion token: "enter", "exit:0.8" or {token, intensity}. Tokens are documented
      // names, not mistakes, so they are not listed in fixed.
      result[key] = easingFromToken(entry);
    } else if (key === "duration" && durationFromToken(entry) !== null) {
      result[key] = durationFromToken(entry);
    } else if (typeof entry === "string" && key === "easing") {
      const easing = easingFromText(entry);
      if (easing) fixes.push(`easing "${entry}" → ${easing}`);
      result[key] = easing ?? entry;
    } else result[key] = normalizeValues(entry, fixes, depth + 1, key);
  }
  stepsEasing(value, result);
  return result;
}

// song_move splits a song into <song>-part-<n> pieces and adds song-<stutter|reverse|tapestop|echo>-<n>
// layers (engine/songMoves.js); their numbers are known only when the move runs, so any number is
// taken as an audio layer of the scene and checked then (the resolver's layer prefixes).
function declareSongPieces(operation, resolver) {
  const songs = typeof operation.layerId === "string" ? [operation.layerId]
    : resolver.objects.layers.filter((entry) => entry.layer.type === "audio" && entry.scene.id === operation.sceneId).map((entry) => entry.id);
  const extra = { sceneId: operation.sceneId ?? null, type: "audio" };
  for (const song of songs) resolver.declarePrefix(`${String(song).replace(/-part-\d+$/, "")}-part-`, extra);
  for (const kind of ["stutter", "reverse", "tapestop", "echo"]) resolver.declarePrefix(`song-${kind}-`, extra);
}

// A Resize that closes a box past nothing (a mask box sliding fully off-frame) asks for a negative
// width or height: it is set to 0 and the receipt says so. Any other out-of-range value is still
// refused by the engine. Works on the copy normalizeValues made, in from, to and each key's value.
function clampNegativeBox(operation, notes) {
  if (!["add_animation", "update_animation", "update_animations"].includes(operation.type)) return;
  const clamped = new Set();
  const clamp = (values) => {
    if (!values || typeof values !== "object") return;
    for (const key of ["width", "height"]) if (typeof values[key] === "number" && values[key] < 0) { values[key] = 0; clamped.add(key); }
  };
  for (const holder of [operation, operation.animation, operation.properties]) {
    if (!holder || typeof holder !== "object") continue;
    clamp(holder.from);
    clamp(holder.to);
    for (const entry of Array.isArray(holder.keys) ? holder.keys : []) clamp(entry?.value);
  }
  if (clamped.size) notes.push(`${operation.type}: negative ${[...clamped].join(" and ")} set to 0 (the box closes fully; a box cannot be smaller than nothing)`);
}

// ---- IDs ------------------------------------------------------------------------------------
function idFromName(name, kind, resolver) {
  // Accents are dropped ("Ünïcode" → unicode) rather than turned into dashes.
  const base = name.toLowerCase().normalize("NFKD").replace(/[\u0300-\u036f]/g, "").replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 48);
  if (!base) return null;
  for (let number = 1; number < 100; number += 1) {
    const id = number === 1 ? base : `${base}-${number}`;
    if (resolver.exists("scene", id) || resolver.exists("layer", id) || resolver.exists("animation", id)) continue;
    // A name already in use gets the next free number ("r80" → r80-2). The receipt lists each
    // one in `renamed`, so the agent never has to look for it among the created names.
    if (number > 1) (resolver.renamed ??= []).push({ name, id });
    return id;
  }
  return null;
}

// The copies duplicate_layers and split_layer make get their ID and name here, named as
// duplicate.js and splitLayer.js name them ("<name> copy"; "<name> 2" with count or a split),
// so later operations of the same edit can use them. A split piece's number follows the clip's
// when the clip is itself a piece ("app 2" splits into "app 3" while a layer "app" exists; "shot 1"
// alone splits into "shot 1 2"). Stored as operation.copies: one {original ID: {id, name}} per copy.
function copyNames(operation, type, resolver) {
  const originals = type === "split_layer" ? [operation.layerId] : operation.layerIds;
  if (!Array.isArray(originals) || !originals.every((id) => typeof id === "string")) return;
  const counted = type === "duplicate_layers" && (operation.count !== undefined || operation.at !== undefined);
  // With at and no count, there is one copy per time (one time alone is one copy).
  const wanted = operation.count ?? (Array.isArray(operation.at) ? operation.at.length : 1);
  const count = counted && Number.isInteger(wanted) && wanted >= 1 && wanted <= MAX_COPIES ? wanted : 1;
  const copies = Array.from({ length: count }, () => ({}));
  for (const original of originals) {
    const name = String(resolver.nameOf("layer", original) ?? "");
    const stripped = name.replace(/ \d+$/, "");
    const piece = type === "split_layer" && stripped !== name && resolver.nameTaken("layer", stripped);
    const base = (piece ? stripped : name).slice(0, 240);
    for (const copy of copies) {
      let name = copyName(base);
      if (counted || type === "split_layer") {
        let number = 2;
        while (resolver.nameTaken("layer", `${base} ${number}`)) number += 1;
        name = `${base} ${number}`;
      }
      const id = idFromName(name, "layer", resolver) || randomUUID();
      resolver.declare("layer", id, { sceneId: operation.sceneId, name, type: resolver.layerTypeOf(original) });
      copy[original] = { id, name };
    }
  }
  operation.copies = copies;
}

// A refused add_layer as a plain layer of the same type, ID and name (and text), or null. It
// stands in for the refused layer so the operations that use it are still tried, and their own
// problems are listed in the same refusal. Nothing is saved either way.
export function plainLayer(operation) {
  if (operation?.type !== "add_layer" || !LAYER_TYPES.has(operation.layerType) || typeof operation.sceneId !== "string") return null;
  const { id, name, text } = operation.properties ?? {};
  if (typeof id !== "string" || !id) return null;
  return { type: "add_layer", layerType: operation.layerType, sceneId: operation.sceneId,
    properties: { id, ...(typeof name === "string" ? { name } : {}), ...(operation.layerType === "text" && typeof text === "string" ? { text } : {}) } };
}

function standInLayer(operation, resolver, document) {
  if (operation?.type !== "add_layer") return null;
  let sceneId;
  try {
    sceneId = typeof operation.sceneId === "string" ? resolver.resolve(operation.sceneId, "scene")
      : operation.sceneId === undefined && document.scenes.length === 1 ? document.scenes[0].id : null;
  } catch { return null; }
  return plainLayer({ ...operation, sceneId });
}

// The IDs an operation creates (so later operations may use them, and so operations that use
// them can be skipped when it fails).
export function createdIds(operation) {
  const type = operation?.type;
  const ids = [];
  if (MAKES_ONE.has(type)) ids.push(operation.properties?.id);
  if (type === "add_animation") ids.push(operation.id ?? operation.animation?.id);
  if (type === "group_layers" || type === "create_mask" || type === "trace_image") ids.push(operation.groupId);
  if (type === "create_component_from_layers") ids.push(operation.componentSceneId, operation.instanceId);
  if (type === "isolate_voice") ids.push(operation.backgroundId);
  if (type === "cut_out") ids.push(operation.cutoutId);
  for (const copy of Array.isArray(operation.copies) ? operation.copies : []) ids.push(...Object.values(copy ?? {}).map((chosen) => chosen?.id));
  ids.push(...blockCreatedIds(operation));
  return ids.filter((id) => typeof id === "string" && id);
}

// The IDs an (already translated) operation refers to.
export function referencedIds(operation) {
  const ids = [operation.sceneId, operation.animationId, operation.properties?.parentId, ...LAYER_FIELDS.map((field) => operation[field])];
  if (operation.type !== "create_component_from_layers") ids.push(operation.componentSceneId);
  if (operation.type === "add_sequence" && Array.isArray(operation.scenes)) ids.push(...operation.scenes);
  if (operation.type === "duck_audio" && Array.isArray(operation.under)) ids.push(...operation.under);
  for (const list of [operation.layerIds, operation.animationIds, operation.items])
    for (const entry of Array.isArray(list) ? list : []) ids.push(...(typeof entry === "string" ? [entry] : [entry?.layerId, entry?.animationId]));
  ids.push(...blockReferencedIds(operation));
  return ids.filter((id) => typeof id === "string" && id);
}

function translateOne(raw, resolver, document) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw new Error("Each operation must be an object.");
  if (isBlockOperation(raw.op ?? raw.type)) return translateBlock(raw, resolver, document);
  let operation = { ...raw };
  if (operation.op !== undefined) {
    // {op:"add_layer", type:"text"}: here `type` is the layer type.
    if (operation.op === "add_layer" && LAYER_TYPES.has(operation.type) && operation.layerType === undefined) {
      operation.layerType = operation.type;
      resolver.fixes.push("type → layerType");
    } else if (operation.type !== undefined && operation.type !== operation.op) throw new Error("Give op or type, not both.");
    operation.type = operation.op;
    delete operation.op;
  }
  if (!AGENT_OPERATION_TYPES.includes(operation.type)) {
    const suggestions = closest(String(operation.type ?? ""), AGENT_OPERATION_TYPES);
    throw Object.assign(new Error(`Unknown operation "${operation.type}". Did you mean ${suggestions.join(", ")}?`), { suggestions });
  }
  const type = operation.type;
  applyAliases(operation, resolver.fixes);
  // A caller-chosen ID may come at the top level too.
  if (MAKES_ONE.has(type) && operation.id !== undefined) {
    operation.properties = { ...(operation.properties ?? {}), id: operation.id };
    delete operation.id;
  }
  // A new layer or scene with a name but no ID gets an ID made from the name ("Hero title" →
  // hero-title), so later operations can use the name. One without a name gets a random ID,
  // which is never shown: its code (L12, s3) is, and the code works in later operations of
  // the same edit too.
  if (MAKES_ONE.has(type) && operation.properties?.id === undefined) {
    const name = operation.properties?.name;
    const id = (typeof name === "string" && idFromName(name, type === "add_scene" ? "scene" : "layer", resolver)) || randomUUID();
    operation.properties = { ...(operation.properties ?? {}), id };
  }
  // A group's name becomes its ID the same way, so later operations can use it.
  // trace_image makes a group too, named "trace" when no name is given.
  if (type === "trace_image" && operation.name === undefined) operation.name = operation.lines === true ? "lines" : "trace";
  if ((type === "group_layers" || type === "create_mask" || type === "trace_image") && operation.groupId === undefined && typeof operation.name === "string") {
    const id = idFromName(operation.name, "layer", resolver);
    if (id) operation.groupId = id;
  }

  let failure = null;
  let paired = [];
  try {
    fixOperation(operation, resolver.fixes, { resolver, layerRef: raw.layer ?? raw.layerId ?? raw.target });
    nameAnimation(operation, resolver);
    liftLayerFields(operation, resolver.fixes);
    checkLayerProperties(operation, resolver.fixes, resolver, document);
    checkMediaSource(operation, resolver, document);
    operation = normalizeValues(operation, resolver.fixes);
    clampNegativeBox(operation, resolver.notes);
    resolveReferences(operation, type, resolver, document);
    if (type === "delete_animation") {
      paired = pairedNote(operation, resolver);
      deletedCodeNote(raw, operation, resolver);
    }
    if (type === "delete_layer") moveLeftNote(operation, resolver);
    checkStepsCount(operation, type, document);
    if (type === "add_animation") effectEndDefault(operation, resolver);
    checkSpecialOperation(operation, { resolver, document, idFromName });
    if (type === "duplicate_layers" || type === "split_layer") copyNames(operation, type, resolver);
    // A field the op does not have would be ignored: the receipt says so (unknown-fields.mjs).
    const unknownNote = unknownFieldsNote(raw, operation);
    if (unknownNote) resolver.notes.push(unknownNote);
    // A new name given in this edit names the object for the operations after it.
    if ((type === "update_scene" || type === "update_layer") && typeof operation.properties?.name === "string")
      resolver.rename(type === "update_scene" ? "scene" : "layer", type === "update_scene" ? operation.sceneId : operation.layerId, operation.properties.name);
    return operation;
  } catch (error) {
    failure = error;
    throw error;
  } finally {
    // Declared even when this operation has a problem, so the operations after it are not
    // refused for using what it would have made.
    const sceneId = resolver.exists("scene", operation.sceneId) ? operation.sceneId : null;
    const name = operation.properties?.name;
    if (type === "add_scene" || type === "add_sequence") resolver.declare("scene", operation.properties?.id, { name });
    // With the layer's type, so a later operation's type check sees it (layerContext).
    if (type === "add_layer") resolver.declare("layer", operation.properties?.id, { sceneId, name, type: operation.layerType, parentId: operation.properties?.parentId });
    if (type === "insert_component") resolver.declare("layer", operation.properties?.id, { sceneId, name, type: "component" });
    // With an ID, its kind and its name, so "title.in" names it in a later operation of this edit.
    if (type === "add_animation") {
      if (!failure && operation.id === undefined && operation.animation?.id === undefined) operation.id = randomUUID();
      resolver.declare("animation", operation.id ?? operation.animation?.id, { sceneId, layerId: operation.layerId, kind: animationKind(operation), animationName: operation.animation?.name ?? operation.name });
    }
    if (type === "group_layers" || type === "create_mask" || type === "trace_image") resolver.declare("layer", operation.groupId, { sceneId, name: operation.name, type: type === "trace_image" && operation.lines === true ? "path" : "group" });
    if (type === "isolate_voice") resolver.declare("layer", operation.backgroundId, { sceneId, name: operation.backgroundName, type: "audio" });
    // A cut-out is a copy of its layer.
    if (type === "cut_out") resolver.declare("layer", operation.cutoutId, { sceneId, name: operation.cutoutName, type: typeof operation.layerId === "string" ? resolver.layerTypeOf(operation.layerId) : null });
    if (type === "create_component_from_layers") {
      resolver.declare("scene", operation.componentSceneId);
      resolver.declare("layer", operation.instanceId, { sceneId, type: "component" });
    }
    // The pieces and move layers a song_move makes (song-part-2, song-stutter-1): a later op of this edit may name them.
    if (!failure && type === "song_move") declareSongPieces(operation, resolver);
    // What a delete removes is free again for the operations after it (same name, no "-2").
    if (!failure && type === "delete_layer") resolver.forget("layer", operation.layerId);
    if (!failure && type === "delete_animation") {
      resolver.forget("animation", operation.animationId);
      if (operation.pair === true) for (const partner of paired) resolver.forget("animation", partner.id);
    }
    if (failure) {
      failure.createdIds = createdIds(operation);
      failure.standIn = standInLayer(operation, resolver, document);
    }
  }
}

// delete_animation of one animation a move made with others on the same layer (animationPartners.js):
// the receipt names the partners it leaves behind, or the ones pair:true took with it. Returns the partners.
function pairedNote(operation, resolver) {
  const entry = resolver.objects.animations.find((item) => item.id === operation.animationId);
  if (!entry?.layer || entry.parents.length) return [];
  const partners = animationPartners(entry.layer, entry.animation, entry.scene?.moves);
  if (!partners.length) return [];
  const label = (animation) => `${resolver.codeOf(animation.id) ?? animation.id} (${animation.name ?? animation.kind})`;
  const layer = entry.layer.name || entry.layer.id;
  const list = partners.map(label).join(", ");
  resolver.notes.push(operation.pair === true
    ? `delete_animation ${operation.animationId}: pair:true also took ${list}, made by the same move on ${layer}`
    : `delete_animation ${operation.animationId}: ${list}, made by the same move, ${partners.length === 1 ? "stays" : "stay"} on ${layer}; {op:"delete_animation", animation:"${operation.animationId}", pair:true} takes ${partners.length === 1 ? "it" : "them"} too`);
  return partners;
}

// delete_animation by a code (A83): the receipt names what that code was, so a wrong code is seen
// at once (the animation, its kind and its layer), before the next edit leans on the deletion.
function deletedCodeNote(raw, operation, resolver) {
  const given = raw.animation ?? raw.animationId;
  if (typeof given !== "string" || !/^A\d+$/i.test(given)) return;
  const entry = resolver.objects.animations.find((item) => item.id === operation.animationId);
  if (!entry?.animation) return;
  const label = entry.animation.name ?? entry.animation.kind ?? "animation";
  resolver.notes.push(`delete_animation ${given.toUpperCase()}: took ${label} (${entry.animation.kind}) at ${entry.animation.start ?? 0} s on ${entry.layer?.name || entry.layer?.id || "its layer"}`);
}

// delete_layer of a move's own layer (a flash's plate) whose move made nothing else left in the
// scene: the animations it put on your layers stay (run a: the fade in on the next shot showed the
// background for 3 frames). The receipt names them and the move call that takes them.
function moveLeftNote(operation, resolver) {
  const entry = resolver.objects.layers.find((item) => item.id === operation.layerId);
  const scene = entry?.scene;
  if (!scene) return;
  const gone = new Set([operation.layerId]);
  for (let grew = true; grew;) {
    grew = false;
    for (const layer of scene.layers ?? []) if (gone.has(layer.parentId) && !gone.has(layer.id)) { gone.add(layer.id); grew = true; }
  }
  for (const { move, left } of moveLeftovers(scene, gone)) {
    const list = left.slice(0, 4).map(({ layer, animation }) => `${resolver.codeOf(animation.id) ?? animation.id} on ${layer.name || layer.id}`).join(", ");
    resolver.notes.push(`delete_layer ${operation.layerId}: move ${move.id} made ${left.length} ${left.length === 1 ? "animation" : "animations"} on your layers that ${left.length === 1 ? "stays" : "stay"} (${list}${left.length > 4 ? `, +${left.length - 4}` : ""}); {op:"move", name:"${move.name}", id:"${move.id}", remove:true} takes them`);
  }
}

// add_animation {effect} of a value effect that rests at zero (a blur, a bulge): a window under
// SHORT_EFFECT goes back to rest at its end unless hold:true (GAPS 5: 1-2 frame smears stayed on
// for five whole shots). The receipt says which it does, so the frames after it hold no surprise.
function effectEndDefault(operation, resolver) {
  if (typeof operation.effect !== "string" || operation.animation !== undefined) return;
  let effect;
  try { effect = effectDefinition(operation.effect); } catch { return; }
  if (!restsAtZero(effect.key) || operation.peak != null || operation.return != null) return;
  const duration = typeof operation.duration === "number" ? operation.duration : effect.duration;
  const start = typeof operation.start === "number" ? operation.start : 0;
  if (operation.hold === undefined) {
    const hold = defaultHold(effect.key, duration, { to: operation.parameters });
    if (hold !== undefined) operation.hold = hold;
  }
  // Only a short change of strength is named (a short step that places the effect says nothing).
  if (operation.hold === undefined && duration < SHORT_EFFECT) return;
  const end = Math.round((start + duration) * 1000) / 1000;
  resolver.notes?.push(operation.hold === false ? `${effect.key} returns to 0 at ${end} s (hold:true keeps it)` : `${effect.key} holds its end value after ${end} s (hold:false returns it to 0)`);
}

// add_animation {name}: the animation's name, and (when no id is given) its ID made from the
// name, so later operations can use it.
function nameAnimation(operation, resolver) {
  if (operation.type !== "add_animation" || typeof operation.name !== "string") return;
  const { name } = operation;
  // With no animation object the engine sets the name (preset and effect forms), so keep it.
  if (operation.animation && typeof operation.animation === "object") {
    delete operation.name;
    operation.animation = { ...operation.animation, name: operation.animation.name ?? name };
  }
  if (operation.id === undefined && operation.animation?.id === undefined) {
    const id = idFromName(name, "animation", resolver);
    if (id) {
      operation.id = id;
      resolver.fixes.push(`name → id "${id}"`);
    }
  }
}

function resolveReferences(operation, type, resolver, document) {
  const resolve = (value, kind, hint) => resolver.resolve(value, kind, hint);
  let sceneHint = null;
  const noteScene = (kind, id) => { sceneHint ??= resolver.sceneOf(kind, id); };

  if (type !== "create_component_from_layers" && typeof operation.componentSceneId === "string")
    operation.componentSceneId = resolve(operation.componentSceneId, "scene");
  for (const field of LAYER_FIELDS) {
    if (typeof operation[field] === "string") {
      operation[field] = resolve(operation[field], "layer");
      noteScene("layer", operation[field]);
    }
  }
  if (Array.isArray(operation.replaceLayers)) operation.replaceLayers = operation.replaceLayers.map((id) => resolve(id, "layer"));
  if (Array.isArray(operation.layerIds) && type !== "copy_layers") {
    operation.layerIds = operation.layerIds.map((id) => resolve(id, "layer"));
    if (operation.layerIds[0]) noteScene("layer", operation.layerIds[0]);
  }
  if (operation.properties && typeof operation.properties.parentId === "string")
    operation.properties = { ...operation.properties, parentId: resolve(operation.properties.parentId, "layer") };
  if (typeof operation.animationId === "string") {
    operation.animationId = resolve(operation.animationId, "animation", { layerId: operation.layerId });
    noteScene("animation", operation.animationId);
    if (operation.layerId === undefined && ["update_animation", "delete_animation"].includes(type)) {
      const layerId = resolver.layerOfAnimation(operation.animationId);
      if (layerId) operation.layerId = layerId;
    }
  }
  const animationEntry = (entry, { layers = false } = {}) => {
    if (typeof entry === "string") {
      // In a stagger, a bare name may also be a layer: all of that layer's animations.
      if (layers && !/\./.test(entry)) {
        try { resolve(entry, "animation"); } catch (error) {
          let layerId;
          try { layerId = resolve(entry, "layer"); } catch { throw error; }
          noteScene("layer", layerId);
          return { layerId };
        }
      }
      const id = resolve(entry, "animation");
      noteScene("animation", id);
      return id;
    }
    if (entry && typeof entry === "object") {
      const next = { ...entry };
      if (typeof next.layerId === "string") { next.layerId = resolve(next.layerId, "layer"); noteScene("layer", next.layerId); }
      if (typeof next.animationId === "string") { next.animationId = resolve(next.animationId, "animation"); noteScene("animation", next.animationId); }
      return next;
    }
    return entry;
  };
  if (Array.isArray(operation.animationIds)) operation.animationIds = operation.animationIds.map(animationEntry);
  if (type === "stagger_animations" && Array.isArray(operation.items)) operation.items = operation.items.map((entry) => animationEntry(entry, { layers: true }));

  resolveWaiver(operation, type, resolver, document);

  // A sequence lists its scenes by name or code.
  if (type === "add_sequence" && Array.isArray(operation.scenes))
    operation.scenes = operation.scenes.map((id) => (typeof id === "string" ? resolve(id, "scene") : id));
  // duck_audio lists the layers it ducks under by name or code; one name alone is a list of one.
  if (type === "duck_audio" && typeof operation.under === "string") operation.under = [operation.under];
  if (type === "duck_audio" && Array.isArray(operation.under))
    operation.under = operation.under.map((id) => (typeof id === "string" ? resolve(id, "layer") : id));
  if (!NO_SCENE.has(type)) {
    if (typeof operation.sceneId === "string") operation.sceneId = resolve(operation.sceneId, "scene");
    else if (operation.sceneId === undefined) {
      if (sceneHint) operation.sceneId = sceneHint;
      else if (document.scenes.length === 1) operation.sceneId = document.scenes[0].id;
      else if (OPERATION_TYPES.includes(type) && document.scenes.length > 1) {
        // The engine needs the scene, and more than one could be meant.
        const shown = document.scenes.slice(0, 4).map((scene) => {
          const code = resolver.codeOf(scene.id);
          return `${code ?? scene.id}${scene.name ? ` "${scene.name}"` : ""}`;
        });
        const first = resolver.codeOf(document.scenes[0].id) ?? document.scenes[0].id;
        throw Object.assign(new Error(`${type} needs scene: this project has ${document.scenes.length} scenes (${shown.join(", ")}${document.scenes.length > 4 ? ", …" : ""}).`),
          { example: { op: type, scene: first, ...(type === "add_layer" ? { layerType: "rectangle", name: "card" } : type === "update_scene" ? { properties: { duration: 6 } } : {}) }, suggestions: document.scenes.slice(0, 3).map((scene) => resolver.codeOf(scene.id) ?? scene.id) });
      }
    }
  }
}

// A move field with `cutout: {of, auto}` (backdrop-flash subject, masked-type subject) takes the
// subject cut-out of a clip or picture. Given a plain video or image layer, or left out when auto,
// the edit makes that cut-out right before the move (a cut_out op, so it shares the edit's wait
// and the kept result), or reuses one: a subject cut-out of the same layer made earlier in this
// edit or already in the project. The move's receipt names the layer it made (cutoutMade).
function moveCutouts(operation, resolver, document, cutouts) {
  const definition = operation?.type === "move" && operation.remove === undefined ? MOVES[operation.name] : null;
  if (!definition) return [];
  const key = (name) => (name === "layer" ? "layerId" : name === "layers" ? "layerIds" : name);
  const layers = document.scenes.flatMap((scene) => scene.layers);
  const made = [];
  for (const [name, field] of Object.entries(definition.fields)) {
    if (!field.cutout) continue;
    const source = operation[key(name)] ?? (field.cutout.auto ? operation[key(field.cutout.of)] : undefined);
    if (typeof source !== "string" || !["video", "image"].includes(resolver.layerTypeOf(source))) continue;
    const own = layers.find((layer) => layer.id === source);
    if (own?.cutoutOf || cutouts.some((cut) => cut.cutoutId === source)) { operation[key(name)] = source; continue; }
    // A cut-out another move made for itself (shown only in its own frames) is not reused by a different move.
    const fits = (madeFor) => madeFor === undefined || madeFor === operation.name;
    const subjectOf = (layer) => layer.cutoutOf === source && !layer.isMask && fits(layer.cutoutFor) && (layer.cutoutOutput ?? (/(?:silhouette|matte)/i.test(layer.name ?? "") ? "other" : "subject")) === "subject";
    const reused = cutouts.find((cut) => cut.layerId === source && (cut.output ?? "subject") === "subject" && fits(cut.forMove))?.cutoutId ?? layers.find(subjectOf)?.id;
    if (reused) { operation[key(name)] = reused; continue; }
    const cut = translateOne({ type: "cut_out", layerId: source, ...(operation.sceneId ? { sceneId: operation.sceneId } : {}) }, resolver, document);
    // cutout.own (backdrop-flash): the cut-out is the move's own, shown only in its frames, so the
    // copy leaves out the clip's glow, which the clip under it already draws (cutout-operation.mjs).
    if (field.cutout.own) cut.forMove = operation.name;
    // Left out (not asked for by name): without a cut-out engine or a subject, the move goes on without it.
    if (operation[key(name)] === undefined) cut.optional = true;
    cutouts.push(cut);
    made.push(cut);
    operation[key(name)] = cut.cutoutId;
    operation.cutoutMade = [...(operation.cutoutMade ?? []), { id: cut.cutoutId, text: `${cut.cutoutName} (cut_out of ${resolver.nameOf("layer", source) ?? source})` }];
  }
  return made;
}

function checkCount(operations) {
  if (!Array.isArray(operations) || operations.length === 0) throw new Error("ops must be a list of 1 to 200 operations.");
  if (operations.length > 200) throw new Error(`ops has ${operations.length} operations; send at most 200 per edit.`);
}

// add_layer {animations: [{preset, start, duration, …}]}: each entry is an add_animation op on
// the new layer, run right after it. Returns the layer op and the entries, or null.
function inlineAnimations(raw) {
  if ((raw?.op ?? raw?.type) !== "add_layer" || raw.animations === undefined) return null;
  if (!Array.isArray(raw.animations)) throw new Error('animations is a list of add_animation fields, such as [{"preset":"preset-fade", "start":0, "duration":0.4}].');
  const { animations, ...layer } = raw;
  return { layer, animations };
}

// A refused inline animation's example is the add_layer with that entry written as it works (an
// add_animation example becomes its inline entry), so `fix` can send it in the op's place.
function inlineExample(raw, number, example) {
  if (!Array.isArray(raw?.animations) || !example || typeof example !== "object" || (example.op ?? example.type) !== "add_animation") return null;
  const { op, type, layer, layerId, scene, sceneId, ...fields } = example;
  const entry = fields.animation && typeof fields.animation === "object" && Object.keys(fields).length === 1 ? fields.animation : fields;
  return { ...raw, animations: raw.animations.map((item, index) => (index === number ? entry : item)) };
}

// The kind an add_animation makes: its animation's, or its preset's (a catalog preset is in
// unless mode is out).
function animationKind(operation) {
  if (operation.animation?.kind) return operation.animation.kind;
  if (operation.effect !== undefined) return "effect";
  const preset = String(operation.preset ?? "");
  return PRESETS.find((entry) => entry.id === preset)?.kind ?? (operation.mode === "out" ? "out" : "in");
}

function translateInlineAnimation(entry, number, layerOperation, resolver, document, raw) {
  try {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) throw new Error("each one is an object of add_animation fields.");
    const { op, type, layer, layerId, ...fields } = entry;
    if ((op ?? type ?? "add_animation") !== "add_animation") throw new Error(`each one is an add_animation, not ${op ?? type}.`);
    if (layer !== undefined || layerId !== undefined) throw new Error("it belongs to the new layer; leave out layer.");
    // An entry written as an animation ({kind:"custom", name, start, duration, from, to}, the
    // `animation` of add_animation, as edits.md shows it) is that animation. With a preset or
    // an effect, kind is not read this way (a preset's exit is mode:"out").
    const asAnimation = typeof fields.kind === "string" && fields.animation === undefined && fields.preset === undefined && fields.effect === undefined;
    return translateOne({ ...(asAnimation ? { animation: fields } : fields), type: "add_animation", layerId: layerOperation.properties.id, sceneId: layerOperation.sceneId }, resolver, document);
  } catch (error) {
    const example = inlineExample(raw, number, error.example);
    throw Object.assign(new Error(`animations[${number}]: ${error.message}`), { suggestions: error.suggestions ?? [], createdIds: error.createdIds,
      ...(example ? { example } : {}) });
  }
}

/**
 * Translates every operation and collects the problems instead of stopping at the first.
 * Returns { operations, problems, blocked }: a refused operation is null in `operations`
 * and an OperationError in `problems`; `blocked` maps the number of each operation that uses
 * something a refused operation would have made to that operation's number. An add_layer with
 * inline animations is a list: the layer op, then one add_animation op for each.
 */
export function translateAll(operations, resolver, document) {
  checkCount(operations);
  const translated = [];
  const problems = [];
  const blocked = new Map();
  const failedIds = new Map();
  // The cut_outs of this edit so far, so a move reuses one instead of cutting the same clip twice.
  const cutouts = [];
  operations.forEach((raw, index) => {
    let operation;
    const made = [];
    // add_text → add_layer, add_layer {layer:{…}} → its fields, {layers:[…]} → one op per layer, …
    const shaped = reshapeOperation(raw, resolver.fixes, AGENT_OPERATION_TYPES);
    const parts = [];
    // Each part of a reshaped op ({layers:[…]} is one op per layer) is tried, so a refusal
    // names every layer of the list that is not found, not only the first.
    const errors = [];
    for (const part of Array.isArray(shaped) ? shaped : [shaped]) {
      // A layer that went with its group earlier in this edit: its delete is passed on as is,
      // and the service skips it with a note ("went with g1").
      const gone = (part?.type ?? part?.op) === "delete_layer" && resolver.removedId("layer", part.layerId ?? part.layer);
      if (gone) {
        parts.push({ type: "delete_layer", layerId: gone });
        continue;
      }
      try {
        const inline = inlineAnimations(part);
        const first = translateOne(inline ? inline.layer : part, resolver, document);
        // A move that needs a subject cut-out gets it made (or reused) right before it.
        for (const cut of moveCutouts(first, resolver, document, cutouts)) {
          made.push(...createdIds(cut));
          parts.push(cut);
        }
        // engine "color" makes no subject copy, so no move reuses it.
        if (first.type === "cut_out" && first.engine !== "color") cutouts.push(first);
        made.push(...createdIds(first));
        parts.push(first);
        // mediaStart/mediaDuration on a shape or text became a Show and a Hide (showWindowAsAnimations):
        // they run as inline animations, since the engine's add_layer takes none.
        const timed = first.type === "add_layer" && Array.isArray(first.animations) ? first.animations : [];
        if (timed.length) delete first.animations;
        [...(inline?.animations ?? []), ...timed].forEach((entry, number) => {
          const animation = translateInlineAnimation(entry, number, first, resolver, document, part);
          made.push(...createdIds(animation));
          parts.push(animation);
        });
      } catch (error) {
        errors.push(error);
      }
    }
    if (!errors.length) operation = parts.length === 1 ? parts[0] : parts;
    else {
      const [error] = errors;
      const problem = new OperationError(index, Array.isArray(shaped) ? shaped[0] : shaped, error);
      problem.missing = errors.filter((each) => each instanceof ReferenceError && !each.ambiguous && typeof each.ref === "string" && each.kind)
        .map((each) => ({ kind: each.kind, ref: each.ref }));
      if (errors.length > 1) problem.message += ` ${errors.length - 1} more of its ${shaped.length} parts were refused too${problem.missing.length > 1 ? " (see missing)" : ""}.`;
      problems.push(problem);
      // A refused add_layer leaves a plain layer in its place (or, when only an inline animation
      // was refused, the layer and its other animations), so the ops that use it are still tried.
      const standIn = parts.length ? parts : error.standIn ?? null;
      translated.push(standIn);
      // What it would have made is declared by now; remember it so its users are skipped.
      const kept = new Set((standIn ? [standIn].flat() : []).flatMap(createdIds));
      for (const id of [...made, ...errors.flatMap((each) => each.createdIds ?? [])]) if (!kept.has(id)) failedIds.set(id, index);
      return;
    }
    const all = Array.isArray(operation) ? operation : [operation];
    const cause = all.flatMap(referencedIds).find((id) => failedIds.has(id));
    if (cause !== undefined) {
      blocked.set(index, failedIds.get(cause));
      for (const id of all.flatMap(createdIds)) failedIds.set(id, failedIds.get(cause));
      translated.push(null);
      return;
    }
    translated.push(operation);
  });
  return { operations: translated, problems, blocked };
}

/** Translates every operation, throwing an OperationError at the first problem. */
export function translateOperations(operations, resolver, document) {
  const { operations: translated, problems } = translateAll(operations, resolver, document);
  if (problems.length) throw problems[0];
  return translated.flat();
}
