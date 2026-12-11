// Layer-property shorthands/validation and special-operation field checks extracted from
// backend/agent/translate.mjs.
import { randomUUID } from "node:crypto";
import { VOICE_ENGINES } from "../voice/isolate.mjs";
import { CUTOUT_ENGINES, CUTOUT_OUTPUTS } from "../cutout/cutout.mjs";
import { closest, nearMiss } from "./refs.mjs";
import { createLayer } from "../../engine/model.js";
import { BACKDROP_STYLE_KEYS } from "../../engine/backdropStyles.js";
import { LAYER_ROLES } from "../../engine/qualityFields.js";
import { MEDIA_TIMING_TYPES } from "../../engine/mediaTime.js";
import { TRIM_KEYS } from "../../engine/strokeTrim.js";
import { withOutlineGlow } from "../../engine/outlineGlow.js";
import { withSplatter } from "../../engine/splatter.js";
import { doodleOptions } from "../../engine/doodle.js";
import { posesOptions } from "../../engine/poses.js";
import { materialWords, normalizeMaterial } from "../../engine/typeMaterial.js";
import { REPEAT_KEYS } from "../../engine/repeater.js";
import { MODIFIER_CHOICE_KEYS, MODIFIER_KEYS } from "../../engine/shapeModifiers.js";
import { fixLayerProperties, LAYER_TYPES as LAYER_TYPE_LIST } from "./common-mistakes.mjs";

// ---- layer properties ----------------------------------------------------------------------
export const LAYER_PROPERTY_NAMES = [...new Set([
  ...LAYER_TYPE_LIST.flatMap((type) => Object.keys(createLayer(type))),
  ...Object.keys(MEDIA_TIMING_TYPES), "lowpass", "highpass", "voiceCleanup", "morphIn", "log", "uiZoom",
  ...BACKDROP_STYLE_KEYS, "reveal", "effectPreset", "fillRule", "textStyleRanges", "inactiveBoxStyles", "convertedFrom",
  "componentSceneId", "componentStart", "componentVisibility", "componentBackgroundEnabled", "componentOverrides",
  "role", "perpetual", "allowOverlap", "recipe", "tabularNumbers", "textLoop", "jitter", "axes", "rotateX", "rotateY", "perspective", "skewY", "anchor", "shadows", "strokes", "material", ...TRIM_KEYS, ...REPEAT_KEYS, ...MODIFIER_KEYS, ...MODIFIER_CHOICE_KEYS, "maskInvert", "maskMode", "frameRate", "aboveLetterbox",
])];
export const LAYER_PROPERTIES = new Set(LAYER_PROPERTY_NAMES);
// Operations whose `properties` are layer fields.
const LAYER_PROPERTY_OPS = new Set(["add_layer", "update_layer", "update_layers", "insert_component"]);
// Words for showing and hiding a layer that are not its field (that is `visible`).
const HIDING_WORDS = /^(?:hidden|hide|show|shown|enabled?|disabled?|display|isVisible|isHidden|active|on|off)$/i;
// CSS names for rounded corners: a number is `radius`, four numbers are `cornerRadii`.
const CORNER_ALIASES = ["cornerRadius", "borderRadius"];
// mediaStart and mediaDuration time Play on video, audio and GIF layers only; a shape, text or
// group drew them nowhere and showed for the whole scene (study b/result.md 2). On add_layer of
// such a layer they mean when it shows, so they become a Show at mediaStart and a Hide at
// mediaStart + mediaDuration (the hide-show topic), and the receipt says so.
const PLAYS_MEDIA = new Set(["video", "audio", "image"]);
const EXAMPLE_SOURCE = { image: "/api/media/<image>.png", video: "/api/media/<clip>.mp4", audio: "/api/media/<sound>.m4a" };
const blankSource = (src) => src === undefined || src === null || (typeof src === "string" && !src.trim());

// Resolves one layer reference and returns its saved layer in `document`, or null if unresolved.
function findLayer(ref, resolver, document) {
  if (typeof ref !== "string") return null;
  let id = null;
  try { id = resolver.resolve(ref, "layer"); } catch { return null; }
  return document?.scenes?.flatMap((scene) => scene.layers ?? []).find((entry) => entry.id === id) ?? null;
}

// The type and scene of the layer an operation changes (or makes), when they can be known now.
function layerContext(operation, resolver, document) {
  let layerId = null;
  try { if (typeof operation.layerId === "string") layerId = resolver.resolve(operation.layerId, "layer"); } catch { /* refused later */ }
  // Also the type of a layer an earlier operation of this edit adds: align on a rectangle added
  // just before was saved as textAlign, since only the saved document was read.
  const layerType = layerId ? resolver.layerTypeOf(layerId) ?? undefined : undefined;
  let sceneId = layerId ? resolver.sceneOf("layer", layerId) : null;
  try { if (!sceneId && typeof operation.sceneId === "string") sceneId = resolver.resolve(operation.sceneId, "scene"); } catch { /* refused later */ }
  const scene = document.scenes.find((entry) => entry.id === sceneId) ?? (document.scenes.length === 1 ? document.scenes[0] : null);
  return {
    layerType: operation.type === "add_layer" ? operation.layerType : layerType,
    layerName: operation.type === "add_layer" ? operation.properties?.name ?? operation.properties?.id : operation.layerId,
    scene,
  };
}

// This op with other properties, as an agent writes it, for a refusal's example; null for an op
// whose other fields cannot be written back here.
function sameOpWith(operation, properties) {
  // add_layer's animations are not written back, so its example would drop them: none then.
  const which = operation.type === "add_layer" && operation.animations === undefined ? { layerType: operation.layerType, ...(typeof operation.sceneId === "string" ? { scene: operation.sceneId } : {}) }
    : operation.type === "update_layer" && typeof operation.layerId === "string" ? { layer: operation.layerId }
      : operation.type === "update_layers" && Array.isArray(operation.layerIds) ? { layers: operation.layerIds } : null;
  // The ID add_layer made from the name is left out (it is made again).
  const { id: _id, ...rest } = properties;
  return which ? { op: operation.type, ...which, properties: operation.type === "add_layer" ? rest : properties } : null;
}

// The font size an outlineGlow on this op scales for when its properties name none.
function outlineGlowFontSize(operation, resolver, document) {
  if (operation.type === "add_layer") return createLayer("text").fontSize;
  const names = operation.type === "update_layers" && Array.isArray(operation.layerIds) ? operation.layerIds : [operation.layerId];
  for (const name of names) {
    const layer = findLayer(name, resolver, document);
    if (typeof layer?.fontSize === "number") return layer.fontSize;
  }
  return undefined;
}

