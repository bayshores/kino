import { animationProblem, uid } from "./model.js";
import { presetAnimation, resolveAnimationInitialValue } from "./animation.js";
import { followEntrance, showBeforeEntrance } from "./entranceHide.js";
import { animationPartners } from "./animationPartners.js";
import { effectDefinition } from "./effects/catalog.js";
import { animationListProblem } from "./animationListCheck.js";
import { animationTreeEntries, editAnimationTree } from "./animationTree.js";
import { composeAnimations, convertSceneAnimations, duplicateAnimations, ungroupAnimations } from "./animationComposition.js";
import { editSceneAnimations } from "./sceneAnimationEdit.js";
import { operationStaggerItems, staggerPlan } from "./stagger.js";
import { enabledValueProblem } from "./animationEnabled.js";
import { animationOwners } from "./sceneBackground.js";
import { RESIZE_ANCHORS } from "./resizeAnchor.js";
import { HAND_DRAWN_EASING, drawsStroke } from "./doodle.js";
import { ID_PATTERN } from "./validate.js";

const PIVOT_KEYS = ["rotation", "scaleX", "scaleY", "skewX", "skewY"];
const KIND_NAMES = { in: "In", out: "Out", custom: "Custom", counter: "Counter", hide: "Hide", show: "Show", "change-text": "Change text", composed: "Group" };
const UNIT_FIELDS = ["unit", "stagger", "order", "orderSeed", "smoothing", "smoothingIntensity", "range"];
const OPTIONAL_ANIMATION_FIELDS = ["motionPath", "shadowChannels", "fromCurrent", "textAnchor", "textClip", "behavior", "duration", "keepStill", "fill", "peak", "return"];

const sizeKeys = (animation) => [animation.from, animation.to].flatMap((values) => Object.keys(values ?? {})).filter((key) => key === "width" || key === "height");

// add_animation's anchor sets the layer's pivot (geometry.js pivotOf) for a rotate, scale or skew
// (a Resize keeps its own anchor): [x%, y%] of the box, or one of the nine Resize anchor names.
// null puts it back at the center.
function pivotAnchor(value, animation, layer) {
  const keys = [animation.from, animation.to].flatMap((values) => Object.keys(values ?? {}));
  if (!keys.some((key) => PIVOT_KEYS.includes(key)))
    throw new Error(`add_animation anchor is the point a rotate or scale turns about; this animation changes ${[...new Set(keys)].join(", ") || "no transform"}. Leave anchor out, or set the layer's anchor with update_layer.`);
  if (value === null) return undefined;
  const named = RESIZE_ANCHORS.find((entry) => entry.id === value);
  if (named) return [named.u * 100, named.v * 100];
  if (!Array.isArray(value) || value.length !== 2 || !value.every((entry) => typeof entry === "number" && Number.isFinite(entry) && Math.abs(entry) <= 1000))
    throw new Error(`add_animation anchor must be [x, y] in percent of ${layer.name || layer.id}'s box (0 0 top-left, 100 100 bottom-right) or a name like "top-left".`);
  return [...value];
}

function operationAnimationIds(operation, type) {
  const ids = operation.animationIds;
  if (!Array.isArray(ids) || ids.length === 0 || ids.length > 5000 || ids.some((id) => typeof id !== "string" || !ID_PATTERN.test(id)))
    throw new Error(`${type} needs animationIds: an array of 1 to 5000 animation IDs.`);
  if (new Set(ids).size !== ids.length) throw new Error(`${type} lists an animation more than once.`);
  return ids;
}

function assertSceneAnimationIds(scene, ids, type) {
  const available = new Set(animationOwners(scene).flatMap((owner) => animationTreeEntries(owner.animations).map(({ animation }) => animation.id)));
  const missing = ids.find((id) => !available.has(id));
  if (missing) throw new Error(`${type} animation ${missing} was not found in scene ${scene.id}.`);
}

function assertNoAncestorAnimationSelection(scene, ids, type) {
  const wanted = new Set(ids);
  const entries = animationOwners(scene).flatMap((owner) => animationTreeEntries(owner.animations));
  const conflict = entries.find(({ animation, parents = [] }) => wanted.has(animation.id) && parents.some((id) => wanted.has(id)));
  if (conflict) throw new Error(`${type} cannot select a Composed group together with one of its members.`);
}

function operationAnimationName(name, type) {
  if (typeof name !== "string" || !name.trim() || name.length > 256)
    throw new Error(`${type} name must be text of 1 to 256 characters.`);
  return name;
}

