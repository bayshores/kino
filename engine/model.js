import { normalizeQualityDocumentFields, normalizeQualitySceneFields } from "./qualityFields.js";
import { normalizeShutterAngle } from "./projectSettings.js";
import { normalizeBlockDocumentFields, normalizeBlockSceneFields } from "./blockFields.js";
import { normalizeDrift } from "./camera.js";
import { normalizeLetterbox, normalizeSceneFinish } from "./sceneFinishFields.js";
import { normalizeTracks } from "./pin.js";
import { normalizeBoard } from "./board.js";
import { normalizeSources } from "./sources.js";
import { FPS_HELP, parseFps } from "./frameRate.js";
import { normalizeFill } from "./paintValidation.js";
import { DOCUMENT_VERSION, MAX_TIME } from "./schema.js";
import { migrateDocument } from "./documentMigration.js";
import { settleWordPanels } from "./moveLeftovers.js";
import { sceneRectangles, MAX_CANVAS_COORDINATE } from "./sceneLayout.js";
import { normalizeComponentOverrides } from "./componentOverrides.js";
import { backgroundAnimationProblem, backgroundLayer } from "./sceneBackground.js";
import {
  MAX_ANIMATIONS_PER_LAYER, MAX_ANIMATIONS_TOTAL, MAX_DIMENSION, MAX_DOCUMENT_BYTES, MAX_LAYERS_PER_SCENE,
  MAX_LAYERS_TOTAL, MAX_SCENES, MAX_STRING_LENGTH,
  fail, isRecord, requireArray, requireBoolean, requireId, requireNumber, requireRecord, requireString, safeClone, uid,
} from "./validate.js";
import { animationProblem, normalizeAnimation } from "./modelAnimations.js";
import { LAYER_TYPES, layerDefaults, normalizeLayer } from "./modelLayers.js";

/** Longest scene, and latest time an animation may end, in seconds (schema.js; see engine/timeLimits.js). */
export { MAX_TIME, MAX_SCENES, MAX_LAYERS_TOTAL, MAX_STRING_LENGTH, uid, animationProblem };

export function createLayer(type, overrides = {}) {
  if (!LAYER_TYPES.has(type))
    fail("layer.type", `unsupported layer type "${String(type)}"`);
  const safeOverrides = safeClone(overrides);
  if (!isRecord(safeOverrides)) fail("layer overrides", "must be an object");
  return { ...layerDefaults(type), ...safeOverrides, type };
}

export function createScene(overrides = {}) {
  const safeOverrides = safeClone(overrides);
  if (!isRecord(safeOverrides)) fail("scene overrides", "must be an object");
  return {
    id: uid(),
    name: "Scene 1",
    width: 640,
    height: 360,
    duration: 4,
    background: "#ffffff",
    backgroundEnabled: true,
    backgroundAnimations: [],
    isComponent: false,
    aspectLocked: false,
    layers: [],
    ...safeOverrides,
  };
}

export function createDocument(overrides = {}) {
  const safeOverrides = safeClone(overrides);
  if (!isRecord(safeOverrides)) fail("document overrides", "must be an object");
  return {
    version: DOCUMENT_VERSION,
    id: uid(),
    name: "New file",
    scenes: [createScene()],
    ...safeOverrides,
  };
}

function normalizeBulkVariant(value, path) {
  requireRecord(value, path);
  const baseSceneId = requireId(value.baseSceneId, `${path}.baseSceneId`);
  const key = requireString(value.key, `${path}.key`).trim();
  if (key.length < 1 || key.length > 128)
    fail(`${path}.key`, "must contain 1 to 128 non-whitespace characters");
  const instanceId = requireId(value.instanceId, `${path}.instanceId`);
  return { baseSceneId, key, instanceId };
}

function validateParents(layers, path) {
  const byId = new Map(layers.map((layer) => [layer.id, layer]));
  for (const layer of layers) {
    if (layer.parentId === null) continue;
    const parent = byId.get(layer.parentId);
    if (!parent)
      fail(`${path}.layers.${layer.id}.parentId`, `references missing layer "${layer.parentId}"`);
    if (parent.type !== "group")
      fail(`${path}.layers.${layer.id}.parentId`, "must reference a group layer");
  }
  const visited = new Set();
  for (const layer of layers) {
    let current = layer;
    const chain = new Set();
    while (current && current.parentId !== null) {
      if (chain.has(current.id))
        fail(`${path}.layers.${layer.id}.parentId`, "group hierarchy contains a cycle");
      if (visited.has(current.id)) break;
      chain.add(current.id);
      current = byId.get(current.parentId);
    }
    for (const id of chain) visited.add(id);
  }
}

