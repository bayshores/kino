// Pure shared constants, ID/scene helpers, layer-cloning utilities, and variant helpers
// extracted from backend/agent/blocks.mjs.
import { randomUUID } from "node:crypto";
import { animationTreeEntries } from "../../engine/animationTree.js";
import { readComposition } from "../../engine/blocks/compose.js";
import { FORMATS } from "../../engine/blocks/formats.js";
import { MOVES } from "../../engine/blocks/moves/index.js";
import { MAX_SUBJECT_BOXES, SAME_MOMENT } from "../../engine/sourceView.js";
import { closest } from "./refs.mjs";

export const round = (value) => Math.round(value * 1000) / 1000;
export const PRINTABLE = Array.from({ length: 95 }, (_, index) => String.fromCharCode(32 + index)).join("");
const MAX_ASSERTIONS = 100;
export const COMPOSE_KEYS = ["format", "fps", "duration", "look", "brand", "feel", "type", "seed", "beats", "reduced"];
// What a recipe op may give besides its copy (SETTING_KEYS, from recipe.js), and what is saved
// with it so it can be made again.
export const EXTRA_KEYS = ["at", "dur", "look", "brand", "feel", "role", "reduced"];
// A recipe, move or transition saved with no look was made before looks were seeded: it was crisp.
export const LEGACY_LOOK = "crisp";
// What every move op may give besides the move's own fields (saved with it, like a recipe's).
export const MOVE_KEYS = ["at", "align", "dur", "seed", "reduced", "look", "brand", "feel"];
// Every field any move has: `layer` and `layers` arrive as layerId and layerIds (FIELD_ALIASES).
export const MOVE_FIELDS = [...new Set(Object.values(MOVES).flatMap((move) => Object.keys(move.fields)))]
  .map((key) => (key === "layer" ? "layerId" : key === "layers" ? "layerIds" : key));
export const moveFieldKey = (key) => (key === "layer" ? "layerId" : key === "layers" ? "layerIds" : key);
// The start of the IDs made for a scene: its ID, or its name when the ID is a random one.
const RANDOM_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-/i;

/** "top-left and bottom-right": where a file's burned-in marks sit. */
export const markPlaces = (marks) => [...new Set(marks.map((mark) => mark.where).filter(Boolean))].join(" and ") || "corner";

/** A title from a project's name: "Orbit trailer v2" -> "Orbit" (words that name the kind of video go). */
export function projectTitle(name) {
  const words = String(name ?? "").replace(/[-_]+/g, " ").split(/\s+/).filter((word) => word && !/^(trailer|edit|video|promo|demo|test|copy|project|cut|final|draft|reel|clip|v\d+)$/i.test(word));
  const text = words.join(" ").trim();
  return text ? text.slice(0, 40) : null;
}

/** A problem with suggestions, which the service turns into a "did you mean". */
export function problem(message, suggestions = []) {
  return Object.assign(new Error(message), suggestions.length ? { suggestions } : {});
}

/** A refused board: carries boardError in details and suppresses generic examples. */
export function boardProblem(code, message, suggestions = [], retryWith = null) {
  return Object.assign(problem(message, suggestions), { boardError: code, noExample: true }, retryWith ? { retryWith } : {});
}

export const slug = (text) => String(text ?? "").toLowerCase().normalize("NFKD").replace(/[\u0300-\u036f]/g, "").replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 40);

export function idBase(scene) {
  if (!RANDOM_ID.test(scene?.id ?? "")) return scene?.id ?? "scene";
  return slug(scene.name) || "scene";
}

// How notes name a scene: its ID, or its name in quotes when the ID is a random one.
export const sceneLabel = (scene) => (RANDOM_ID.test(scene.id) ? `'${scene.name}'` : scene.id);