const GROUP_COMPOSITION_OPS = {
  group_animations: (document, sceneId, ids, operation) => {
    const name = operation.name === undefined ? undefined : operationAnimationName(operation.name, "group_animations");
    return composeAnimations(document, sceneId, ids, name === undefined ? undefined : { name });
  },
  ungroup_animations: (document, sceneId, ids) => ungroupAnimations(document, sceneId, ids),
  duplicate_animations: (document, sceneId, ids) => duplicateAnimations(document, sceneId, ids),
  convert_to_actions: (document, sceneId, ids) => convertSceneAnimations(document, sceneId, ids),
};

export const ANIMATION_GROUP_OP_TYPES = Object.freeze(Object.keys(GROUP_COMPOSITION_OPS));

export function isAnimationGroupOp(type) {
  return Object.hasOwn(GROUP_COMPOSITION_OPS, type);
}

export function applyAnimationGroupOp(document, scene, operation) {
  const animationIds = operationAnimationIds(operation, operation.type);
  assertSceneAnimationIds(scene, animationIds, operation.type);
  assertNoAncestorAnimationSelection(scene, animationIds, operation.type);
  const result = GROUP_COMPOSITION_OPS[operation.type](document, scene.id, animationIds, operation);
  document.scenes = result.document.scenes;
}

export function renameSceneAnimation(document, scene, operation, fonts) {
  if (operation.layerId !== undefined && (typeof operation.layerId !== "string" || !operation.layerId))
    throw new Error("rename_animation layerId must be the owner layer ID when provided.");
  if (typeof operation.animationId !== "string" || !ID_PATTERN.test(operation.animationId))
    throw new Error("rename_animation needs animationId: a valid animation ID.");
  const name = operationAnimationName(operation.name, "rename_animation");
  const targets = animationOwners(scene).flatMap((owner) => animationTreeEntries(owner.animations)
    .filter(({ animation }) => animation.id === operation.animationId && (!operation.layerId || owner.id === operation.layerId))
    .map(({ animation }) => ({ layerId: owner.id, animationId: animation.id, patch: { name } })));
  if (!targets.length) throw new Error(`Animation ${operation.animationId} was not found${operation.layerId ? ` on layer ${operation.layerId}` : ""}.`);
  const next = editSceneAnimations(document, scene.id, targets, { fonts });
  if (!next) throw new Error(`Animation ${operation.animationId} was not found.`);
  document.scenes = next.scenes;
}

// update_animations { sceneId, animationIds, properties }: the Animate tab with several
// animations selected in the Timeline (animationMultiEdit.js). Refuses editing a Composed group
// together with one of its members, and validates `enabled` before parseDocument drops `enabled: true`.
export function updateSceneAnimations(scene, operation, context) {
  const { animationIds } = operation;
  if (!Array.isArray(animationIds) || animationIds.length === 0 || animationIds.length > 5000)
    throw new Error("update_animations needs animationIds: an array of 1 to 5000 animation IDs or { layerId, animationId } pairs.");
  if (operation.properties !== undefined && operation.patch !== undefined)
    throw new Error("update_animations takes properties or patch, not both.");
  const properties = operation.properties ?? operation.patch;
  if (!properties || typeof properties !== "object" || Array.isArray(properties) || Object.keys(properties).length === 0)
    throw new Error("update_animations needs properties: an object with the animation properties to change, such as { \"start\": 1 }.");
  if (Object.hasOwn(properties, "id")) throw new Error("update_animations can't change an animation's id.");
  const enabledProblem = enabledValueProblem(properties, "update_animations");
  if (enabledProblem) throw new Error(enabledProblem);
  const owners = new Map();
  for (const layer of scene.layers)
    for (const { animation, parents = [] } of animationTreeEntries(layer.animations)) owners.set(animation.id, { layer, animation, parents });
  const targets = animationIds.map((item) => {
    const pair = item && typeof item === "object" && !Array.isArray(item);
    const id = pair ? item.animationId : item;
    if (typeof id !== "string" || (pair && typeof item.layerId !== "string"))
      throw new Error("update_animations animationIds entries must be animation IDs or { layerId, animationId } pairs of strings.");
    const found = owners.get(id);
    if (!found || (pair && found.layer.id !== item.layerId))
      throw new Error(pair ? `Animation ${id} was not found on layer ${item.layerId}.` : `Animation ${id} was not found.`);
    return found;
  });
  if (new Set(targets.map((target) => target.animation.id)).size !== targets.length)
    throw new Error("update_animations lists an animation more than once.");
  const selected = new Set(targets.map(({ animation }) => animation.id));
  if (targets.some(({ parents }) => parents.some((id) => selected.has(id))))
    throw new Error("update_animations cannot edit a Composed group and one of its members together.");
  const next = editSceneAnimations(context.document, scene.id, targets.map(({ layer, animation }) => ({
    layerId: layer.id, animationId: animation.id, patch: structuredClone(properties),
  })), { fonts: context.fonts });
  if (!next) throw new Error("update_animations did not find any selected animations.");
  context.document.scenes = next.scenes;
}