function normalizeScene(raw, index, counters) {
  const path = `document.scenes[${index}]`;
  requireRecord(raw, path);
  const scene = {
    id: raw.id,
    name: `Scene ${index + 1}`,
    width: 640,
    height: 360,
    duration: 4,
    background: "#ffffff",
    backgroundEnabled: true,
    backgroundAnimations: [],
    isComponent: false,
    aspectLocked: false,
    layers: [],
    ...raw,
  };
  scene.id = requireId(scene.id, `${path}.id`);
  if (Object.prototype.hasOwnProperty.call(raw, "bulkVariant"))
    scene.bulkVariant = normalizeBulkVariant(raw.bulkVariant, `${path}.bulkVariant`);
  if (counters.sceneIds.has(scene.id))
    fail(`${path}.id`, `duplicate scene ID "${scene.id}"`);
  counters.sceneIds.add(scene.id);
  scene.name = requireString(scene.name, `${path}.name`, 256);
  scene.aspectLocked = requireBoolean(scene.aspectLocked, `${path}.aspectLocked`);
  for (const key of ["canvasX", "canvasY"]) if (Object.hasOwn(raw, key))
    scene[key] = requireNumber(raw[key], `${path}.${key}`, -MAX_CANVAS_COORDINATE, MAX_CANVAS_COORDINATE);
  scene.width = requireNumber(scene.width, `${path}.width`, 1, MAX_DIMENSION);
  scene.height = requireNumber(scene.height, `${path}.height`, 1, MAX_DIMENSION);
  scene.duration = requireNumber(scene.duration, `${path}.duration`, 0.001, MAX_TIME);
  scene.background = normalizeFill(scene.background, `${path}.background`);
  scene.backgroundEnabled = requireBoolean(scene.backgroundEnabled, `${path}.backgroundEnabled`);
  normalizeQualitySceneFields(scene, path, MAX_TIME);
  scene.drift = normalizeDrift(scene.drift, `${path}.drift`, fail);
  if (scene.drift === undefined) delete scene.drift;
  // The frame finish and bars drawn above the scene's layers (sceneFinish.js).
  scene.finish = normalizeSceneFinish(scene.finish, `${path}.finish`, fail);
  if (scene.finish === undefined) delete scene.finish;
  scene.letterbox = normalizeLetterbox(scene.letterbox, `${path}.letterbox`, fail);
  if (scene.letterbox === undefined) delete scene.letterbox;
  normalizeBlockSceneFields(scene, path, MAX_TIME);
  // Objects followed through a video layer (the track op, pin.js).
  if (scene.tracks == null) delete scene.tracks;
  else scene.tracks = normalizeTracks(scene.tracks, `${path}.tracks`);
  const backgroundAnimations = requireArray(scene.backgroundAnimations, `${path}.backgroundAnimations`, MAX_ANIMATIONS_PER_LAYER);
  const backgroundProblem = backgroundAnimationProblem(scene);
  if (backgroundProblem) fail(`${path}.backgroundAnimations`, backgroundProblem);
  counters.animations += backgroundAnimations.length;
  if (counters.animations > MAX_ANIMATIONS_TOTAL)
    fail(path, `document cannot contain more than ${MAX_ANIMATIONS_TOTAL} animations`);
  const background = backgroundLayer(scene);
  const beforeBackgroundIds = counters.animationIds.size;
  scene.backgroundAnimations = backgroundAnimations.map((animation, animationIndex) =>
    normalizeAnimation(animation, `${path}.backgroundAnimations[${animationIndex}]`, counters.animationIds, background),
  );
  if (counters.animationIds.size - beforeBackgroundIds > MAX_ANIMATIONS_PER_LAYER)
    fail(`${path}.backgroundAnimations`, `cannot contain more than ${MAX_ANIMATIONS_PER_LAYER} operations including group members`);
  scene.isComponent = requireBoolean(scene.isComponent, `${path}.isComponent`);
  if (Object.hasOwn(scene, "componentPlayback") && !["content", "scene"].includes(scene.componentPlayback))
    fail(`${path}.componentPlayback`, "must be content or scene");
  const layers = requireArray(scene.layers, `${path}.layers`, MAX_LAYERS_PER_SCENE);
  scene.layers = layers.map((layer, layerIndex) =>
    normalizeLayer(layer, `${path}.layers[${layerIndex}]`, counters.animationIds, counters),
  );
  validateParents(scene.layers, path);
  // A word-panel saved with its source word left on screen outside the panel (moveLeftovers.js).
  settleWordPanels(scene);
  return scene;
}