function showWindowOnUpdate(operation, resolver, document) {
  const { mediaStart: start, mediaDuration: length } = operation.properties;
  if ((start === undefined && length === undefined) || !resolver?.notes) return;
  const layer = findLayer(operation.layerId, resolver, document);
  if (!layer || PLAYS_MEDIA.has(layer.type)) return;
  const own = Array.isArray(layer.animations) ? layer.animations : [];
  const show = own.find((animation) => animation?.kind === "show"), hide = own.find((animation) => animation?.kind === "hide");
  const from = typeof start === "number" ? start : show?.start ?? 0;
  const call = (existing, preset, at) => existing ? `{op:"update_animation", animation:"${resolver.codeOf?.(existing.id) ?? existing.id}", properties:{start:${at}}}` : `{op:"add_animation", layer:"${operation.layerId}", preset:"${preset}", start:${at}}`;
  const calls = [...(typeof start === "number" ? [call(show, "show", start)] : []), ...(typeof length === "number" ? [call(hide, "hide", Math.round((from + length) * 1000) / 1000)] : [])];
  if (calls.length) resolver.notes.push(`mediaStart/mediaDuration time Play on media and do nothing on a ${layer.type}: it shows by Show and Hide, ${calls.join(", ")}`);
}

function showWindowAsAnimations(operation, fixes, resolver, document) {
  const props = operation.properties;
  if (operation.type === "update_layer" && props) return showWindowOnUpdate(operation, resolver, document);
  if (operation.type !== "add_layer" || PLAYS_MEDIA.has(operation.layerType) || !props) return;
  const { mediaStart: start, mediaDuration: length } = props;
  if (start === undefined && length === undefined) return;
  if ((start !== undefined && !(typeof start === "number" && start >= 0)) || (length !== undefined && !(typeof length === "number" && length > 0))) return;
  const { mediaStart: _start, mediaDuration: _length, ...rest } = props;
  operation.properties = rest;
  const from = start ?? 0;
  const added = [...(from > 0 ? [{ preset: "show", start: from }] : []), ...(length !== undefined ? [{ preset: "hide", start: Math.round((from + length) * 1000) / 1000 }] : [])];
  operation.animations = [...(Array.isArray(operation.animations) ? operation.animations : []), ...added];
  fixes.push(`mediaStart/mediaDuration → ${added.map((entry) => `${entry.preset} at ${entry.start} s`).join(", ")} (a ${operation.layerType} shows by Show and Hide; mediaStart times Play on media)`);
}

// splatter (true, a style or {style, seed, count, spread, angle, streaks, drips}) and its other
// spelling generate:"splatter" draw a paint splat as the path of a path layer (engine/splatter.js).
// On add_layer the layer becomes a path; on update_layer the splat fills the layer's own box.
// A roughen added without a style is torn paper: every roughen the five recreated edits asked for
// was a torn or dry-brush edge, and the first style's spikes matched none (GAPS item 12).
// update_layer that first gives a saved layer a roughen does the same; a layer that already has one keeps its look.
function splatterShorthand(operation, properties, fixes, resolver, document) {
  const savedLayer = () => findLayer(operation.layerId, resolver, document);
  if (properties.roughenSize !== undefined && properties.roughenStyle === undefined) {
    const before = operation.type === "update_layer" ? savedLayer() : null;
    if (operation.type === "add_layer" || (before && before.roughenStyle === undefined && !(before.roughenSize > 0)))
      properties = { ...properties, roughenStyle: "torn" };
  }
  if (properties.generate !== undefined) {
    const { generate, ...rest } = properties;
    if (generate !== "splatter") throw new Error('generate makes "splatter" only; for other shapes use layerType rectangle, ellipse, star or path.');
    properties = { ...rest, splatter: rest.splatter ?? true };
  }
  if (properties.splatter === undefined || properties.splatter === null || properties.splatter === false) return properties;
  if (operation.type === "add_layer") {
    if (operation.layerType !== "path") { fixes.push(`layerType ${operation.layerType} → path (splatter)`); operation.layerType = "path"; }
    return withSplatter(properties, null, { isNew: true });
  }
  if (operation.type !== "update_layer") throw new Error("splatter works on add_layer and update_layer.");
  const { layerType } = layerContext(operation, resolver, document);
  // The retry is that add_layer (the same splatter, the old layer's box), not the usual update example.
  if (layerType && layerType !== "path") {
    const old = savedLayer(), box = old ? { x: old.x, y: old.y, width: old.width, height: old.height } : {};
    throw Object.assign(new Error(`splatter draws a path layer; ${operation.layerId} is a ${layerType}. Add one: add_layer {layerType:"path", properties:{splatter:true}}.`),
      { example: { op: "add_layer", layerType: "path", name: `${old?.name ?? "splat"} splat`, properties: { ...box, splatter: properties.splatter } } });
  }
  const layer = savedLayer();
  return withSplatter(properties, layer ? { width: layer.width, height: layer.height } : null);
}

// doodle ("circle" or {kind, around?, pad?, seed?}) draws a hand-made mark with the pen on a path
// layer (engine/doodle.js). It is checked here and drawn when the edit applies (engine/operations.js),
// where the layer it goes around is known even when this edit adds it. A color is its stroke.
function doodleShorthand(operation, properties, fixes, resolver, document) {
  if (properties.doodle === undefined || properties.doodle === null || properties.doodle === false) return properties;
  if (operation.type !== "add_layer" && operation.type !== "update_layer") throw new Error("doodle works on add_layer and update_layer.");
  const options = doodleOptions(properties.doodle);
  if (operation.type === "add_layer" && operation.layerType !== "path") { fixes.push(`layerType ${operation.layerType} → path (doodle)`); operation.layerType = "path"; }
  const { layerType } = layerContext(operation, resolver, document);
  if (operation.type === "update_layer" && layerType && layerType !== "path")
    throw Object.assign(new Error(`doodle draws a path layer; ${operation.layerId} is a ${layerType}. Add one: add_layer {layerType:"path", properties:{doodle:{kind:"${options.kind}", around:"${operation.layerId}"}}}.`),
      { example: { op: "add_layer", layerType: "path", name: `${options.kind}`, properties: { doodle: { kind: options.kind, around: operation.layerId } } } });
  let { color, ...rest } = properties;
  if (color !== undefined && rest.stroke === undefined) { rest.stroke = color; fixes.push("color → stroke (a doodle is drawn with its stroke)"); }
  else if (color !== undefined) rest.color = color;
  if (options.around !== undefined) {
    let id;
    try { id = resolver.resolve(options.around, "layer"); } catch { throw new Error(`doodle around "${options.around}" is not a layer; name the layer to draw around, by name or code.`); }
    rest = { ...rest, doodle: { ...options, around: id } };
    resolver?.notes?.push(`doodle ${options.kind} around ${options.around}: sized to its box now, plus pad ${options.pad} px; if ${options.around} moves or changes later, send the doodle again`);
  } else rest = { ...rest, doodle: options };
  return rest;
}