export function staggerSceneAnimations(document, scene, { items, delay, order = "timeline", seed }, fonts) {
  if (seed !== undefined && order !== "random")
    throw new Error('stagger_animations seed is only used with order "random".');
  const entries = operationStaggerItems(scene.layers, items, fonts);
  const animationIds = entries.flatMap((item) => item.parts.map((part) => part.animationId));
  assertNoAncestorAnimationSelection(scene, animationIds, "stagger_animations");
  const plan = staggerPlan(entries, {
    delay,
    order,
    seed: seed ?? 1,
    sceneDuration: scene.duration,
  });
  if (plan.problem) throw new Error(plan.problem);
  if (!plan.changes.length) return;
  const next = editSceneAnimations(document, scene.id, plan.changes, { fonts });
  if (next) document.scenes = next.scenes;
}

function rangedEffectWindow(added, operation, scene) {
  const full = operation.animation;
  if (!full && operation.start !== undefined) {
    added.start = Math.min(operation.start, Math.max(0, scene.duration - 0.001));
    if (operation.duration === undefined) added.duration = Math.max(0.001, scene.duration - added.start);
  }
  const windowed = Boolean(full) || operation.start !== undefined || operation.duration !== undefined;
  const keepStillChosen = operation.keepStill !== undefined || full?.keepStill !== undefined;
  if (windowed && !keepStillChosen) added.keepStill = "off";
}

function isRangedEffect(key) {
  try { return effectDefinition(key).kind === "ranged"; } catch { return false; }
}

// When a custom animation omits a `from` key that an earlier animation on the layer has already
// moved away from the layer's resting value, fill `from` with the drawn value at `start` so the
// new animation starts seamlessly where the layer actually is instead of jumping back to rest.
function fillLeftOutFrom(animation, layer) {
  if (!["custom", "in", "out"].includes(animation.kind) || animation.fromCurrent || animation.preset) return;
  const from = animation.from && typeof animation.from === "object" && !Array.isArray(animation.from) ? animation.from : {};
  const to = animation.to && typeof animation.to === "object" && !Array.isArray(animation.to) ? animation.to : {};
  const missing = Object.keys(to).filter((key) => !Object.hasOwn(from, key));
  if (!missing.length || !layer.animations?.length) return;
  const sample = (animations) => {
    const probe = { ...animation, kind: "custom", fromCurrent: true, from: {} };
    delete probe.preset;
    try { return resolveAnimationInitialValue({ ...layer, animations: [...animations, probe] }, probe).from ?? {}; }
    catch { return {}; }
  };
  const drawn = sample(layer.animations);
  const own = sample([]);
  const filled = missing.filter((key) => drawn[key] !== undefined && JSON.stringify(drawn[key]) !== JSON.stringify(own[key]));
  if (filled.length) animation.from = { ...from, ...Object.fromEntries(filled.map((key) => [key, structuredClone(drawn[key])])) };
}

const onlyFades = (animation) => {
  const keys = [...Object.keys(animation.from ?? {}), ...Object.keys(animation.to ?? {})];
  return keys.length > 0 && keys.every((key) => key === "opacity");
};

function defaultEasing(animation) {
  if ((animation.kind === "in" || animation.kind === "out") && onlyFades(animation)) return "linear";
  return "smooth";
}

function withAnimationDefaults(raw) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return raw;
  const animation = { ...raw };
  if (animation.name === undefined) {
    animation.name = animation.kind === "effect"
      ? (() => { try { return effectDefinition(animation.effect).label; } catch { return "Effect"; } })()
      : KIND_NAMES[animation.kind] ?? "Animation";
  }
  if (animation.easing === undefined && ["in", "out", "custom", "counter"].includes(animation.kind)) animation.easing = defaultEasing(animation);
  if (Array.isArray(animation.animations)) animation.animations = animation.animations.map(withAnimationDefaults);
  return animation;
}