function validateComponents(document) {
  const scenes = new Map(document.scenes.map((scene) => [scene.id, scene]));
  const bulkVariantKeys = new Set();
  for (const scene of document.scenes) {
    const bulkVariant = scene.bulkVariant;
    if (!bulkVariant) continue;
    if (bulkVariant.baseSceneId === scene.id || !scenes.has(bulkVariant.baseSceneId)) {
      delete scene.bulkVariant;
      continue;
    }
    const identity = JSON.stringify([bulkVariant.baseSceneId, bulkVariant.key]);
    if (bulkVariantKeys.has(identity)) delete scene.bulkVariant;
    else bulkVariantKeys.add(identity);
  }
  const counts = new Map();
  function visit(scene, chain = []) {
    if (chain.includes(scene.id)) fail(`scene.${scene.id}`, "component references contain a cycle");
    if (chain.length > 16) fail(`scene.${scene.id}`, "components are nested too deeply");
    if (counts.has(scene.id)) {
      const cached = counts.get(scene.id);
      if (chain.length + cached.depth > 16) fail(`scene.${scene.id}`, "components are nested too deeply");
      return cached;
    }
    let count = scene.layers.length;
    let depth = 0;
    for (const layer of scene.layers) {
      if (layer.type !== "component") continue;
      const source = scenes.get(layer.componentSceneId);
      if (!source || !source.isComponent) fail(`layer.${layer.id}.componentSceneId`, "must reference a main component scene");
      layer.width = source.width;
      layer.height = source.height;
      const child = visit(source, [...chain, scene.id]);
      count += 1 + child.count;
      depth = Math.max(depth, child.depth + 1);
      if (count > MAX_LAYERS_TOTAL) fail(`scene.${scene.id}`, "expanded components contain too many layers");
    }
    if (chain.length + depth > 16) fail(`scene.${scene.id}`, "components are nested too deeply");
    const result = { count, depth };
    counts.set(scene.id, result);
    return result;
  }
  for (const scene of document.scenes) visit(scene);
  validateComponentOverrides(document, scenes);
}

// Checks every instance's componentOverrides (componentOverrides.js). The main components used
// by other main components come first, so an override is compared with what a nested instance
// really shows. Each override is checked by running the layer validator on the overridden
// layer, with counters of its own so the check doesn't count as another layer of the document.
function validateComponentOverrides(document, scenes) {
  const checkLayer = (layer, path) => normalizeLayer(layer, path, new Set(), {
    sceneIds: new Set(), layerIds: new Set(), animationIds: new Set(), layers: 0, animations: 0,
  });
  const counters = { entries: 0 };
  const indexes = new Map(document.scenes.map((scene, index) => [scene.id, index]));
  const done = new Set();
  function visit(scene) {
    if (done.has(scene.id)) return;
    done.add(scene.id);
    scene.layers.forEach((layer, layerIndex) => {
      if (layer.type !== "component") return;
      visit(scenes.get(layer.componentSceneId));
      normalizeComponentOverrides(layer, scenes, checkLayer, counters, `document.scenes[${indexes.get(scene.id)}].layers[${layerIndex}]`);
    });
  }
  for (const scene of document.scenes) visit(scene);
}

export function parseDocument(value) {
  let input = value;
  if (typeof value === "string") {
    const bytes = new TextEncoder().encode(value).byteLength;
    if (bytes > MAX_DOCUMENT_BYTES)
      fail("document", `text exceeds ${MAX_DOCUMENT_BYTES} bytes`);
    try {
      input = JSON.parse(value);
    } catch (error) {
      fail("document", `invalid JSON (${error instanceof Error ? error.message : "parse error"})`);
    }
  }
  // A document saved by an older kino is brought up to date first (documentMigration.js).
  const safe = migrateDocument(safeClone(input));
  requireRecord(safe, "document");
  if (safe.version !== DOCUMENT_VERSION)
    fail("document.version", `must be ${DOCUMENT_VERSION}`);
  const document = { ...safe };
  document.id = requireId(document.id, "document.id");
  document.name = requireString(document.name, "document.name", 256);
  const scenes = requireArray(document.scenes, "document.scenes", MAX_SCENES);
  const counters = {
    sceneIds: new Set(),
    layerIds: new Set(),
    animationIds: new Set(),
    layers: 0,
    animations: 0,
  };
  document.scenes = scenes.map((scene, index) =>
    normalizeScene(scene, index, counters),
  );
  // Materialize the old row once. Later size/order edits keep each artboard in place.
  const rectangles = sceneRectangles(document.scenes);
  document.scenes.forEach((scene, index) => {
    scene.canvasX = requireNumber(rectangles[index].left, `document.scenes[${index}].canvasX`, -MAX_CANVAS_COORDINATE, MAX_CANVAS_COORDINATE);
    scene.canvasY = requireNumber(rectangles[index].top, `document.scenes[${index}].canvasY`, -MAX_CANVAS_COORDINATE, MAX_CANVAS_COORDINATE);
  });
  validateComponents(document);
  normalizeQualityDocumentFields(document, MAX_TIME);
  normalizeShutterAngle(document);
  for (const scene of document.scenes ?? []) normalizeShutterAngle(scene);
  normalizeBlockDocumentFields(document);
  // The storyboard (board.js): its shape only; the board op checks it against media and fonts.
  normalizeBoard(document);
  // The material the video is made from (sources.js): names and text only.
  normalizeSources(document);
  // The project's frame rate (frameRate.js projectFps): left out, frames step at 30 as before.
  if (document.fps !== undefined) {
    const fps = parseFps(document.fps);
    if (fps === null) fail("document.fps", FPS_HELP);
    document.fps = fps;
  }
  return document;
}