// What compose builds from: the op's fields over the scene's saved composition.
export function compositionInput(operation, scene) {
  const stored = { ...(scene?.composition ?? {}) };
  delete stored.backdrop;
  const input = {};
  for (const key of COMPOSE_KEYS) {
    // The op's own `type` is "compose": the video type comes as videoType.
    const given = key === "type" ? operation.videoType : operation[key];
    const value = given !== undefined ? given : stored[key];
    if (value !== undefined && value !== null) input[key] = value;
  }
  if (!input.format && scene && !scene.composition) {
    const size = `${scene.width}x${scene.height}`;
    if (FORMATS[size]) input.format = size;
  }
  return input;
}

export function readCompose(input) {
  const { reduced, ...rest } = input;
  if (reduced !== undefined && typeof reduced !== "boolean") throw problem("reduced is true or false.");
  return readComposition(rest);
}

/** The font the project's own text layers use most, as faces for styleFor; null when none. */
export function projectFaces(document) {
  const counts = new Map();
  for (const scene of document.scenes ?? []) {
    for (const layer of scene.layers ?? []) {
      if (layer.type !== "text" || layer.move || layer.recipe || !layer.fontFamily) continue;
      const key = `${layer.fontFamily}\u0000${layer.fontSource ?? ""}`;
      const entry = counts.get(key) ?? { fontFamily: layer.fontFamily, fontSource: layer.fontSource ?? "", count: 0, weights: new Map() };
      entry.count += 1;
      const weight = layer.fontWeight ?? 400;
      entry.weights.set(weight, (entry.weights.get(weight) ?? 0) + 1);
      counts.set(key, entry);
    }
  }
  const best = [...counts.values()].sort((a, b) => b.count - a.count)[0];
  if (!best) return null;
  const weights = [...best.weights.entries()];
  const face = (fontWeight) => ({ fontFamily: best.fontFamily, fontSource: best.fontSource, fontWeight, fontStyle: "normal" });
  return { display: face(Math.max(...weights.map(([weight]) => weight))), body: face(weights.sort((a, b) => b[1] - a[1])[0][0]) };
}

/** The move's own fields in an op ({layer, layers, from, to, text, ...}), under the move's names. */
export function moveInputOf(definition, operation) {
  const input = {};
  for (const key of Object.keys(definition.fields)) {
    const value = operation[moveFieldKey(key)];
    if (value !== undefined) input[key] = value;
  }
  return input;
}

// The roles of layers the agent made itself (compose counts their logo or hero).
export const rolesOf = (layers) => new Set(layers.map((layer) => layer.role).filter(Boolean));

export function idsInLayers(layers) {
  const ids = [];
  for (const layer of layers) {
    ids.push(layer.id);
    for (const { animation } of animationTreeEntries(layer.animations ?? [])) if (animation?.id) ids.push(animation.id);
  }
  return ids;
}

export function idsInDocument(document, skipScene = null) {
  const ids = new Set();
  for (const scene of document.scenes) {
    ids.add(scene.id);
    if (scene.id !== skipScene) for (const id of idsInLayers(scene.layers)) ids.add(id);
  }
  return ids;
}

export function sceneOf(document, id) {
  const scene = document.scenes.find((item) => item.id === id);
  if (!scene) throw problem(`No scene "${id}".`, closest(String(id), document.scenes.map((item) => item.id)));
  return scene;
}