// poses ({paths, every?, loop?, start?} or a list of paths) draw a path layer as poses on twos
// (engine/poses.js). Checked here; the animation is made when the edit applies. A doodle with
// poses:n draws the paths, so poses then only times them.
function posesShorthand(operation, properties, fixes, resolver, document) {
  const drawn = typeof properties.doodle === "object" && properties.doodle?.poses !== undefined;
  if (properties.poses === undefined && !drawn) return properties;
  if (operation.type !== "add_layer" && operation.type !== "update_layer") throw new Error("poses work on add_layer and update_layer.");
  if (properties.poses === null || properties.poses === false) {
    if (operation.type === "add_layer" || drawn) throw new Error("poses:null takes poses off a layer with update_layer; leave it out on add_layer and with doodle poses.");
    return properties;
  }
  const options = posesOptions(properties.poses ?? {}, { paths: !drawn });
  if (operation.type === "add_layer" && operation.layerType !== "path") { fixes.push(`layerType ${operation.layerType} → path (poses)`); operation.layerType = "path"; }
  const { layerType } = layerContext(operation, resolver, document);
  if (operation.type === "update_layer" && layerType && layerType !== "path")
    throw new Error(`poses draw a path layer; ${operation.layerId} is a ${layerType}. Add a path layer: add_layer {layerType:"path", properties:{poses:{paths:["<pose 1>", "<pose 2>"]}}}.`);
  const count = options.paths?.length ?? properties.doodle.poses;
  resolver?.notes?.push(`poses: ${count} poses, one every ${options.every} s (whole drawings), ${options.loop === true ? "looping" : options.loop === "pingpong" ? "ping-ponging" : "once"}; the layer draws on twos (frameRate 12) unless it has a frameRate`);
  return properties;
}

// The fill of the layer an update names (a texture color left out follows it), else a new text layer's.
function layerFill(operation, resolver, document) {
  if (operation.type === "add_layer") return createLayer("text").fill;
  const layer = findLayer(operation.layerId, resolver, document);
  return typeof layer?.fill === "string" ? layer.fill : null;
}

// A text material on the receipt: what each part draws at the layer's size, with the sizes and the
// print offset kino filled in printed as starting guesses (type-material topic).
function materialNote(operation, resolver, document) {
  const material = operation.properties?.material;
  if (!material || typeof material !== "object" || !resolver?.notes) return;
  const fontSize = typeof operation.properties.fontSize === "number" ? operation.properties.fontSize : outlineGlowFontSize(operation, resolver, document) ?? 100;
  const fill = typeof operation.properties.fill === "string" ? operation.properties.fill : layerFill(operation, resolver, document);
  try { resolver.notes.push(`material at ${fontSize} px: ${materialWords(normalizeMaterial(material), fontSize, fill)}`); } catch { /* the model check names the bad field */ }
}

export function checkLayerProperties(operation, fixes, resolver, document) {
  let properties = operation.properties;
  if (!LAYER_PROPERTY_OPS.has(operation.type) || !properties || typeof properties !== "object" || Array.isArray(properties)) return;
  // outlineGlow {stroke, fill, glow, width} is a shorthand for the fill, strokes and shadows of the hollow glowing look.
  // Width and halo scale with the font: the layer's own size on an update, a new text layer's 48 on add.
  if (properties.outlineGlow !== undefined) properties = withOutlineGlow(properties, outlineGlowFontSize(operation, resolver, document));
  properties = splatterShorthand(operation, properties, fixes, resolver, document);
  properties = doodleShorthand(operation, properties, fixes, resolver, document);
  properties = posesShorthand(operation, properties, fixes, resolver, document);
  operation.properties = fixLayerProperties(properties, fixes, { ...layerContext(operation, resolver, document), known: LAYER_PROPERTIES,
    exampleOp: (changes) => sameOpWith(operation, changes) });
  showWindowAsAnimations(operation, fixes, resolver, document);
  materialNote(operation, resolver, document);
  for (const alias of CORNER_ALIASES) {
    if (properties[alias] === undefined) continue;
    const field = Array.isArray(properties[alias]) ? "cornerRadii" : "radius";
    if (properties[field] === undefined) {
      operation.properties = { ...operation.properties, [field]: properties[alias] };
      fixes.push(`${alias} → ${field}`);
    }
    delete operation.properties[alias];
  }
  const unknown = Object.keys(operation.properties).filter((key) => !LAYER_PROPERTIES.has(key) && key !== "doodle" && key !== "poses");
  if (unknown.length) {
    // "enabled", "hidden" and the like mean visible, which no spelling distance finds.
    const hiding = unknown.find((key) => HIDING_WORDS.test(key));
    const suggestions = hiding ? ["visible"] : closest(unknown[0], LAYER_PROPERTY_NAMES);
    const hint = hiding ? ' To hide a layer (its animations cannot show it): {"visible":false}; true shows it again.' : "";
    // The example is this op without the refused keys (the usual example set another layer's
    // color and size, so sending next as written changed what was never asked); none when
    // nothing is left.
    const kept = Object.fromEntries(Object.entries(operation.properties).filter(([key]) => LAYER_PROPERTIES.has(key) && key !== "id"));
    const example = Object.keys(kept).length ? sameOpWith(operation, kept) : null;
    throw Object.assign(new Error(`${unknown.map((key) => `"${key}"`).join(", ")} ${unknown.length === 1 ? "is not a layer property" : "are not layer properties"}${suggestions.length ? `. Did you mean ${suggestions.join(", ")}?` : "."}${hint}`),
      { suggestions, ...(example ? { example } : { noExample: true }) });
  }
  // A role one letter off ("headlin") or in other capitals ("CTA") is fixed and reported.
  const role = operation.properties.role;
  if (typeof role === "string" && role && !LAYER_ROLES.includes(role)) {
    const near = nearMiss(role, LAYER_ROLES);
    if (near) {
      operation.properties = { ...operation.properties, role: near };
      fixes.push(`role "${role}" → ${near}`);
    } else {
      // Refused here (not later by the document check) so the example sets a valid role.
      // In order: a word of the guess that is itself a role ("cta-button" is cta); whole words
      // for the product's own text (a screen's row, a menu: "menu-item" is ui, "arrow" is not);
      // small tag words (tag, chip, badge) mean label; else the nearest spelling, else body.
      const words = role.replace(/([a-z])([A-Z])/g, "$1 $2").toLowerCase().split(/[^a-z]+/).filter(Boolean);
      const named = words.find((word) => LAYER_ROLES.includes(word));
      const product = words.some((word) => /^(ui|screens?|rows?|menus?|interface)$/.test(word));
      const tag = /tag|chip|badge|pill|plate|callout/i.test(role);
      const suggestions = named ? [named] : product ? ["ui"] : tag ? ["label"] : closest(role, LAYER_ROLES);
      const pick = suggestions[0] ?? "body";
      const example = sameOpWith(operation, { ...operation.properties, role: pick });
      throw Object.assign(new Error(`role must be one of ${LAYER_ROLES.join(", ")}; "${role}" is not one.`),
        { suggestions: suggestions.length ? suggestions : [pick], ...(example ? { example } : {}) });
    }
  }
}

