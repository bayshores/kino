// The mistakes agents make most often on their first try, and what happens to each.
//
// A mistake whose meaning is clear is fixed here and named in the receipt's `fixed` list, so the
// agent learns the right form without spending a turn: a nested add_layer {layer:{…}}, a layer
// type such as "shape", an op such as add_text, a color:"#fff" on a layer, "48px", "2s",
// opacity 50, an animation without kind, or a property preset ("move") given the values to
// reach. A mistake whose meaning is not clear is refused with one short op that works
// (`example`), built from what the agent sent where possible.
//
// translate.mjs calls these before it renames short fields and resolves names:
// - reshapeOperation(raw): op names and add_layer shapes, and one op for several layers
// - fixOperation(operation): add_animation, update_scene, set_font, a missing layer, …
// - fixLayerProperties(properties): property names, units and words such as "bold"
// - timeFromText, gradientFromCss, bezierFromCss: values inside any operation
import { createLayer } from "../../engine/model.js";
import { closest } from "./refs.mjs";
import { isRecord } from "../../engine/numbers.js";
import {
  PRESET_LAYER, PRESET_SAMPLE_TO, PRESET_VALUE_KEYS, fixAddAnimation, fixUpdateAnimation,
  isPreset, mistake, presetExample, presetFromWord, timeFromText,
} from "./common-mistakes-animation.mjs";

export { PRESET_LAYER, PRESET_SAMPLE_TO, PRESET_VALUE_KEYS, mistake, presetFromWord, timeFromText };

export const LAYER_TYPES = Object.freeze(["rectangle", "ellipse", "star", "path", "text", "image", "video", "audio", "group", "script"]);

const quote = (value) => JSON.stringify(value);

// ---- op names and shapes --------------------------------------------------------------------
// Op names agents guess, and the op (and layer type) each stands for.
const OP_ALIASES = {
  add_text: ["add_layer", "text"], add_title: ["add_layer", "text"], add_label: ["add_layer", "text"],
  add_rectangle: ["add_layer", "rectangle"], add_rect: ["add_layer", "rectangle"], add_box: ["add_layer", "rectangle"],
  add_shape: ["add_layer", "rectangle"], add_square: ["add_layer", "rectangle"],
  add_ellipse: ["add_layer", "ellipse"], add_circle: ["add_layer", "ellipse"], add_oval: ["add_layer", "ellipse"],
  add_star: ["add_layer", "star"], add_path: ["add_layer", "path"], add_line: ["add_layer", "path"],
  add_image: ["add_layer", "image"], add_picture: ["add_layer", "image"], add_photo: ["add_layer", "image"], add_logo: ["add_layer", "image"],
  add_video: ["add_layer", "video"], add_audio: ["add_layer", "audio"], add_music: ["add_layer", "audio"], add_sound: ["add_layer", "audio"],
  add_group: ["add_layer", "group"], create_layer: ["add_layer"], new_layer: ["add_layer"],
  animate: ["add_animation"], add_anim: ["add_animation"], create_animation: ["add_animation"],
  edit_layer: ["update_layer"], modify_layer: ["update_layer"], change_layer: ["update_layer"], set_layer: ["update_layer"],
  set_text: ["update_layer"], update_text: ["update_layer"], edit_text: ["update_layer"],
  remove_layer: ["delete_layer"], delete_layers: ["delete_layer"], remove_layers: ["delete_layer"],
  edit_animation: ["update_animation"], modify_animation: ["update_animation"], remove_animation: ["delete_animation"],
  create_scene: ["add_scene"], new_scene: ["add_scene"], remove_scene: ["delete_scene"], edit_scene: ["update_scene"],
  cutout: ["cut_out"], remove_background: ["cut_out"], remove_bg: ["cut_out"], isolate_subject: ["cut_out"],
  generate_captions: ["add_captions"], auto_captions: ["add_captions"], add_subtitles: ["add_captions"], set_scene: ["update_scene"],
  duplicate_layer: ["duplicate_layers"], duplicate: ["duplicate_layers"], copy_layer: ["duplicate_layers"],
};

// Words agents use for a layer type.
const TYPE_WORDS = {
  rectangle: ["rect", "box", "square", "shape", "card", "panel", "block", "bar", "button", "background", "bg"],
  ellipse: ["circle", "oval", "dot", "ring", "disc", "disk"],
  text: ["txt", "textbox", "label", "title", "heading", "caption", "paragraph", "string"],
  image: ["img", "picture", "photo", "logo", "icon", "bitmap", "png", "jpg", "jpeg", "gif"],
  video: ["movie", "clip", "mp4", "film"],
  audio: ["sound", "music", "voice", "mp3", "wav", "song", "track"],
  group: ["frame", "container", "folder"],
  path: ["line", "vector", "curve", "bezier", "polyline"],
  star: ["polygon"],
};
const TYPE_BY_WORD = new Map(Object.entries(TYPE_WORDS).flatMap(([type, words]) => [[type, type], ...words.map((word) => [word, type])]));

/** The layer type a word stands for ("shape" → rectangle), or null. */
export function layerTypeFromWord(word) {
  return typeof word === "string" ? TYPE_BY_WORD.get(word.trim().toLowerCase()) ?? null : null;
}