/** Uploaded pictures and videos by ID, address or name; this project's own uploads come first. */
export function mediaFinder(list, projectId) {
  const images = list.filter((item) => /^(image|video)\//.test(String(item.mime ?? "")))
    .sort((a, b) => Number(b.projectId === projectId) - Number(a.projectId === projectId));
  const bare = (name) => String(name ?? "").toLowerCase().replace(/\.[a-z0-9]{2,5}$/, "");
  return (ref) => {
    const text = String(ref);
    const found = images.find((item) => item.id === text || item.src === text || `/api/media/${item.id}` === text)
      ?? images.find((item) => String(item.name ?? "").toLowerCase() === text.toLowerCase())
      ?? images.find((item) => bare(item.name) === bare(text));
    if (!found) throw problem(`No uploaded picture or video "${text}".${images.length ? "" : ' Import one first: project {action:"import", file}.'}`, closest(text, images.map((item) => item.name)));
    if (!(found.width > 0 && found.height > 0)) throw problem(`The picture "${text}" has no known size; import it again.`);
    const video = String(found.mime).startsWith("video/") ? { kind: "video", duration: Number(found.duration) || 0 } : {};
    // footage.marks: logos the footage finder's scan found burned into the file (frame_shot keeps them out).
    return { id: found.id, src: found.src ?? `/api/media/${found.id}`, width: found.width, height: found.height, name: found.name, ...video, ...(Array.isArray(found.busy) ? { busy: found.busy, edges: found.edges, flat: found.flat } : {}),
      ...(Array.isArray(found.footage?.marks) && found.footage.marks.length ? { footage: { marks: found.footage.marks } } : {}) };
  };
}

// The text a brand's fonts must draw: plain ASCII and every copy text the op gives.
export function copyText(value, depth = 0) {
  if (typeof value === "string") return value;
  if (typeof value === "number") return String(value);
  if (!value || typeof value !== "object" || depth > 6) return "";
  return Object.values(value).map((entry) => copyText(entry, depth + 1)).join("");
}

// The name a new set of variants of `source` shares: "<scene>-<vary>", numbered when taken.
export function newVariantSet(document, source, vary) {
  let set = `${idBase(source)}-${vary}`;
  const sets = new Set(document.scenes.map((scene) => scene.variant?.set).filter(Boolean));
  for (let number = 2; sets.has(set); number += 1) set = `${idBase(source)}-${vary}-${number}`.slice(-48);
  return set;
}

// compose {footage} ops (engine/footage/ops.js) with `suffix` on every name they make and every
// reference to one (shot-1 → shot-1-v2): a layer name belongs to the whole project, so a second
// footage scene cannot reuse the first one's.
export function suffixFootageOps(ops, suffix) {
  const naming = (op) => op.op === "add_layer" || op.op === "group_layers";
  const made = new Set(ops.flatMap((op) => (naming(op) ? [op.name] : op.op === "move" || op.op === "recipe" ? [op.id] : [])).filter(Boolean));
  const rename = (value) => (typeof value === "string" && made.has(value) ? `${value}${suffix}` : Array.isArray(value) ? value.map(rename) : value);
  return ops.map((op) => {
    const copy = { ...op };
    for (const key of ["name", "id", "layer", "layers", "under", "next", "from", "to", "into"])
      if (copy[key] !== undefined && (key !== "name" || naming(op))) copy[key] = rename(copy[key]);
    return copy;
  });
}

// The subject boxes marked (mark_subject) on each video file in the project: src → [{at, box, by}].
export function markedSubjects(document) {
  const marks = new Map();
  for (const scene of document.scenes)
    for (const layer of scene.layers) {
      if (layer.type !== "video" || layer.subjectBoxes?.src !== layer.src) continue;
      const list = marks.get(layer.src) ?? [];
      for (const entry of layer.subjectBoxes.boxes) if (!list.some((kept) => Math.abs(kept.at - entry.at) <= SAME_MOMENT)) list.push(entry);
      marks.set(layer.src, list);
    }
  for (const [src, list] of marks) marks.set(src, list.sort((a, b) => a.at - b.at).slice(0, MAX_SUBJECT_BOXES));
  return marks;
}

// The copy an op gives (copy plus copy fields given on their own) over `base`.
export function rawCopyFields(definition, operation, base) {
  const keys = (definition.copy ?? []).map((field) => field.key);
  const first = keys[0] ?? "text";
  const asObject = (value) => (value === undefined ? {} : typeof value === "string" || Array.isArray(value) ? { [first]: value } : { ...value });
  const copy = { ...asObject(base.copy ?? base), ...asObject(operation.copy) };
  for (const key of keys) if (operation[key] !== undefined) copy[key] = operation[key];
  for (const key of Object.keys(copy)) if (copy[key] === null) delete copy[key];
  const loose = {};
  if (base.recipe) for (const key of keys) if (Object.hasOwn(copy, key)) loose[key] = copy[key];
  return base.recipe ? { ...loose, copy: undefined } : { copy };
}

export function sameAssertion(a, b) {
  return a.type === b.type && a.target === b.target && (a.other ?? null) === (b.other ?? null);
}

export function setAssertions(scene, list) {
  const unique = [];
  for (const assertion of list) if (!unique.some((entry) => sameAssertion(entry, assertion) && (entry.time ?? null) === (assertion.time ?? null))) unique.push(assertion);
  if (unique.length > MAX_ASSERTIONS) throw problem(`Scene ${scene.id} would have ${unique.length} assertions, more than ${MAX_ASSERTIONS}. Remove a recipe or two first.`);
  scene.assertions = unique;
}

// Copies of layers with `suffix` on every layer and animation ID (and the IDs they point at):
// "title" → "title-t2", and its "title.in" → "title-t2.in".
export function copiedIds(layers, suffix) {
  const map = new Map(layers.map((layer) => [layer.id, `${layer.id}${suffix}`]));
  for (const layer of layers)
    for (const { animation } of animationTreeEntries(layer.animations ?? []))
      if (animation?.id) map.set(animation.id, animation.id.startsWith(`${layer.id}.`) ? `${map.get(layer.id)}${animation.id.slice(layer.id.length)}` : RANDOM_ID.test(animation.id) ? randomUUID() : `${animation.id}${suffix}`);
  return map;
}

export function copyLayers(layers, suffix, taken = new Set()) {
  const map = copiedIds(layers, suffix);
  const clash = [...map.values()].find((id) => taken.has(id));
  if (clash) throw problem(`The ID ${clash} is already used.`);
  const renameAnimations = (list) => (list ?? []).map((animation) => ({
    ...animation, ...(animation.id ? { id: map.get(animation.id) ?? animation.id } : {}),
    ...(Array.isArray(animation.animations) ? { animations: renameAnimations(animation.animations) } : {}),
  }));
  return layers.map((layer) => {
    const copy = structuredClone(layer);
    copy.id = map.get(layer.id);
    if (copy.parentId && map.has(copy.parentId)) copy.parentId = map.get(copy.parentId);
    if (copy.recipe) copy.recipe = { ...copy.recipe, instance: map.get(copy.recipe.instance) ?? copy.recipe.instance };
    copy.animations = renameAnimations(copy.animations);
    return copy;
  });
}

// The start and end of each beat of a composed scene, from its main layers' entrances.
export function composedBeats(scene) {
  const beats = scene.composition.beats;
  const starts = beats.map((beat) => {
    const layers = scene.layers.filter((layer) => layer.recipe?.instance === beat.id);
    const entrances = layers.flatMap((layer) => (layer.animations ?? []).filter((animation) => animation.kind === "in").map((animation) => animation.start));
    return entrances.length ? Math.max(0, round(Math.min(...entrances) - 0.2)) : 0;
  });
  return beats.map((beat, index) => ({ id: beat.id, start: starts[index], end: index + 1 < beats.length ? starts[index + 1] : scene.duration }));
}

/** The scenes of a variant set, the original first: {set, members:[scene]} or null. */
export function variantSet(document, scene) {
  const set = scene?.variant?.set
    ?? document.scenes.filter((item) => item.variant?.of === scene?.id && item.variant.of !== item.id).at(-1)?.variant.set;
  if (!set) return null;
  const members = document.scenes.filter((item) => item.variant?.set === set);
  members.sort((a, b) => Number(b.variant.of === b.id) - Number(a.variant.of === a.id));
  return { set, members };
}