export function checkMediaSource(operation, resolver, document) {
  const properties = operation.properties && typeof operation.properties === "object" ? operation.properties : {};
  if (operation.type === "update_layer" && !Object.hasOwn(properties, "src")) return;
  if (operation.type !== "add_layer" && operation.type !== "update_layer") return;
  const { layerType, layerName } = layerContext(operation, resolver, document);
  if (!PLAYS_MEDIA.has(layerType) || !blankSource(properties.src)) return;
  const name = typeof layerName === "string" ? ` "${layerName}"` : "";
  const how = 'import the file (project {action:"import", file:"/absolute/path"}) and set src to the /api/media/... address it answers';
  if (operation.type === "update_layer")
    throw Object.assign(new Error(`update_layer cannot clear the src of ${layerType} layer${name}. To swap its file, ${how} (or replace_media); to remove it, delete_layer.`), { noExample: true });
  throw Object.assign(new Error(`${layerType} layer${name} has no src. First ${how}.`),
    { example: sameOpWith(operation, { ...properties, src: EXAMPLE_SOURCE[layerType] }) });
}

// ---- special-operation field checks --------------------------------------------------------
function checkAllowedFields(operation, allowed, takes, suggestFrom = null) {
  const extra = Object.keys(operation).filter((key) => !allowed.has(key));
  if (!extra.length) return;
  const error = new Error(`${operation.type} has no ${extra.join(", ")}; it takes ${takes}.`);
  throw suggestFrom ? Object.assign(error, { suggestions: closest(extra[0], suggestFrom) }) : error;
}

// isolate_voice {sceneId, layerId, keep?, engine?, amount?} is checked here, so a wrong value is
// refused before any sound is decoded. With keep "both" it also names the new background layer
// now ("<layer name>-background", without a file extension), so later operations in the same edit
// can use that name. The agent service does the rest (service.mjs runIsolateVoice).
const VOICE_FIELDS = new Set(["type", "sceneId", "layerId", "keep", "engine", "amount"]);
const VOICE_KEEP = ["voice", "background", "both"];
function checkIsolateVoice(operation, { resolver, idFromName }) {
  checkAllowedFields(operation, VOICE_FIELDS, "layer, keep, engine and amount");
  if (typeof operation.layerId !== "string") throw new Error("isolate_voice needs layer: the audio or video layer whose sound to split.");
  if (operation.keep !== undefined && !VOICE_KEEP.includes(operation.keep))
    throw Object.assign(new Error(`keep must be "voice", "background" or "both", not ${JSON.stringify(operation.keep)}.`), { suggestions: closest(String(operation.keep), VOICE_KEEP) });
  if (operation.engine !== undefined && !VOICE_ENGINES.includes(operation.engine))
    throw Object.assign(new Error(`engine must be ${VOICE_ENGINES.map((name) => `"${name}"`).join(", ")}, not ${JSON.stringify(operation.engine)}.`), { suggestions: closest(String(operation.engine), VOICE_ENGINES) });
  if (operation.amount !== undefined && !(typeof operation.amount === "number" && operation.amount >= 0 && operation.amount <= 1))
    throw new Error(`amount must be a number from 0 to 1 (1 keeps only the voice), not ${JSON.stringify(operation.amount)}.`);
  if (operation.keep === "both") {
    const layerName = resolver.nameOf("layer", operation.layerId) ?? operation.layerId;
    const base = layerName.replace(/\.(?:mp4|webm|mov|m4a|mp3|wav|ogg|aac|flac)$/i, "") || layerName;
    operation.backgroundName = `${base}-background`.slice(0, 200);
    operation.backgroundId = idFromName(operation.backgroundName, "layer", resolver) || randomUUID();
  }
}

// cut_speech {sceneId, layerId, words?, spans?, pauses?, restore?, ripple?, morph?}: an unknown field is
// refused here, before the voice is transcribed; the engine checks the values (engine/speech.js).
const CUT_SPEECH_FIELDS = new Set(["type", "sceneId", "layerId", "words", "spans", "pauses", "restore", "ripple", "morph"]);
function checkCutSpeech(operation) {
  checkAllowedFields(operation, CUT_SPEECH_FIELDS, "layer, words, spans, pauses, restore, ripple and morph", ["words", "spans", "pauses", "restore", "ripple", "morph"]);
  if (typeof operation.layerId !== "string") throw new Error("cut_speech needs layer: the audio or video layer with the voice.");
}

// place_broll {sceneId, speechId, layerIds, about, lead?}: an unknown field is refused here, before
// the voice is transcribed; the engine checks the layers and the words (engine/broll.js).
const PLACE_BROLL_FIELDS = new Set(["type", "sceneId", "speechId", "layerIds", "about", "lead"]);
function checkPlaceBroll(operation) {
  checkAllowedFields(operation, PLACE_BROLL_FIELDS, "speech, clips and lead", ["speech", "clips", "lead"]);
  if (typeof operation.speechId !== "string") throw new Error("place_broll needs speech: the audio or video layer with the voice.");
  if (!Array.isArray(operation.layerIds) || !operation.layerIds.length || !operation.about?.every((item) => typeof item === "string"))
    throw new Error('place_broll needs clips: {"<video layer>":"<a few words the voice says about it>"}.');
}