export function addLayerAnimation(document, scene, layer, operation, { fonts, reports }) {
  const animation =
    withAnimationDefaults(operation.animation) ||
    presetAnimation(
      operation.effect !== undefined ? `effect:${operation.effect}` : operation.preset || "fade-in",
      layer,
      operation.start || 0,
      scene,
      { mode: operation.mode, parameters: operation.parameters, document, fonts },
    );
  // A caller-chosen id (operation.id) lets later operations in the same call address it.
  const added = { ...animation, id: operation.id || animation.id || uid() };
  if (operation.easing !== undefined) added.easing = operation.easing;
  // A doodle's draw-on or trim with no easing named draws at a hand's even speed, not expo-out (doodle.js).
  else if (layer.doodleFrom && operation.animation?.easing === undefined && drawsStroke(added)) {
    added.easing = HAND_DRAWN_EASING;
    if (reports) reports.set(operation, { handDrawn: { layerId: layer.id, easing: HAND_DRAWN_EASING } });
  }
  if (operation.intensity !== undefined) added.intensity = operation.intensity;
  // A name the caller gave the animation (preset, effect and flat forms) is kept on it.
  if (typeof operation.name === "string" && operation.name && !operation.animation) added.name = operation.name;
  // unit, stagger and order space a text animation's letters, words or lines (smoothing and
  // smoothingIntensity ease that spacing), so a word-by-word reveal is one add_animation.
  const unitFields = UNIT_FIELDS.filter((field) => operation[field] !== undefined);
  if (unitFields.length && layer.type !== "text")
    throw new Error(`add_animation ${unitFields.join(", ")} ${unitFields.length === 1 ? "spaces" : "space"} a text layer's letters, words or lines; ${layer.name || layer.id} is a ${layer.type} layer, so leave ${unitFields.length === 1 ? "it" : "them"} out.`);
  for (const field of unitFields) added[field] = operation[field];
  // fill holds From before the start; peak and return make a value effect rise and fall back.
  // hold:false sends a value effect back to rest when its window ends.
  for (const field of OPTIONAL_ANIMATION_FIELDS) if (operation[field] !== undefined) added[field] = operation[field];
  if (operation.hold !== undefined) {
    if (added.kind !== "effect") throw new Error("add_animation hold is for an effect (hold:true keeps its end value, false goes back to rest); leave it out here.");
    added.hold = operation.hold;
  }
  // On a Resize (width or height) anchor is its own: the point that stays put.
  if (operation.anchor !== undefined && sizeKeys(added).length) {
    if (operation.anchor !== null && !RESIZE_ANCHORS.some((entry) => entry.id === operation.anchor))
      throw new Error(`add_animation anchor on a Resize is the point of the box that stays put: one of ${RESIZE_ANCHORS.map((entry) => entry.id).join(", ")}.`);
    added.anchor = operation.anchor;
  } else if (operation.anchor !== undefined) {
    const pivot = pivotAnchor(operation.anchor, added, layer);
    if (pivot) layer.anchor = pivot;
    else delete layer.anchor;
  }
  if (operation.from !== undefined && added.kind === "effect") added.from = operation.from;
  if (added.kind === "effect" && isRangedEffect(added.effect)) rangedEffectWindow(added, operation, scene);
  if (operation.animation) fillLeftOutFrom(added, layer);
  // Hide and Show are checked against the scene's length below, which names the scene.
  if (operation.animation && !["hide", "show"].includes(added.kind)) {
    const problem = animationProblem(added, layer);
    if (problem) throw new Error(problem);
  }
  // Validate flattened leaves so a newly added Composed group cannot bypass the same Fill,
  // Resize, Hide/Show, Change text, and Counter rules as ordinary animations.
  const nextAnimations = [...layer.animations, added];
  const problem = animationListProblem({ ...layer, animations: nextAnimations }, layer.animations, scene.duration);
  if (problem) throw new Error(problem);
  // A preset entrance that does not fade hides the layer until it starts (entranceHide.js).
  const shown = operation.animation ? null : showBeforeEntrance(layer, added);
  layer.animations = shown ? [...nextAnimations, shown] : nextAnimations;
}

export function updateLayerAnimation(document, scene, layer, animation, operation, fonts) {
  // `enabled: false` turns the animation off for playback and `true` on (animationEnabled.js).
  const enabledProblem = enabledValueProblem(operation.properties, "update_animation");
  if (enabledProblem) throw new Error(enabledProblem);
  const next = editSceneAnimations(document, scene.id, [{
    layerId: layer.id, animationId: animation.id, patch: operation.properties,
  }], { fonts });
  if (!next) throw new Error(`Animation ${operation.animationId} was not found on layer ${layer.id}.`);
  document.scenes = next.scenes;
}

export function deleteLayerAnimation(scene, layer, animation, operation) {
  // pair: true also takes the others the same move made on this layer (animationPartners.js).
  const partners = operation.pair === true ? animationPartners(layer, animation, scene.moves) : [];
  // A Show added with a preset entrance goes with it (entranceHide.js).
  layer.animations = followEntrance(editAnimationTree(layer.animations, animation.id, () => null), animation, null);
  for (const partner of partners) layer.animations = editAnimationTree(layer.animations, partner.id, () => null);
}