// The layer type a media file's extension suggests.
function typeFromSource(src) {
  const extension = /\.([a-z0-9]+)(?:[?#].*)?$/i.exec(String(src ?? ""))?.[1]?.toLowerCase();
  if (["png", "jpg", "jpeg", "gif", "webp", "svg", "avif", "heic"].includes(extension)) return "image";
  if (["mp4", "mov", "webm", "m4v", "mkv"].includes(extension)) return "video";
  if (["mp3", "wav", "m4a", "aac", "ogg", "flac", "opus"].includes(extension)) return "audio";
  return null;
}

// Ops that take one layer; given a list of layers, they become one op per layer.
const ONE_LAYER_OPS = new Set(["delete_layer", "add_animation", "convert_to_shape", "outline_text", "ungroup_layer", "remove_mask", "detach_component"]);
// Ops whose layers are a list.
const LIST_OPS = new Set(["place", "align", "distribute", "stack", "fit", "duplicate_layers", "multi_transform", "apply_text_effect",
  "copy_layers", "copy_animations", "update_layers", "set_layer_flags", "align_layers", "group_layers", "create_mask", "move_layers"]);

/**
 * The op a guessed name stands for, for `library {topic:"op", name}`: addLayer → add_layer,
 * add_text → add_layer (layerType text), move or fade (animation presets) → add_animation.
 * Returns {type, layerType?, preset?} or null.
 */
export function opFromWord(word, knownOps = []) {
  if (typeof word !== "string" || knownOps.includes(word)) return null;
  const snake = word.trim().replace(/([a-z0-9])([A-Z])/g, "$1_$2").toLowerCase().replace(/[\s-]+/g, "_");
  if (OP_ALIASES[snake]) return { type: OP_ALIASES[snake][0], layerType: OP_ALIASES[snake][1] };
  if (knownOps.includes(snake)) return { type: snake };
  const preset = isPreset(word) ? { preset: word } : presetFromWord(word);
  return preset ? { type: "add_animation", preset: preset.preset } : null;
}

/**
 * Fixes the shape of one operation before anything else reads it. Returns the operation, or a
 * list of operations when one op was sent for several layers. Never throws.
 */
export function reshapeOperation(raw, fixes, knownOps = []) {
  if (!isRecord(raw)) return raw;
  let operation = { ...raw };
  const key = operation.op !== undefined ? "op" : "type";
  const name = operation[key];
  if (typeof name === "string" && !knownOps.includes(name)) {
    // addLayer, "add-layer" and "Add Layer" are add_layer.
    const snake = name.trim().replace(/([a-z0-9])([A-Z])/g, "$1_$2").toLowerCase().replace(/[\s-]+/g, "_");
    const alias = OP_ALIASES[snake];
    if (alias) {
      operation[key] = alias[0];
      const layerType = alias[1];
      if (layerType && operation.layerType === undefined && (key === "type" || operation.type === undefined)) operation.layerType = layerType;
      fixes.push(`op ${name} → ${alias[0]}${layerType ? ` (layerType ${layerType})` : ""}`);
    } else if (snake !== name && knownOps.includes(snake)) {
      operation[key] = snake;
      fixes.push(`op ${name} → ${snake}`);
    }
    // move_layer {x, y} moves the layer on the canvas: that is update_layer.
    if (operation[key] === "move_layer" && ["x", "y", "properties"].some((field) => operation[field] !== undefined)) {
      operation[key] = "update_layer";
      fixes.push("op move_layer → update_layer");
    }
  }
  const type = operation.op ?? operation.type;
  if (type === "add_layer") operation = reshapeAddLayer(operation, fixes);
  if (type === "update_layer" && Array.isArray(operation.layers ?? operation.layerIds) && operation.layer === undefined && operation.layerId === undefined) {
    operation[operation.op !== undefined ? "op" : "type"] = "update_layers";
    fixes.push("update_layer with layers → update_layers");
  }
  // place {layer:"logo"}: ops that take a list of layers take a list of one.
  if (LIST_OPS.has(type) && typeof operation.layer === "string" && operation.layers === undefined && operation.layerIds === undefined) {
    operation.layers = [operation.layer];
    delete operation.layer;
    fixes.push("layer → layers [ … ]");
  }
  const list = operation.layers ?? operation.layerIds;
  if (ONE_LAYER_OPS.has(type) && Array.isArray(list) && list.length > 0 && operation.layer === undefined && operation.layerId === undefined
    && !(type === "add_animation" && (operation.id !== undefined || operation.animation?.id !== undefined))) {
    const { layers, layerIds, ...rest } = operation;
    fixes.push(`${type} {layers:[${list.length}]} → ${list.length} ${type} ops`);
    return list.map((layer) => ({ ...rest, layer }));
  }
  return operation;
}

function reshapeAddLayer(raw, fixes) {
  let operation = raw;
  // {op:"add_layer", layer:{type, name, properties}}: the layer's fields belong to the op.
  if (isRecord(operation.layer)) {
    const { layer, ...rest } = operation;
    const { type, layerType, properties, animations, ...fields } = layer;
    operation = { ...fields, ...rest };
    if (layerType ?? type) operation.layerType ??= layerType ?? type;
    if (properties !== undefined) operation.properties = { ...(isRecord(properties) ? properties : {}), ...(operation.properties ?? {}) };
    if (animations !== undefined && operation.animations === undefined) operation.animations = animations;
    fixes.push("layer:{…} → add_layer fields");
  } else if (typeof operation.layer === "string" && operation.name === undefined && operation.properties?.name === undefined) {
    // On add_layer, layer:"title" names the new layer.
    operation = { ...operation, name: operation.layer };
    delete operation.layer;
    fixes.push("layer → name");
  }
  // {op:"add_layer", type:"rect"}: here type is the layer type.
  if (operation.op !== undefined && operation.type !== undefined && operation.type !== operation.op && operation.layerType === undefined) {
    const word = layerTypeFromWord(operation.type);
    if (word) {
      operation = { ...operation, layerType: operation.type };
      delete operation.type;
      fixes.push("type → layerType");
    }
  }
  const word = layerTypeFromWord(operation.layerType);
  if (word && word !== operation.layerType) {
    fixes.push(`layerType ${quote(operation.layerType)} → ${word}`);
    operation = { ...operation, layerType: word };
  }
  // animations: {…} is a list of one; animation: {…} is the same.
  if (isRecord(operation.animations)) {
    operation = { ...operation, animations: [operation.animations] };
    fixes.push("animations {…} → [{…}]");
  }
  if (isRecord(operation.animation) && operation.animations === undefined) {
    const { animation, ...rest } = operation;
    operation = { ...rest, animations: [animation] };
    fixes.push("animation → animations [ … ]");
  }
  return operation;
}

// ---- layer properties -----------------------------------------------------------------------
const SAMPLE_LAYER = createLayer("rectangle");
// Layer fields that hold a number, such as x, fontSize and opacity.
const NUMBER_FIELDS = new Set(Object.keys(SAMPLE_LAYER).filter((key) => typeof SAMPLE_LAYER[key] === "number"));
const FONT_WEIGHTS = { thin: 100, hairline: 100, extralight: 200, ultralight: 200, light: 300, normal: 400, regular: 400, book: 400,
  medium: 500, semibold: 600, demibold: 600, bold: 700, extrabold: 800, ultrabold: 800, black: 900, heavy: 900 };
const TEXT_ALIGN = { middle: "center", centre: "center", centered: "center", centred: "center", mid: "center", start: "left", end: "right" };
const VERTICAL_ALIGN = { center: "middle", centre: "middle", centered: "middle", start: "top", end: "bottom" };
// Other names for layer fields: [the agent's name, the field, which layers (null: any)]. Each
// "color" name is also taken spelled "colour" (colour, textColour, …).
const COLOR_ALIASES = [
  ["color", "fill", null], ["textColor", "fill", null], ["fontColor", "fill", null], ["fillColor", "fill", null],
  ["backgroundColor", "fill", "shape"], ["bgColor", "fill", "shape"],
  ["borderColor", "stroke", null], ["strokeColor", "stroke", null]];
const PROPERTY_ALIASES = [
  ...COLOR_ALIASES, ...COLOR_ALIASES.map(([alias, field, which]) => [alias.replace("olor", "olour"), field, which]),
  ["borderWidth", "strokeWidth", null],
  // A rectangle's font or align draws nothing (and align there more likely means align_layers):
  // these are read only on text layers, and refused on others with what to send instead.
  ["font", "fontFamily", "text"], ["fontName", "fontFamily", "text"], ["family", "fontFamily", "text"], ["fontface", "fontFamily", "text"],
  ["weight", "fontWeight", "text"], ["align", "textAlign", "text"], ["textAlignment", "textAlign", "text"], ["lineSpacing", "lineHeight", "text"],
  ["content", "text", "text"], ["value", "text", "text"], ["label", "text", "text"], ["string", "text", "text"],
  ["angle", "rotation", null], ["rotate", "rotation", null], ["alpha", "opacity", null],
  // CSS and canvas words for the top-left corner (left 200 was "Did you mean text, log, axes?").
  ["left", "x", null], ["top", "y", null],
  ["url", "src", "media"], ["source", "src", "media"], ["file", "src", "media"], ["image", "src", "media"],
  // Play, in other editors' words: where in the file it starts (mediaOffset, file seconds), when
  // in the scene it starts (mediaStart, scene seconds) and how long it plays (mediaDuration).
  ["trimStart", "mediaOffset", "media"], ["trimIn", "mediaOffset", "media"], ["inPoint", "mediaOffset", "media"],
  ["sourceStart", "mediaOffset", "media"], ["sourceOffset", "mediaOffset", "media"], ["startFrom", "mediaOffset", "media"],
  ["startTime", "mediaStart", "media"], ["playStart", "mediaStart", "media"],
  ["playDuration", "mediaDuration", "media"], ["clipDuration", "mediaDuration", "media"],
];
const SHAPES = new Set(["rectangle", "ellipse", "star", "path"]);
const MEDIA = new Set(["image", "video", "audio"]);
const aliasFits = (which, layerType) => which === null || layerType === undefined
  || (which === "shape" ? SHAPES.has(layerType) : which === "media" ? MEDIA.has(layerType) : which === layerType);

// Names edit splits into two layer fields (fixLayerProperties), and the names of their parts in
// a {…} value: position [x, y] or {x, y} is x and y, scale [x, y] or {x, y} is scaleX and scaleY,
// and so on. One number: size on a text layer is its fontSize, and scale sets both.
const PAIR_ALIASES = {
  position: { fields: ["x", "y"], parts: { x: "x", y: "y" } },
  size: { fields: ["width", "height"], parts: { width: "width", height: "height" } },
  dimensions: { fields: ["width", "height"], parts: { width: "width", height: "height" } },
  scale: { fields: ["scaleX", "scaleY"], parts: { x: "scaleX", y: "scaleY", scaleX: "scaleX", scaleY: "scaleY" } },
};

/**
 * How edit reads `name` when it stands for two layer fields, or null: `fields` are the two
 * (size → [width, height]); `parts` maps each name a {…} value or inspect's name.part may use to
 * its field (size.width → width, scale.x → scaleX); `number` is what one number sets on a layer
 * of `layerType` (size on text → [fontSize], scale → [scaleX, scaleY]), empty when it is refused.
 * inspect's `fields` uses it, so name.part points where edit does.
 */
export function layerFieldPair(name, layerType) {
  if (!Object.hasOwn(PAIR_ALIASES, name)) return null;
  const { fields, parts } = PAIR_ALIASES[name];
  const number = name === "scale" ? fields : name === "size" && layerType === "text" ? ["fontSize"] : [];
  return { fields, parts, number };
}

/**
 * The layer fields another name stands for on a layer of `layerType`, as edit reads it:
 * color, colour → [fill]; font → [fontFamily]; position → [x, y]; size → [width, height] (see
 * layerFieldPair for one number). Empty when it is no other name. inspect's `fields` uses it, so
 * it points where edit does.
 */
export function layerFieldAliases(name, layerType) {
  const found = PROPERTY_ALIASES.find(([alias, , which]) => alias === name && aliasFits(which, layerType));
  if (found) return [found[1]];
  return layerFieldPair(name, layerType)?.fields ?? [];
}

/** Whether edit reads `name` as another name for a layer field on some kind of layer. */
export const isLayerFieldAlias = (name) => PROPERTY_ALIASES.some(([alias]) => alias === name) || Object.hasOwn(PAIR_ALIASES, name);

// The refusal for another name of a field that only text or media layers use, sent for a layer
// of another type: `align` on a rectangle saved textAlign, which draws nothing there.
function aliasMisfit(alias, field, which, { layerType, layerName }) {
  const kinds = which === "media" ? "image, video and audio layers" : `${which} layers`;
  const a = /^[aeiou]/.test(layerType) ? "an" : "a";
  const layer = `${layerName ? quote(layerName) : "this layer"} is ${a} ${layerType}`;
  const lineUp = field === "textAlign" ? ` To line a layer up with the scene (or several with each other), use align_layers: ${quote({ op: "align_layers", layers: [layerName ?? "<layer>"], align: "center" })}.` : "";
  const example = field === "textAlign" ? { op: "align_layers", layers: [layerName ?? "<layer>"], align: "center" } : null;
  // Without align_layers there is no op to show: the usual update_layer example sets a font size.
  return Object.assign(mistake(`${quote(alias)} is ${field}, which only ${kinds} use; ${layer}.${lineUp}`, example), example ? {} : { noExample: true });
}

// A number written with a unit a layer field does not use ("48px", "45deg", "0.5turn").
function numberFromText(value, field) {
  if (typeof value !== "string") return null;
  const match = /^\s*(-?\d*\.?\d+)\s*(px|pt|deg|°|turns?|rad)?\s*$/i.exec(value);
  if (!match) return null;
  const number = Number(match[1]);
  const unit = (match[2] ?? "").toLowerCase();
  if (unit.startsWith("turn")) return field === "rotation" ? number * 360 : null;
  if (unit === "rad") return field === "rotation" ? Math.round(number * 180 / Math.PI * 1000) / 1000 : null;
  return number;
}

/**
 * Fixes the names and values of layer properties in place: color → fill, "48px" → 48,
 * opacity 50 → 0.5, fontWeight "bold" → 700, position {x, y} → x and y, and so on. `scene` is
 * the operation's scene ({width, height}) when known; `layerType` the layer's type when known.
 * Throws a mistake (with an example) for a value whose meaning is not clear, such as x "50%".
 */
// /Users/…, ~/…, ./…, file://… and C:\… are files on this computer; /api/media/… and URLs are not.
const isLocalPath = (text) => /^(file:\/\/|~\/|\.\.?\/|[A-Za-z]:[\\/])/.test(text) || (text.startsWith("/") && !text.startsWith("/api/") && !text.startsWith("//"));

// The part names in a size, position or scale {…} that mean its first or second field: w and
// width, h and height (size {w:500, h:90} is width 500, height 90).
const STRAY_FIRST = /^(w|wide|width|horizontal|sx|left)$/i;
const STRAY_SECOND = /^(h|high|height|vertical|sy|top)$/i;

export function fixLayerProperties(properties, fixes, { layerType, scene, layerName, known, exampleOp } = {}) {
  if (!isRecord(properties)) return properties;
  const next = { ...properties };
  const set = (field, value, note) => {
    next[field] = value;
    fixes.push(note);
  };
  // CSS and snake_case spellings of a field: font-size, font_size, letter-spacing → fontSize, ….
  for (const key of Object.keys(next)) {
    if (!/[-_]/.test(key) || known?.has(key)) continue;
    const camel = key.toLowerCase().replace(/[-_]+([a-z0-9])/g, (_, letter) => letter.toUpperCase());
    if (camel === key || next[camel] !== undefined || !(known?.has(camel) || NUMBER_FIELDS.has(camel) || isLayerFieldAlias(camel))) continue;
    set(camel, next[key], `${key} → ${camel}`);
    delete next[key];
  }
  // "logo.png." or "/api/media/….png," (a sentence's full stop or comma): the address without it.
  if (typeof next.src === "string") {
    const trimmed = next.src.trim().replace(/[.,;:!?]+$/, "");
    if (trimmed !== next.src && (/\.[A-Za-z0-9]{2,5}$/.test(trimmed) || trimmed.startsWith("/api/media/")))
      set("src", trimmed, `src ${quote(next.src)} → ${quote(trimmed)}`);
  }
  // A file on this computer is imported first; src is the address import answers (/api/media/…).
  if (typeof next.src === "string" && isLocalPath(next.src)) {
    const file = next.src.replace(/^file:\/\//, "");
    throw mistake(`src is the address project import answers, not a file on this computer: send project {action:"import", file:${quote(file)}} first, then use the src it answers.`, null);
  }
  // Media layers draw only imported files (/api/media/…) and embedded images (data:…): a bare
  // file name or a web address would render empty. An empty src is refused in translate.mjs
  // (checkMediaSource), which says the layer needs a file.
  if (typeof next.src === "string" && next.src.trim() && MEDIA.has(layerType) && !/^(\/api\/media\/|data:)/i.test(next.src)) {
    const web = /^https?:\/\//i.test(next.src);
    throw mistake(web
      ? `src ${quote(next.src)} is on the web; kino draws only imported files. Save the file on this computer, send project {action:"import", file:"<its path>"}, then use the src it answers (/api/media/…).`
      : `src ${quote(next.src)} is not an imported file. Send project {action:"import", file:"<path to ${next.src}>"} first and use the src it answers (/api/media/…); library {topic:"media", search:${quote(next.src)}} lists files already imported.`, null);
  }
  // A star or path has no radius; its sharp corners round with roundCorners (shapeModifiers.js).
  if ((layerType === "star" || layerType === "path") && typeof next.radius === "number" && next.roundCorners === undefined) {
    set("roundCorners", next.radius, `radius → roundCorners (a ${layerType} rounds its corners with roundCorners)`);
    delete next.radius;
  }
  for (const [alias, field, which] of PROPERTY_ALIASES) {
    if (next[alias] === undefined || known?.has(alias)) continue;
    if (!aliasFits(which, layerType)) {
      if (which === "text" || which === "media") throw aliasMisfit(alias, field, which, { layerType, layerName });
      continue;
    }
    if (next[field] === undefined) set(field, next[alias], `${alias} → ${field}`);
    delete next[alias];
  }
  // position {x, y} or [x, y]; size {width, height} or [width, height]; scale {x, y} or [x, y]
  // (layerFieldPair). One number: size on text is its font size, and scale sets both.
  for (const alias of Object.keys(PAIR_ALIASES)) {
    if (next[alias] === undefined || known?.has(alias)) continue;
    const { fields: [a, b], parts, number } = layerFieldPair(alias, layerType);
    const value = next[alias];
    // The fields sent beside it with other values: {size:{width:500}, width:300} kept 300 and
    // said size was mapped. Two values for one field are refused, naming both.
    const clash = (values) => {
      const both = Object.entries(values).filter(([field, part]) => next[field] !== undefined && part !== undefined && quote(next[field]) !== quote(part));
      if (!both.length) return;
      const { [alias]: _alias, ...rest } = next;
      const names = both.map(([field, part]) => `${quote(alias)} sets ${field} ${quote(part)}, and ${field} ${quote(next[field])} was sent too`);
      const example = exampleOp?.({ ...values, ...rest });
      throw Object.assign(mistake(`${names.join("; ")}. One field takes one value, so nothing was saved: send ${both.map(([field]) => field).join(" and ")} once${example ? `, such as ${quote(example)}` : ""}.`, example ?? null), example ? {} : { noExample: true });
    };
    if (typeof value === "number" && number.length) {
      clash(Object.fromEntries(number.map((field) => [field, value])));
      for (const field of number) if (next[field] === undefined) next[field] = value;
      delete next[alias];
      fixes.push(`${alias} → ${number.join(", ")}`);
      continue;
    }
    // {w, h} named no part and was taken as "size → width, height", saving nothing.
    const stray = isRecord(value) ? Object.keys(value).filter((key) => !Object.hasOwn(parts, key)) : [];
    const values = Array.isArray(value) && value.length === 2 ? { [a]: value[0], [b]: value[1] }
      : isRecord(value) && Object.keys(value).length && !stray.length ? Object.fromEntries(Object.entries(value).map(([key, part]) => [parts[key], part])) : null;
    // size 60 on a rectangle was refused as "not a layer property. Did you mean fill, id, name?"
    if (!values) {
      const on = layerType ? ` on ${/^[aeiou]/.test(layerType) ? "an" : "a"} ${layerType}` : "";
      const both = a === "x" ? [100, 200] : alias === "scale" ? [1.2, 0.8] : [300, 120];
      const [first, second] = Object.keys(parts);
      const names = stray.map(quote);
      const strayText = stray.length ? ` ${names.length > 1 ? `${names.slice(0, -1).join(", ")} and ${names.at(-1)} are not parts` : `${names[0]} is not a part`} of it (${first} and ${second} are).` : "";
      // size {w:500, h:90}: the example sets the fields from the values sent (w is width, h height).
      const { [alias]: _alias, ...rest } = next;
      const mapped = Object.fromEntries(stray.map((key, index) => [STRAY_FIRST.test(key) ? a : STRAY_SECOND.test(key) ? b : stray.length === 2 ? [a, b][index] : null, value[key]])
        .filter(([field, part]) => field && typeof part === "number"));
      const example = Object.keys(mapped).length ? exampleOp?.({ ...rest, ...mapped }) : null;
      throw Object.assign(mistake(`${quote(alias)} is ${a} and ${b}${on}: give both, such as ${quote(alias)}:${quote(both)}${alias === "scale" ? " or one number for both" : ""}, or set ${a} and ${b} themselves${example ? ` (from what was sent: ${quote(mapped)})` : ""}.${strayText}${alias === "size" ? " On a text layer, one number is its fontSize." : ""}`, example ?? null), example ? {} : { noExample: true });
    }
    clash(values);
    delete next[alias];
    for (const field of [a, b]) if (values[field] !== undefined && next[field] === undefined) next[field] = values[field];
    fixes.push(`${alias} → ${a}, ${b}`);
  }
  if (next.bold !== undefined && !known?.has("bold")) {
    if (next.fontWeight === undefined) set("fontWeight", next.bold ? 700 : 400, `bold → fontWeight ${next.bold ? 700 : 400}`);
    delete next.bold;
  }
  if (next.italic !== undefined && !known?.has("italic")) {
    if (next.fontStyle === undefined) set("fontStyle", next.italic ? "italic" : "normal", `italic → fontStyle ${next.italic ? "italic" : "normal"}`);
    delete next.italic;
  }
  if (typeof next.fontWeight === "string" && FONT_WEIGHTS[next.fontWeight.toLowerCase().replace(/[\s_-]/g, "")] !== undefined) {
    const weight = FONT_WEIGHTS[next.fontWeight.toLowerCase().replace(/[\s_-]/g, "")];
    set("fontWeight", weight, `fontWeight ${quote(next.fontWeight)} → ${weight}`);
  }
  if (typeof next.textAlign === "string" && TEXT_ALIGN[next.textAlign.toLowerCase()])
    set("textAlign", TEXT_ALIGN[next.textAlign.toLowerCase()], `textAlign ${quote(next.textAlign)} → ${TEXT_ALIGN[next.textAlign.toLowerCase()]}`);
  if (typeof next.verticalAlign === "string" && VERTICAL_ALIGN[next.verticalAlign.toLowerCase()])
    set("verticalAlign", VERTICAL_ALIGN[next.verticalAlign.toLowerCase()], `verticalAlign ${quote(next.verticalAlign)} → ${VERTICAL_ALIGN[next.verticalAlign.toLowerCase()]}`);
  for (const field of Object.keys(next)) {
    if (!NUMBER_FIELDS.has(field)) continue;
    const value = next[field];
    if (typeof value === "string" && /%\s*$/.test(value)) {
      next[field] = percentValue(field, value, { scene, layerName });
      fixes.push(`${field} ${quote(value)} → ${next[field]}`);
      continue;
    }
    const number = numberFromText(value, field);
    if (number !== null) set(field, number, `${field} ${quote(value)} → ${number}`);
  }
  // A clip speed written "0.5x" or "2×".
  if (typeof next.mediaSpeed === "string" && /^\s*\d*\.?\d+\s*[x×]?\s*$/i.test(next.mediaSpeed)) {
    const speed = Number.parseFloat(next.mediaSpeed);
    set("mediaSpeed", speed, `mediaSpeed ${quote(next.mediaSpeed)} → ${speed}`);
  }
  // opacity is 0 to 1; 50 means 50 %.
  if (typeof next.opacity === "number" && next.opacity > 1 && next.opacity <= 100) set("opacity", next.opacity / 100, `opacity ${next.opacity} → ${next.opacity / 100}`);
  return next;
}

// "50%" of a field: opacity and scale are fractions, width and height a part of the scene. x and
// y are refused, because "50%" may mean the layer's left edge or its centre.
function percentValue(field, text, { scene, layerName }) {
  const number = Number.parseFloat(text);
  if (!Number.isFinite(number)) throw mistake(`${field} ${quote(text)} is not a number.`, null);
  if (["opacity", "scaleX", "scaleY", "volume", "sweep", "donut"].includes(field)) return number / 100;
  const across = field === "width" || field === "x" ? scene?.width : field === "height" || field === "y" ? scene?.height : null;
  if ((field === "width" || field === "height") && across) return Math.round(across * number / 100);
  if ((field === "x" || field === "y") && across) {
    const pixels = Math.round(across * number / 100);
    throw mistake(`${field} is pixels from the scene's ${field === "x" ? "left" : "top"} edge to the layer's ${field === "x" ? "left" : "top"} edge (${number}% of this scene is ${pixels}). To center a layer, add it without ${field}, then place it:`,
      { op: "place", layers: [layerName ?? "title"], slot: "center" });
  }
  throw mistake(`${field} takes a number, not ${quote(text)}.`, null);
}

// ---- colors ---------------------------------------------------------------------------------
const byte = (value) => Math.round(Math.min(255, Math.max(0, value))).toString(16).padStart(2, "0");

/** The hex color for hsl()/hsla() text, or null. */
export function hexFromHsl(text) {
  const match = /^hsla?\(\s*(-?[\d.]+)(?:deg)?\s*[,\s]\s*([\d.]+)%\s*[,\s]\s*([\d.]+)%\s*(?:[,/]\s*([\d.]+%?)\s*)?\)$/i.exec(text.trim());
  if (!match) return null;
  const hue = ((Number(match[1]) % 360) + 360) % 360 / 360;
  const saturation = Number(match[2]) / 100;
  const lightness = Number(match[3]) / 100;
  const alpha = match[4] === undefined ? 1 : match[4].endsWith("%") ? Number.parseFloat(match[4]) / 100 : Number(match[4]);
  const q = lightness < 0.5 ? lightness * (1 + saturation) : lightness + saturation - lightness * saturation;
  const p = 2 * lightness - q;
  const channel = (t) => {
    const k = t < 0 ? t + 1 : t > 1 ? t - 1 : t;
    if (k < 1 / 6) return p + (q - p) * 6 * k;
    if (k < 1 / 2) return q;
    if (k < 2 / 3) return p + (q - p) * (2 / 3 - k) * 6;
    return p;
  };
  return `#${byte(channel(hue + 1 / 3) * 255)}${byte(channel(hue) * 255)}${byte(channel(hue - 1 / 3) * 255)}${alpha >= 1 ? "" : byte(alpha * 255)}`;
}

const GRADIENT_EXAMPLE = { type: "linear", angle: 0, stops: [{ offset: 0, color: "#ff0000" }, { offset: 1, color: "#0000ff" }] };
const CSS_DIRECTIONS = { "to right": 90, "to left": 270, "to bottom": 180, "to top": 0, "to bottom right": 135, "to right bottom": 135,
  "to top right": 45, "to right top": 45, "to bottom left": 225, "to left bottom": 225, "to top left": 315, "to left top": 315 };

// Splits "a, b(c, d), e" at the top-level commas.
function splitTop(text) {
  const parts = [];
  let depth = 0, current = "";
  for (const character of text) {
    if (character === "(") depth += 1;
    if (character === ")") depth -= 1;
    if (character === "," && depth === 0) { parts.push(current.trim()); current = ""; } else current += character;
  }
  if (current.trim()) parts.push(current.trim());
  return parts;
}

/**
 * kino's gradient paint for CSS gradient text ("linear-gradient(90deg, #f00, #00f)"), or null
 * when the text is not a CSS gradient. `color` turns one CSS color into hex (or null). Throws a
 * mistake when the gradient cannot be read. kino measures a linear angle clockwise from
 * left-to-right, so CSS 90deg (to right) is 0 and CSS 180deg (to bottom) is 90.
 */
export function gradientFromCss(text, color, field = "fill") {
  const match = /^\s*(linear|radial)-gradient\((.*)\)\s*$/i.exec(text);
  if (!match) return null;
  const type = match[1].toLowerCase();
  const parts = splitTop(match[2]);
  let angle = 0;
  const readStop = (part) => {
    const stop = /^(.*?)(?:\s+(-?[\d.]+)%)?$/.exec(part);
    const text = stop[1].trim();
    return { color: color(text) ?? (/^#(?:[\da-f]{3,4}|[\da-f]{6}|[\da-f]{8})$/i.test(text) ? text.toLowerCase() : null), offset: stop[2] === undefined ? null : Number(stop[2]) / 100 };
  };
  if (type === "linear") {
    let cssAngle = 180; // CSS's default is "to bottom"
    const first = parts[0]?.toLowerCase().replace(/\s+/g, " ");
    const turned = /^-?[\d.]+(deg|turn|rad)?$/.test(first ?? "") ? numberFromText(first, "rotation") : null;
    if (turned !== null) { cssAngle = turned; parts.shift(); }
    else if (CSS_DIRECTIONS[first] !== undefined) { cssAngle = CSS_DIRECTIONS[first]; parts.shift(); }
    angle = (((cssAngle - 90) % 360) + 360) % 360;
  } else if (parts[0] && !readStop(parts[0]).color) parts.shift(); // "circle at center"
  const stops = parts.map(readStop);
  if (stops.length < 2 || stops.some((stop) => !stop.color))
    throw mistake(`${field} ${quote(text)}: a gradient is {type, angle, stops:[{offset, color}]} with hex colors.`, { op: "update_layer", layer: "card", properties: { [field]: GRADIENT_EXAMPLE } });
  stops.forEach((stop, index) => { stop.offset ??= Math.round(index / (stops.length - 1) * 1000) / 1000; });
  return { type, ...(type === "linear" ? { angle } : {}), stops: stops.map(({ offset, color: hex }) => ({ offset, color: hex })) };
}

/** [x1, y1, x2, y2] for CSS "cubic-bezier(a, b, c, d)", or null. */
export function bezierFromCss(text) {
  const match = /^\s*cubic-bezier\(\s*(-?[\d.]+)\s*,\s*(-?[\d.]+)\s*,\s*(-?[\d.]+)\s*,\s*(-?[\d.]+)\s*\)\s*$/i.exec(text);
  return match ? match.slice(1, 5).map(Number) : null;
}

// ---- other ops ------------------------------------------------------------------------------
const SCENE_FIELDS = ["name", "width", "height", "duration", "background", "backgroundEnabled", "backgroundAnimations", "aspectLocked",
  "canvasX", "canvasY", "componentPlayback", "rests", "drift", "finish", "letterbox"];
// Ops that change one layer and need to know which.
const NEEDS_LAYER = new Set(["update_layer", "delete_layer", "add_animation", "convert_to_shape", "outline_text", "ungroup_layer", "remove_mask", "reorder_layer",
  "detach_component", "set_component_overrides", "reset_component_overrides", "replace_media", "style_text_range", "detect_beats", "duck_audio", "fit_music"]);

// "1080x1920", "1080×1920", [1080, 1920] or {width, height}; or an aspect such as "9:16".
function sizeFromText(value) {
  if (Array.isArray(value) && value.length === 2 && value.every(Number.isFinite)) return { width: value[0], height: value[1] };
  if (isRecord(value) && Number.isFinite(value.width) && Number.isFinite(value.height)) return { width: value.width, height: value.height };
  const pixels = /^\s*(\d+)\s*[x×*,]\s*(\d+)\s*$/i.exec(String(value ?? ""));
  if (pixels) return { width: Number(pixels[1]), height: Number(pixels[2]) };
  const aspect = { "16:9": [1920, 1080], "9:16": [1080, 1920], "1:1": [1080, 1080], "4:5": [1080, 1350], "4:3": [1440, 1080], "3:4": [1080, 1440] };
  const ratio = aspect[String(value ?? "").replace(/\s/g, "")];
  return ratio ? { width: ratio[0], height: ratio[1] } : null;
}

/**
 * Fixes one operation in place after its short field names are renamed and before its layer
 * properties are checked. `context`: {resolver, layerRef, raw}. Throws a mistake (with an example)
 * when what was meant is not clear.
 */
export function fixOperation(operation, fixes, context) {
  const { resolver } = context;
  const type = operation.type;
  const layerExists = (ref) => { try { resolver.resolve(ref, "layer"); return true; } catch { return false; } };

  if (type === "add_animation") fixAddAnimation(operation, fixes, context);

  if (type === "add_layer") {
    const properties = isRecord(operation.properties) ? operation.properties : {};
    if (operation.layerType === undefined) {
      const text = properties.text ?? operation.text;
      const fromSource = typeFromSource(properties.src ?? operation.src);
      const code = properties.script ?? operation.script;
      const guess = typeof text === "string" ? "text" : typeof code === "string" ? "script" : fromSource;
      if (guess) {
        operation.layerType = guess;
        fixes.push(`layerType ${guess} (it has ${guess === "text" ? "text" : guess === "script" ? "script" : "src"})`);
      } else throw mistake(`add_layer needs layerType: ${LAYER_TYPES.join(", ")}.`, { op: "add_layer", layerType: "rectangle", name: "card",
        properties: { x: 160, y: 160, width: 400, height: 240, fill: "#ff5500" } });
    }
    if (!LAYER_TYPES.includes(operation.layerType)) {
      // A picture drawn by the agent's own code (canvas, shader, generative) is a script layer.
      const drawn = /^(?:canvas|code|js|javascript|shader|webgl|custom|generative|procedural|sketch)$/i.test(String(operation.layerType));
      const suggestions = drawn ? ["script"] : closest(String(operation.layerType), LAYER_TYPES);
      throw mistake(`layerType ${quote(operation.layerType)} is not a layer type: ${LAYER_TYPES.join(", ")}.${operation.layerType === "component" ? " A component is placed with insert_component." : ""}${drawn ? ' A picture drawn by your own code is layerType "script" (library topic:"op" name:"add_layer").' : ""}`,
        { op: "add_layer", layerType: suggestions[0], name: "card" }, suggestions);
    }
  }

  // update_layer {name:"box", properties} names the layer to change (properties.name renames it).
  if (["update_layer", "delete_layer", "convert_to_shape", "outline_text", "ungroup_layer", "reorder_layer"].includes(type) && operation.layerId === undefined) {
    for (const field of ["name", "id", "target", "element"]) {
      if (typeof operation[field] === "string" && layerExists(operation[field])) {
        operation.layerId = operation[field];
        delete operation[field];
        fixes.push(`${field} → layer`);
        break;
      }
    }
  }
  // reorder_layer {index: 0} means to: 0 (the layer's place in its group, 0 at the bottom).
  if (type === "reorder_layer" && operation.to === undefined && operation.index !== undefined) {
    operation.to = operation.index;
    delete operation.index;
    fixes.push("index → to");
  }
  if (NEEDS_LAYER.has(type) && operation.layerId === undefined && operation.layerIds === undefined) {
    const example = { update_layer: { op: "update_layer", layer: "title", properties: { x: 200 } }, delete_layer: { op: "delete_layer", layer: "title" },
      add_animation: presetExample("title") }[type] ?? null;
    throw mistake(`${type} needs layer: the layer's name or code (inspect lists them).`, example);
  }

  if (type === "update_scene" || type === "add_scene") {
    const loose = SCENE_FIELDS.filter((field) => operation[field] !== undefined);
    if (loose.length) {
      operation.properties = { ...(isRecord(operation.properties) ? operation.properties : {}) };
      for (const field of loose) {
        if (operation.properties[field] === undefined) operation.properties[field] = operation[field];
        delete operation[field];
        fixes.push(`${field} → properties.${field}`);
      }
    }
    const properties = isRecord(operation.properties) ? operation.properties : null;
    // The frame rate is the project's (update_project {fps}); a scene kept none, so update_scene
    // {fps:24} used to save without a word and the project stayed at 30.
    const rate = ["fps", "frameRate"].find((field) => operation[field] !== undefined || properties?.[field] !== undefined);
    if (rate) throw mistake(`${rate} is the project's frame rate, set with update_project (look, check and renders step at it).`, { op: "update_project", properties: { fps: operation[rate] ?? properties[rate] } });
    for (const field of ["size", "format", "aspect", "aspectRatio", "resolution", "dimensions"]) {
      const value = operation[field] ?? properties?.[field];
      if (value === undefined) continue;
      const size = sizeFromText(value);
      if (!size) throw mistake(`${field} ${quote(value)}: give width and height in pixels.`, { op: type, ...(type === "update_scene" ? {} : { name: "vertical" }), properties: { width: 1080, height: 1920 } });
      operation.properties = { ...(properties ?? {}), width: properties?.width ?? size.width, height: properties?.height ?? size.height };
      delete operation[field];
      delete operation.properties[field];
      fixes.push(`${field} ${quote(value)} → width ${size.width}, height ${size.height}`);
    }
  }

  // update_animation {animation, start: 1}: the changes go in properties.
  if (type === "update_animation" || type === "update_animations") fixUpdateAnimation(operation, fixes, resolver);

  if (type === "set_font") {
    for (const [alias, field] of [["font", "family"], ["fontFamily", "family"], ["name", "family"], ["fontWeight", "weight"], ["fontStyle", "style"]]) {
      if (operation[alias] === undefined || operation[field] !== undefined) continue;
      operation[field] = operation[alias];
      delete operation[alias];
      fixes.push(`${alias} → ${field}`);
    }
    if (typeof operation.weight === "string" && FONT_WEIGHTS[operation.weight.toLowerCase()] !== undefined) {
      fixes.push(`weight ${quote(operation.weight)} → ${FONT_WEIGHTS[operation.weight.toLowerCase()]}`);
      operation.weight = FONT_WEIGHTS[operation.weight.toLowerCase()];
    }
  }

  if (type === "stagger_animations") {
    if (operation.items === undefined && Array.isArray(operation.layerIds ?? operation.animationIds)) {
      operation.items = operation.layerIds ?? operation.animationIds;
      delete operation.layerIds;
      delete operation.animationIds;
      fixes.push("layers → items");
    }
    for (const alias of ["stagger", "gap", "interval", "offset", "step"]) {
      if (operation[alias] === undefined || operation.delay !== undefined) continue;
      operation.delay = operation[alias];
      delete operation[alias];
      fixes.push(`${alias} → delay`);
    }
  }
}