// keep_line {sceneId, layerId, line? | from?, to? | sound?, text?, subtitle?, look?, name?, duckId?, duckNone?, dip?, dropout?, wait?}: an unknown
// field is refused here, before the clip is transcribed; the engine checks the values (engine/keepLine.js).
const KEEP_LINE_FIELDS = new Set(["type", "sceneId", "layerId", "line", "from", "to", "sound", "text", "subtitle", "look", "name", "duckId", "duckNone", "dip", "lift", "dropout", "wait", "even", "level"]);
function checkKeepLine(operation) {
  checkAllowedFields(operation, KEEP_LINE_FIELDS, "layer, line, sound or from and to, text, subtitle, look, name, duck, dip, lift, dropout, wait, even and level",
    ["line", "from", "to", "sound", "text", "subtitle", "duck", "dip", "lift", "dropout", "wait", "even", "level"]);
  if (typeof operation.layerId !== "string") throw new Error("keep_line needs layer: the video or audio layer with the spoken line.");
}

// place_sounds {sceneId, at, under?, pump?, swell?}: at lists action ids ("a2", from library sounds
// actions:true), seconds, or {at, sound?, what?, under?}, or is "all" (the synced pass: every
// visible action on a song hit, with pumps and swells); the service resolves them (soundActions.js).
const PLACE_SOUNDS_FIELDS = new Set(["type", "sceneId", "at", "under", "pump", "swell", "song"]);
const PLACE_SOUND_ENTRY = new Set(["at", "sound", "what", "under", "kind"]);
function checkPlaceSounds(operation) {
  checkAllowedFields(operation, PLACE_SOUNDS_FIELDS, 'at (action ids, seconds, {at, sound?, what?, under?} or "all"), under, pump, swell and song', ["at", "under", "pump", "swell", "song"]);
  for (const key of ["pump", "swell", "song"]) if (operation[key] !== undefined && typeof operation[key] !== "boolean") throw new Error(`place_sounds ${key} is true or false (default true with at:"all").`);
  if (typeof operation.at === "string" && operation.at.trim().toLowerCase() === "all") {
    operation.at = "all";
    if (operation.under !== undefined && !(typeof operation.under === "number" && operation.under >= -12 && operation.under <= 30)) throw new Error("under is the LU an effect sits under the song there, a number from -12 to 30 (default by kind: impact and flash 0, whip, whoosh and glitch 2, text-hit and click 5).");
    return;
  }
  if (operation.pump !== undefined || operation.swell !== undefined || operation.song !== undefined) throw new Error('place_sounds pump, swell and song go with at:"all" (the synced pass).');
  if (!Array.isArray(operation.at)) operation.at = operation.at === undefined ? [] : [operation.at];
  if (!operation.at.length) throw new Error('place_sounds needs at: action ids from library {topic:"sounds", actions:true}, seconds, or {at, what}.');
  for (const entry of operation.at) {
    const at = entry && typeof entry === "object" ? entry.at : entry;
    if (!(typeof at === "string" ? /^a\d+$/i.test(at.trim()) : typeof at === "number" && at >= 0)) throw new Error(`place_sounds at ${JSON.stringify(entry)}: an action id ("a2"), seconds, or {at, sound?, what?, under?}.`);
    const unknown = entry && typeof entry === "object" ? Object.keys(entry).filter((key) => !PLACE_SOUND_ENTRY.has(key)) : [];
    if (unknown.length) throw new Error(`place_sounds at {${unknown.join(", ")}}: each takes at, sound, what and under.`);
    const under = entry && typeof entry === "object" ? entry.under : undefined;
    for (const value of [under, operation.under]) if (value !== undefined && !(typeof value === "number" && value >= -12 && value <= 30)) throw new Error("under is the LU an effect sits under the song there, a number from -12 to 30 (default by kind: impact and flash 0, whip, whoosh and glitch 2, text-hit and click 5, others 3).");
  }
}

// song_move {sceneId, layerId?, move, at, beats?, slice?} or {moves:[{move, at, beats?, slice?}]}, or
// move:"auto" (the song pass): the song itself edited (engine/songMoves.js). Checked here, before
// anything is applied; the engine checks the song and the times.
const SONG_MOVE_FIELDS = new Set(["type", "sceneId", "layerId", "move", "moves", "at", "beats", "slice"]);
const SONG_MOVE_ENTRY = new Set(["move", "at", "beats", "slice"]);
const SONG_MOVE_KINDS = ["gap", "stutter", "reverse", "muffle", "tape_stop", "echo_out"];
function checkSongMove(operation) {
  checkAllowedFields(operation, SONG_MOVE_FIELDS, "layer, move, at, beats and slice (or moves:[{move, at, beats?, slice?}])", ["layer", "move", "at", "beats", "slice", "moves"]);
  if (operation.move === "auto" || operation.moves === "auto") {
    operation.move = "auto";
    delete operation.moves;
    return;
  }
  const single = operation.moves === undefined;
  const entries = single ? [{ move: operation.move, at: operation.at, ...(operation.beats !== undefined ? { beats: operation.beats } : {}), ...(operation.slice !== undefined ? { slice: operation.slice } : {}) }] : operation.moves;
  if (!Array.isArray(entries) || !entries.length) throw new Error('song_move moves is a list of {move, at, beats?, slice?}, or move:"auto".');
  for (const entry of entries) {
    const unknown = entry && typeof entry === "object" ? Object.keys(entry).filter((key) => !SONG_MOVE_ENTRY.has(key) && entry[key] !== undefined) : [];
    if (unknown.length) throw new Error(`song_move moves {${unknown.join(", ")}}: each takes move, at, beats and slice.`);
    if (!SONG_MOVE_KINDS.includes(entry?.move)) throw Object.assign(new Error(`song_move move is ${SONG_MOVE_KINDS.join(", ")} or "auto".`), { suggestions: closest(String(entry?.move ?? ""), SONG_MOVE_KINDS) });
    if (!(typeof entry.at === "number" && entry.at >= 0)) throw new Error("song_move at is the hit in scene seconds (gap, stutter, reverse and muffle lead into it; tape_stop and echo_out start on it).");
    if (entry.beats !== undefined && !(typeof entry.beats === "number" && entry.beats > 0 && entry.beats <= 32)) throw new Error("song_move beats is the move's length in beats, above 0 and up to 32 (0.5 is half a beat).");
    if (entry.slice !== undefined && !["1/4", "1/8", "1/16"].includes(entry.slice)) throw new Error('song_move slice is "1/4", "1/8" or "1/16" (the stutter\'s slice, the echo\'s delay).');
  }
  operation.moves = entries;
  for (const key of ["move", "at", "beats", "slice"]) delete operation[key];
}

// color_filter {sceneId, layerId | layerIds, filter, strength?}: checked by the engine (engine/colorFilter.js).
const COLOR_FILTER_FIELDS = new Set(["type", "sceneId", "layerId", "layerIds", "filter", "strength"]);
function checkColorFilter(operation) {
  checkAllowedFields(operation, COLOR_FILTER_FIELDS, "layer or layers, filter and strength", ["layers", "filter", "strength"]);
}

// sync_clips {sceneId, layerId, toId, search?, at?}: an unknown field is refused here, before any
// sound is decoded; the engine checks the layers and `at` (engine/clipSync.js).
const SYNC_CLIPS_FIELDS = new Set(["type", "sceneId", "layerId", "toId", "search", "at"]);
function checkSyncClips(operation) {
  checkAllowedFields(operation, SYNC_CLIPS_FIELDS, "layer, to, search and at", ["to", "search", "at"]);
  if (typeof operation.layerId !== "string") throw new Error("sync_clips needs layer: the video or audio layer to move.");
  if (typeof operation.toId !== "string") throw new Error("sync_clips needs to: the video or audio layer to play in step with.");
  if (operation.search !== undefined && !(typeof operation.search === "number" && operation.search > 0))
    throw new Error("search is how many seconds either way of the clips' current placement to look, a number above 0.");
}

// match_color {sceneId, layerId | layerIds, toId, at?}: an unknown field is refused here, before
// any frame is decoded (color-operation.mjs runMatchColor does the rest).
const MATCH_COLOR_FIELDS = new Set(["type", "sceneId", "layerId", "layerIds", "toId", "at"]);
function checkMatchColor(operation) {
  checkAllowedFields(operation, MATCH_COLOR_FIELDS, "layer or layers, to and at", ["layers", "to", "at"]);
  if (typeof operation.layerId !== "string" && !Array.isArray(operation.layerIds)) throw new Error("match_color needs layer or layers: the footage to grade.");
  if (typeof operation.toId !== "string") throw new Error("match_color needs to: the video or image layer whose color to match.");
  if (operation.at !== undefined && !(typeof operation.at === "number" && operation.at >= 0)) throw new Error("at is the scene time (seconds) of the reference frame, a number from 0.");
}

// track {sceneId, layerId, at, point | box, name?} and pin {sceneId, layerId, to, offset?, scale?}:
// wrong fields are refused here, before any frame is decoded (track-operation.mjs does the rest).
const TRACK_FIELDS = { track: ["at", "point", "box", "name"], pin: ["to", "offset", "scale"] };
// stabilize {sceneId, layerId, smooth?, zoom?}: checked here, before any frame is decoded.
const STABILIZE_FIELDS = ["smooth", "zoom"];
function checkStabilize(operation) {
  checkAllowedFields(operation, new Set(["type", "sceneId", "layerId", ...STABILIZE_FIELDS]), "layer, smooth and zoom", STABILIZE_FIELDS);
  if (typeof operation.layerId !== "string") throw new Error("stabilize needs layer: the video layer to steady.");
  if (operation.smooth !== undefined && !(typeof operation.smooth === "number" && operation.smooth >= 0.2 && operation.smooth <= 5)) throw new Error("smooth is the seconds the camera path is smoothed over, from 0.2 to 5 (default 1).");
  if (operation.zoom !== undefined && !(typeof operation.zoom === "number" && operation.zoom >= 1 && operation.zoom <= 1.15)) throw new Error("zoom is the fixed crop zoom from 1 to 1.15 (left out, the least that hides the edges).");
}

function checkTrackOrPin(operation) {
  const type = operation.type;
  checkAllowedFields(operation, new Set(["type", "sceneId", "layerId", ...TRACK_FIELDS[type]]), `layer, ${TRACK_FIELDS[type].join(", ")}`, TRACK_FIELDS[type]);
  if (typeof operation.layerId !== "string") throw new Error(type === "track" ? "track needs layer: the video layer to follow an object in." : "pin needs layer: the layer that follows the track.");
  const numbers = (value, length) => Array.isArray(value) && value.length === length && value.every((item) => typeof item === "number" && Number.isFinite(item));
  if (type === "track") {
    if (!(typeof operation.at === "number" && operation.at >= 0)) throw new Error('track needs at: the second of the video file where point or box is (look {mode:"source"} shows the file\'s frames).');
    if ((operation.point === undefined) === (operation.box === undefined)) throw new Error("track needs point [x, y] or box [x, y, w, h] (one of them), in % of the source frame.");
    if (operation.point !== undefined && !(numbers(operation.point, 2) && operation.point.every((value) => value >= 0 && value <= 100))) throw new Error("point is [x, y] in % of the source frame (0 to 100).");
    if (operation.box !== undefined && !(numbers(operation.box, 4) && operation.box[0] >= 0 && operation.box[1] >= 0 && operation.box[2] > 0 && operation.box[3] > 0 && operation.box[0] + operation.box[2] <= 100.05 && operation.box[1] + operation.box[3] <= 100.05))
      throw new Error("box is [x, y, w, h] in % of the source frame, inside it.");
    if (operation.name !== undefined && !(typeof operation.name === "string" && operation.name.trim() && operation.name.length <= 128)) throw new Error("name is the track's name (text), which pin {to} uses.");
  } else {
    if (operation.to !== null && !(typeof operation.to === "string" && operation.to)) throw new Error("pin needs to: the name of a track in this scene (track {name}), or null to let go.");
    if (operation.offset !== undefined && !numbers(operation.offset, 2)) throw new Error("offset is [dx, dy] in scene pixels from the track's center.");
    if (operation.scale !== undefined && typeof operation.scale !== "boolean") throw new Error("scale is true to grow and shrink with the tracked object.");
  }
}

// cut_out {sceneId, layerId, output?, engine?, grow?, feather?, color?, invert?, points?, exclude?, time?, above?, name?} is
// checked here, so a wrong value is refused before any picture is decoded. It names the new layer
// now ("<layer name>-<output>" without a file extension, or `name`), so later operations in the
// same edit can use that name. The agent service does the rest (cutout-operation.mjs runCutOut).
// engine "color" makes no new layer: it clears the image layer's own flat background.
const CUTOUT_FIELDS = new Set(["type", "sceneId", "layerId", "output", "engine", "grow", "feather", "color", "invert", "points", "exclude", "time", "referenceId", "behindText", "name", "refine", "fillHoles", "openEdges", "edge", "width", "step", "detail", "at", "dur", "until", "keepInside"]);
// engine "color" clears an image layer's flat background in place (clear-background-operation.mjs):
// it takes only these fields.
const CLEAR_FIELDS = new Set(["type", "sceneId", "layerId", "engine", "color", "keepInside"]);
const CUT_OUT_ENGINES = [...CUTOUT_ENGINES, "color"];

function checkClearBackground(operation) {
  const extra = Object.keys(operation).filter((key) => !CLEAR_FIELDS.has(key)).map((key) => ({ referenceId: "above or behind", behindText: "behind" })[key] ?? key);
  if (extra.length) throw new Error(`engine "color" clears the flat background of an image layer in place and takes layer, color and keepInside; ${[...new Set(extra)].join(", ")} ${extra.length > 1 ? "are" : "is"} for the subject engines.`);
  if (typeof operation.layerId !== "string") throw new Error('cut_out engine "color" needs layer: the image layer whose flat background to clear.');
  if (operation.color !== undefined && operation.color !== "auto" && !(typeof operation.color === "string" && /^#(?:[0-9a-f]{3}|[0-9a-f]{6})$/i.test(operation.color)))
    throw new Error(`color is the background color to clear: "auto" (default: the most common color of the picture's border) or "#rrggbb", not ${JSON.stringify(operation.color)}.`);
  if (operation.keepInside !== undefined && typeof operation.keepInside !== "boolean")
    throw new Error(`keepInside must be true (clear only the background joined to the picture's edge, so a card's fill and details stay opaque) or false (default), not ${JSON.stringify(operation.keepInside)}.`);
}

// [[x%, y%], …] of the clip's own picture, 1 to 8 points.
function checkPoints(name, value) {
  const point = (item) => Array.isArray(item) && item.length === 2 && item.every((part) => typeof part === "number" && part >= 0 && part <= 100);
  if (!(Array.isArray(value) && value.length >= 1 && value.length <= 8 && value.every(point)))
    throw new Error(`${name} must be 1 to 8 points [x, y] in % of the clip's own picture (0 to 100, from its top left; look mode:"source" shows the grid), not ${JSON.stringify(value)}.`);
}

// at, dur and until are the copy's own span in scene seconds ("cue:<name>" for at and until): it
// shows from at (default the layer's own Show) for dur, or until until (default the scene's end).
function cutOutSpan(operation, document) {
  for (const field of ["at", "until"]) {
    let value = operation[field];
    if (value === undefined) continue;
    if (typeof value === "string" && /^cue:/.test(value)) {
      const cue = (document?.cues ?? []).find((entry) => entry.name === value.slice(4));
      if (!cue) throw new Error(`${field} ${JSON.stringify(value)}: there is no cue "${value.slice(4)}"${document?.cues?.length ? "" : " (set_cue {name, at} makes one)"}.`);
      operation[field] = value = cue.time;
    }
    if (!(typeof value === "number" && Number.isFinite(value) && value >= 0 && value <= 86400))
      throw new Error(`${field} must be scene seconds (0 or more) or "cue:<name>", not ${JSON.stringify(value)}.`);
  }
  if (operation.dur !== undefined && !(typeof operation.dur === "number" && operation.dur > 0 && operation.dur <= 86400))
    throw new Error(`dur must be seconds above 0 (how long the copy shows), not ${JSON.stringify(operation.dur)}.`);
  if (operation.dur !== undefined && operation.until !== undefined) throw new Error("cut_out takes dur (how long the copy shows) or until (when it hides), not both.");
  if (operation.until !== undefined && operation.at !== undefined && operation.until <= operation.at)
    throw new Error(`until (${operation.until} s) must be after at (${operation.at} s): the copy shows from at until until.`);
}

// A cut-out of the same layer and output made earlier with another engine is replaced by the
// new one when engine is given (it keeps the old one's place, ID and name).
function replacedCutOut(operation, document) {
  if (!operation.engine || operation.engine === "auto" || (operation.output ?? "subject") === "outline") return;
  const scene = document?.scenes?.find((item) => item.id === operation.sceneId);
  const source = scene?.layers.find((item) => item.id === operation.layerId);
  const old = source && scene.layers.find((item) => item.cutoutOf === source.id && !item.cutoutFor && (item.cutoutOutput ?? "subject") === (operation.output ?? "subject")
    && typeof item.cutoutEngine === "string" && item.cutoutEngine !== operation.engine && item.parentId === source.parentId);
  if (old) Object.assign(operation, { replaces: old.id, replacesName: old.name, replacesEngine: old.cutoutEngine });
}

function checkCutOut(operation, { resolver, document, idFromName }) {
  checkAllowedFields(operation, CUTOUT_FIELDS,
    'layer, output, engine, grow, feather, color, invert, points, exclude, time, above, behind, name, refine, fillHoles, openEdges, edge, at, dur, until, for output "outline" width, step and detail, and for engine "color" keepInside',
    ["output", "engine", "grow", "feather", "color", "invert", "points", "exclude", "time", "above", "behind", "name", "refine", "fillHoles", "openEdges", "edge", "width", "step", "detail", "at", "dur", "until", "keepInside"]);
  if (operation.engine === "color") return checkClearBackground(operation);
  if (operation.keepInside !== undefined) throw new Error('keepInside is for engine "color" (clearing an image\'s flat background).');
  cutOutSpan(operation, document);
  if (operation.edge !== undefined && !["auto", "crisp", "soft"].includes(operation.edge))
    throw Object.assign(new Error(`edge must be "auto" (default for a subject: crisp on drawn footage, soft on camera footage), "crisp" or "soft", not ${JSON.stringify(operation.edge)}.`), { suggestions: closest(String(operation.edge), ["auto", "crisp", "soft"]) });
  if (operation.refine !== undefined && !(typeof operation.refine === "boolean" || (typeof operation.refine === "number" && operation.refine >= 0 && operation.refine <= 40)))
    throw new Error(`refine must be true (default: the edge smoothed along the picture's own edges), false (Vision's edge as found) or a radius from 0 to 40 pixels, not ${JSON.stringify(operation.refine)}.`);
  if (operation.fillHoles !== undefined && typeof operation.fillHoles !== "boolean")
    throw new Error(`fillHoles must be true (default: small holes inside the subject are filled) or false, not ${JSON.stringify(operation.fillHoles)}.`);
  if (operation.openEdges !== undefined && !(["fade", "keep", "extend"].includes(operation.openEdges) || (typeof operation.openEdges === "number" && operation.openEdges >= 0 && operation.openEdges <= 400)))
    throw new Error(`openEdges must be "extend" (a subject's default: it reaches the frame's edge where the clip cuts it), "fade" (a silhouette's or matte's default: it fades out there, so a glow skips that edge), "keep" or a fade width from 0 to 400 pixels, not ${JSON.stringify(operation.openEdges)}.`);
  if (typeof operation.layerId !== "string") throw new Error("cut_out needs layer: the video or image layer whose subject to cut out.");
  if (operation.behindText && (operation.output ?? "subject") !== "subject") throw new Error('behind puts a layer behind the subject, so it takes output "subject" (the default).');
  const output = operation.output ?? "subject";
  if (!CUTOUT_OUTPUTS.includes(output))
    throw Object.assign(new Error(`output must be ${CUTOUT_OUTPUTS.map((name) => `"${name}"`).join(", ")}, not ${JSON.stringify(operation.output)}.`), { suggestions: closest(String(operation.output), CUTOUT_OUTPUTS) });
  if (operation.engine !== undefined && !CUT_OUT_ENGINES.includes(operation.engine))
    throw Object.assign(new Error(`engine must be ${CUT_OUT_ENGINES.map((name) => `"${name}"`).join(", ")}, not ${JSON.stringify(operation.engine)}.`), { suggestions: closest(String(operation.engine), CUT_OUT_ENGINES) });
  if (operation.grow !== undefined && !(typeof operation.grow === "number" && Math.abs(operation.grow) <= 100))
    throw new Error(`grow must be a number of pixels from -100 to 100 (positive makes the subject bigger), not ${JSON.stringify(operation.grow)}.`);
  if (operation.feather !== undefined && !(typeof operation.feather === "number" && operation.feather >= 0 && operation.feather <= 200))
    throw new Error(`feather must be a number of pixels from 0 to 200 (how wide the soft edge is), not ${JSON.stringify(operation.feather)}.`);
  if (operation.color !== undefined) {
    if (output !== "silhouette" && output !== "outline") throw new Error('color is the color of output "silhouette" or "outline"; the subject keeps its own colors and a matte is white on black.');
    if (typeof operation.color !== "string" || !/^#(?:[0-9a-f]{3}|[0-9a-f]{6})$/i.test(operation.color))
      throw new Error(`color must be an opaque hex color such as "#ffffff", not ${JSON.stringify(operation.color)} (fade the layer with opacity).`);
  }
  // outline: a path layer of the matte's own edge (cutout-operation.mjs): width is its stroke in px,
  // step the frames between traced shapes, detail the points of each shape.
  for (const [field, low, high, whole] of [["width", 0.5, 200, false], ["step", 1, 60, true], ["detail", 24, 600, true]]) {
    if (operation[field] === undefined) continue;
    if (output !== "outline") throw new Error(`${field} is for output "outline" (the subject's outline as a vector path).`);
    if (!(typeof operation[field] === "number" && operation[field] >= low && operation[field] <= high && (!whole || Number.isInteger(operation[field]))))
      throw new Error(`${field} must be ${whole ? "a whole number" : "a number"} from ${low} to ${high}, not ${JSON.stringify(operation[field])}.`);
  }
  if (output === "outline") for (const field of ["grow", "feather", "invert", "openEdges", "edge"]) if (operation[field] !== undefined)
    throw new Error(`${field} does not apply to output "outline": it traces the matte's own edge (refine and fillHoles clean that edge first).`);
  if (operation.invert !== undefined) {
    if (output !== "matte") throw new Error('invert is for output "matte" (black subject on white, so a mask shows everything but the subject).');
    if (typeof operation.invert !== "boolean") throw new Error(`invert must be true or false, not ${JSON.stringify(operation.invert)}.`);
  }
  if (operation.points !== undefined) {
    checkPoints("points", operation.points);
    if (operation.engine === "person") throw new Error('points pick among the objects the subject engine finds; leave engine out or send engine:"subject".');
  }
  for (const field of ["exclude", "time"]) if (operation[field] !== undefined && operation.points === undefined)
    throw new Error(`${field} goes with points: points name the objects to keep, exclude the ones to drop and time the moment they are pointed at.`);
  if (operation.exclude !== undefined) checkPoints("exclude", operation.exclude);
  if (operation.time !== undefined && !(typeof operation.time === "number" && operation.time >= 0 && operation.time <= 86400))
    throw new Error(`time must be seconds into the clip's file (0 or more) where points are measured, not ${JSON.stringify(operation.time)}.`);
  if (operation.name !== undefined && !(typeof operation.name === "string" && operation.name.trim() && operation.name.length <= 200))
    throw new Error("name must be a name of 1 to 200 characters for the new layer.");
  const layerName = resolver.nameOf("layer", operation.layerId) ?? operation.layerId;
  const base = layerName.replace(/\.(?:mp4|webm|mov|png|jpe?g|webp|gif)$/i, "") || layerName;
  // engine given and an older cut-out of this layer made with the other engine: this one takes its
  // place, ID and (unless name is given) name, so every layer that points at it keeps working.
  replacedCutOut(operation, document);
  operation.cutoutName = (operation.name ?? operation.replacesName ?? `${base}-${output}`).slice(0, 200);
  delete operation.name;
  operation.cutoutId = operation.replaces ?? (idFromName(operation.cutoutName, "layer", resolver) || randomUUID());
}

const SPECIAL_CHECKS = {
  isolate_voice: checkIsolateVoice,
  cut_out: checkCutOut,
  cut_speech: checkCutSpeech,
  place_broll: checkPlaceBroll,
  keep_line: checkKeepLine,
  place_sounds: checkPlaceSounds,
  song_move: checkSongMove,
  color_filter: checkColorFilter,
  sync_clips: checkSyncClips,
  match_color: checkMatchColor,
  track: checkTrackOrPin,
  pin: checkTrackOrPin,
  stabilize: checkStabilize,
};

/** Runs the op-specific pre-flight validation if `type` has one. */
export function checkSpecialOperation(operation, context) {
  SPECIAL_CHECKS[operation.type]?.(operation, context);
}
