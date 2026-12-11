import { createLayer, createScene, parseDocument } from "./model.js";
import { withTextStyleRange } from "./textStyleRanges.js";
import { patchTextLayer } from "./textStyleEdits.js";
import { resizeTextLayer } from "./textLayout.js";
import { assertAxesInRange, mergeAxes } from "./fontAxes.js";
import { scriptPatch } from "./scriptLayer.js";
import { isEffectivelyLocked } from "./layerTree.js";
import { boxStylePatch } from "./boxStyles.js";
import { nextScenePosition } from "./sceneLayout.js";
import { duplicateSceneInDocument } from "./sceneDuplication.js";
import { fitNewText } from "./textFit.js";
import { createComponentInstance, detachComponent } from "./linkedComponents.js";
import { createComponentFromLayers } from "./createComponent.js";
import { convertLayerToShape } from "./shapeConversion.js";
import { outlineTextLayers } from "./outlineText.js";
import { ALIGNMENT_IDS, alignLayers, alignmentFrame } from "./arrange.js";
import { groupLayers, ungroupLayers } from "./grouping.js";
import { createMask, removeMasks } from "./masking.js";
import { moveLayers, ORDER_MOVES, reorderLayers, setLayerFlags } from "./layerOrder.js";
import { editLayers, updateLayersEdit } from "./multiEdit.js";
import { movePresetAnimations } from "./presetMove.js";
import { followClipTiming } from "./cutoutTiming.js";
import { MAX_VOLUME } from "./mediaTime.js";
import { animationListProblem, sceneAnimationProblem } from "./animationListCheck.js";
import { animationTreeEntries } from "./animationTree.js";
import {
  componentOverridesWithPatch,
  componentOverridesWithout,
  componentPathProblem,
  MAX_OVERRIDES_PER_INSTANCE,
} from "./componentOverrides.js";
import { backgroundAnimationProblem } from "./sceneBackground.js";
import { parseCsv } from "./csv.js";
import { applyBulkCreate, planBulkCreate } from "./bulkCreate.js";
import { applyProjectUpdate, keptWaivers, normalizeShutterAngle, withWaiver, withoutWaiver } from "./projectSettings.js";
import { assertReplacementKeepsOverrides, layerWithReplacementMedia, mediaIdFromSource } from "./replaceMedia.js";
import { applyAudioCaptionOperation } from "./audioCaptionOperations.js";
import { songPieceOperations } from "./songMoves.js";
import { colorFilterSteps } from "./colorFilter.js";
import { refreshBehaviorLinks } from "./behaviorLinks.js";
import { withDoodle } from "./doodle.js";
import { applyPoses } from "./poses.js";
import { frameShot } from "./footage/layout.js";
import { normalizeLetterbox, normalizeSceneFinish } from "./sceneFinishFields.js";
import { settleDeletedMoves } from "./moveLeftovers.js";
import { BOARD_FOLLOW, boardSpanBefore, followBoardLength, followLastLayers, followSceneLength } from "./sceneLength.js";
import { ID_PATTERN } from "./validate.js";
import {
  ANIMATION_GROUP_OP_TYPES, addLayerAnimation, applyAnimationGroupOp, deleteLayerAnimation, isAnimationGroupOp,
  renameSceneAnimation, staggerSceneAnimations, updateLayerAnimation, updateSceneAnimations,
} from "./operationAnimations.js";

// Pure document editing operations shared by the editor and the agent server.
//
// Animation list contracts:
// - A Color animation (`fill` in from or to) only draws on a layer with a Fill (paints.js). Every
//   operation that adds one or changes its fill values refuses it on a layer without a Fill
//   (add_animation, update_animation(s), add_layer/update_layer with animations). Existing ones
//   still open and keep timing edits; parseDocument checks the paints themselves at the end.
// - add_layer, update_layer, insert_component, add_scene, and update_scene with `layers` run the
//   same Color, Resize, and Hide/Show checks on each animation (animationListCheck.js).
// - update_animation(s) accept `enabled` as true or false and refuse any other value; parseDocument
//   strips `enabled: true` so enabled animations are saved without the field.

const AUDIO_CAPTION_OPS = new Set([
  "set_cues", "add_captions", "detect_beats", "add_sequence", "cut_speech", "sync_clips",
  "duck_audio", "fit_music", "place_broll", "keep_line", "place_sounds", "song_move",
]);

const layerIdList = (layerIds) =>
  Array.isArray(layerIds) && layerIds.length > 0 && layerIds.length <= 5000 && layerIds.every((id) => typeof id === "string");

// ---- Document-level operation handlers ----

const DOCUMENT_OPS = {
  rename_project(document, operation) {
    document.name = operation.name;
  },
  update_project(document, operation) {
    applyProjectUpdate(document, operation.properties);
  },
  waive_check(document, operation) {
    document.checkWaivers = withWaiver(document.checkWaivers, operation);
  },
  unwaive_check(document, operation) {
    document.checkWaivers = withoutWaiver(document.checkWaivers, operation);
  },
  // color_filter: a named look made of ordinary Color effects (colorFilter.js).
  color_filter(document, operation, context) {
    const filtered = applyOperations(document, colorFilterSteps(document, operation), {
      fonts: context.fonts, mediaBySrc: context.mediaBySrc, mediaById: context.mediaById, soundLevels: context.soundLevels,
    });
    document.scenes = filtered.scenes;
  },
  add_scene(document, operation) {
    const added = createScene({ ...nextScenePosition(document.scenes), ...operation.properties });
    // A scene drifts through its holds only when asked (properties.drift, engine/camera.js).
    if (!added.drift) delete added.drift;
    const problem = backgroundAnimationProblem(added) || sceneAnimationProblem(added, []);
    if (problem) throw new Error(problem);
    document.scenes.push(added);
  },
  create_component_from_layers(document, operation, { fonts }) {
    const next = createComponentFromLayers(document, operation.sceneId, operation.layerIds, {
      name: operation.name, componentSceneId: operation.componentSceneId, instanceId: operation.instanceId, fonts,
    });
    document.scenes = next.document.scenes;
  },
};

// ---- Scene-level operation handlers ----

function applyBulkCreateOp(document, scene, operation, { mediaBySrc }) {
  if (operation.deleteMissing !== undefined && typeof operation.deleteMissing !== "boolean")
    throw new Error("bulk_create deleteMissing must be true or false.");
  if ((operation.csv !== undefined) === (operation.rows !== undefined))
    throw new Error("bulk_create needs either CSV text or rows including the header as the first row.");
  let parsed;
  if (operation.csv !== undefined) parsed = parseCsv(operation.csv);
  else {
    if (!Array.isArray(operation.rows) || !operation.rows.length)
      throw new Error("bulk_create rows must include the header as the first row.");
    parsed = { header: operation.rows[0], rows: operation.rows.slice(1) };
  }
  // MCP imports media separately with import_media. Filenames are row errors here; only
  // the editor's upload phase has local image files to resolve before this pure operation.
  const plan = planBulkCreate(document, scene.id, parsed.header, parsed.rows, [], mediaBySrc ?? {});
  const next = applyBulkCreate(document, plan, mediaBySrc ?? {}, { deleteMissing: operation.deleteMissing ?? false });
  document.scenes = next.scenes;
}

function applyUpdateSceneOp(document, scene, operation, { reports }) {
  const previous = { ...scene };
  const previousLayers = scene.layers;
  Object.assign(scene, operation.properties, { id: scene.id });
  const refuse = (path, message) => { throw new Error(`update_scene ${path} ${message}`); };
  // finish and letterbox are checked now and saved in their plain form (true is the starting
  // point's numbers; false, null or 0 removes them), so a wrong value is refused on this call.
  if (operation.properties && Object.hasOwn(operation.properties, "finish")) {
    scene.finish = normalizeSceneFinish(scene.finish, "properties.finish", refuse);
    if (scene.finish === undefined) delete scene.finish;
  }
  if (operation.properties && Object.hasOwn(operation.properties, "letterbox")) {
    scene.letterbox = normalizeLetterbox(scene.letterbox, "properties.letterbox", refuse);
    if (scene.letterbox === undefined) delete scene.letterbox;
  }
  // The scene's own shutter (projectSettings.js normalizeShutterAngle), checked on this call.
  if (operation.properties && Object.hasOwn(operation.properties, "shutterAngle"))
    try { normalizeShutterAngle(scene); } catch (error) { refuse("properties.shutterAngle", error.message.replace(/^shutterAngle /, "")); }
  const problem = backgroundAnimationProblem(scene, previous) || sceneAnimationProblem(scene, previousLayers);
  if (problem) throw new Error(problem);
  // A new length: whole-scene animations end at it (sceneLength.js); the board follows after the whole edit.
  if (operation.properties && Object.hasOwn(operation.properties, "duration") && scene.duration !== previous.duration) {
    const animations = followSceneLength(scene, previous.duration, { fps: document.fps });
    if (animations.length && reports) reports.set(operation, { sceneLength: { was: previous.duration, now: scene.duration, animations } });
  }
}

function applyAddLayerOp(document, scene, operation, { fonts }) {
  // A doodle is drawn here, where the layer it goes around (maybe added just before) and the fonts are known.
  // poses become the layer's path and its Poses animation once it exists (poses.js).
  const { poses, ...properties } = operation.properties?.doodle === undefined
    ? operation.properties || {}
    : withDoodle(operation.properties, { scene, fonts, scenes: document.scenes });
  const added = fitNewText(createLayer(operation.layerType, properties), properties, scene, fonts);
  if (poses !== undefined) applyPoses(added, poses);
  validatePathFillRule([added], properties, "add_layer");
  validateMaskFields([added], properties, "add_layer");
  const problem = animationListProblem(added, [], scene.duration);
  if (problem) throw new Error(problem);
  // Footage goes under a status-line badge on top of the stack (a small overlay that stays
  // seen), so the agent never has to move the badge back above a clip it adds later.
  let at = scene.layers.length;
  if (added.type === "video" || added.type === "image") while (at > 0 && scene.layers[at - 1].move?.name === "status-line") at -= 1;
  scene.layers.splice(at, 0, added);
}

const SCENE_OPS = {
  duplicate_scene(document, scene) {
    document.scenes = duplicateSceneInDocument(document, scene.id).document.scenes;
  },
  bulk_create: applyBulkCreateOp,
  update_scene: applyUpdateSceneOp,
  create_component(_document, scene) {
    scene.isComponent = true;
  },
  insert_component(document, scene, operation) {
    const sourceScene = document.scenes.find((s) => s.id === operation.componentSceneId);
    const instance = createComponentInstance(sourceScene, operation.properties || {});
    const problem = animationListProblem(instance, [], scene.duration);
    if (problem) throw new Error(problem);
    scene.layers.push(instance);
  },
  detach_component(document, scene, operation, { fonts }) {
    document.scenes = detachComponent(document, scene.id, operation.layerId, { fonts }).scenes;
  },
  delete_scene(document, scene) {
    if (document.scenes.length === 1) throw new Error("A document needs at least one scene.");
    document.scenes = document.scenes.filter((s) => s !== scene);
  },
  add_layer: applyAddLayerOp,
  align_layers: (document, scene, operation, { fonts }) => alignSceneLayers(document, scene, operation, fonts),
  group_layers: (document, scene, operation, { fonts }) => groupSceneLayers(document, scene, operation, fonts),
  create_mask: (document, scene, operation, { fonts }) => createSceneMask(document, scene, operation, fonts),
  remove_mask(document, scene, operation, { fonts }) {
    if (typeof operation.layerId !== "string") throw new Error("remove_mask needs layerId: the ID of a mask group.");
    scene.layers = removeMasks(document, scene.id, [operation.layerId], { fonts }).layers;
  },
  ungroup_layer(document, scene, operation, { fonts }) {
    if (typeof operation.layerId !== "string") throw new Error("ungroup_layer needs layerId: the ID of a group layer.");
    scene.layers = ungroupLayers(document, scene.id, [operation.layerId], { fonts }).layers;
  },
  reorder_layer: (_document, scene, operation) => reorderSceneLayer(scene, operation),
  set_layer_flags: (_document, scene, operation) => setSceneLayerFlags(scene, operation),
  move_layers: (document, scene, operation, { fonts }) => moveSceneLayers(document, scene, operation, fonts),
  update_layers: (document, scene, operation, { fonts, reports }) => updateSceneLayers(document, scene, operation, fonts, reports),
  update_animations: (document, scene, operation, { fonts }) => updateSceneAnimations(scene, operation, { document, fonts }),
  rename_animation: (document, scene, operation, { fonts }) => renameSceneAnimation(document, scene, operation, fonts),
  stagger_animations: (document, scene, operation, { fonts }) => staggerSceneAnimations(document, scene, operation, fonts),
};

// ---- Layer-level operation handlers ----

const LAYER_OPS = {
  // frame_shot {sceneId, layerId, size, samples?}: a hand-placed video layer gets kino's own shot
  // layout (footage/layout.js frameShot): a crop around the face or mark, or a card over a blurred
  // copy of itself. `marks` lists burned-in logos the crop keeps out when it can.
  frame_shot(document, scene, layer, operation) {
    if (isEffectivelyLocked(scene.layers, layer.id)) throw new Error("Unlock this layer before framing it.");
    const taken = new Set(document.scenes.flatMap((item) => item.layers.map((entry) => entry.id)));
    const shot = frameShot(scene, layer, { size: operation.size, samples: operation.samples, taken, ...(Array.isArray(operation.marks) ? { marks: operation.marks } : {}) });
    Object.assign(layer, shot.patch);
    if (shot.backdrop) scene.layers.splice(scene.layers.indexOf(layer), 0, shot.backdrop);
  },
  style_text_range(_document, scene, layer, operation, { fonts }) {
    if (layer.type !== "text") throw new Error("Select a text layer before styling a range.");
    if (isEffectivelyLocked(scene.layers, layer.id)) throw new Error("Unlock this text layer before styling a range.");
    const substring = Object.hasOwn(operation, "text");
    if (substring && (Object.hasOwn(operation, "start") || Object.hasOwn(operation, "end")))
      throw new Error("Choose offsets or a substring, not both.");
    let { start, end } = operation;
    if (substring) {
      if (typeof operation.text !== "string" || !operation.text || operation.text.length > 65_536)
        throw new Error("Choose a non-empty substring of at most 65,536 characters.");
      start = layer.text.indexOf(operation.text);
      if (start < 0) throw new Error("That substring was not found in this text layer.");
      end = start + operation.text.length;
    }
    if (!Number.isInteger(start) || !Number.isInteger(end) || end <= start)
      throw new Error("Choose a non-empty text range using integer UTF-16 offsets.");
    const next = withTextStyleRange(layer, start, end, operation.style);
    scene.layers = scene.layers.map((item) => item === layer ? resizeTextLayer(next, fonts) : item);
  },
  replace_media(document, scene, layer, operation, { mediaById }) {
    const read = (id) => mediaById instanceof Map ? mediaById.get(id) : mediaById?.[id];
    const media = read(operation.mediaId);
    if (!media || media.id !== operation.mediaId) throw new Error("The uploaded media was not found. Import the file first.");
    const replacement = layerWithReplacementMedia(layer, media, {
      previousMedia: read(mediaIdFromSource(layer.src)), sceneDuration: scene.duration,
    });
    assertReplacementKeepsOverrides(document, layer, replacement);
    // A field the replacement leaves out is gone (a still keeps no subject boxes).
    for (const key of Object.keys(layer)) if (!Object.hasOwn(replacement, key)) delete layer[key];
    Object.assign(layer, replacement);
  },
  convert_to_shape(_document, scene, layer) {
    scene.layers = scene.layers.map((item) => item === layer ? convertLayerToShape(layer) : item);
  },
  // outline_text {layerId}: the letters become path layers in a group; the text stays, hidden (outlineText.js).
  outline_text(_document, scene, layer, _operation, { fonts }) {
    const { group, letters, hidden } = outlineTextLayers(layer, fonts);
    scene.layers = scene.layers.flatMap((item) => item === layer ? [hidden, group, ...letters] : [item]);
  },
  // set_component_overrides and reset_component_overrides: an instance's own changes to layers of
  // its main component (componentOverrides.js). Paths join source layer IDs with "/" (through
  // nested instances, not groups); parseDocument later drops entries equal to the main component.
  set_component_overrides(document, _scene, layer, operation) {
    const scenesById = new Map(document.scenes.map((item) => [item.id, item]));
    storeOverrides(layer, componentOverridesWithPatch(layer, scenesById, operation.overrides, { replace: operation.replace ?? false }));
  },
  reset_component_overrides(_document, _scene, layer, operation) {
    storeOverrides(layer, componentOverridesWithout(layer.componentOverrides, resetPaths(layer, operation.componentPaths)));
  },
  update_layer(document, scene, layer, operation, { fonts, reports }) {
    let changes = operation.properties?.doodle === undefined ? operation.properties : withDoodle(operation.properties, { scene, fonts, scenes: document.scenes, layer });
    // poses become the layer's path and its Poses animation after the other changes (poses.js).
    const poses = changes?.poses;
    if (poses !== undefined) {
      changes = { ...changes };
      delete changes.poses;
    }
    validatePathFillRule([layer], changes, "update_layer");
    validateMaskFields([layer], changes, "update_layer");
    const previousAnimations = layer.animations;
    const before = { ...layer };
    // axes merge per axis (fontAxes.js): {axes:{wdth:80}} keeps a set wght, {wdth:null} drops one.
    // A script layer's values merge too (scriptLayer.js scriptPatch).
    const properties = scriptPatch(layer, changes?.axes ? { ...changes, axes: mergeAxes(layer.axes, changes.axes) } : changes);
    const next = patchTextLayer(layer, boxStylePatch(layer, properties));
    if (!Object.hasOwn(next, "textStyleRanges")) delete layer.textStyleRanges;
    Object.assign(layer, next, { id: layer.id, type: layer.type });
    if (poses !== undefined) applyPoses(layer, poses);
    // Its presets and volume animations move with it unless this op sets the animations itself.
    if (!Object.hasOwn(operation.properties ?? {}, "animations")) reportMoved(reports, operation, [...carryPresets(before, layer, { document, fonts }), ...carryVolume(before, layer)]);
    const problem = animationListProblem(layer, previousAnimations, scene.duration);
    if (problem) throw new Error(problem);
    // Its cut-outs (cut_out) stay on the same frames of the clip (cutoutTiming.js).
    followClipTiming(scene, before, layer);
  },
  delete_layer(_document, scene, layer) {
    const deleted = new Set([layer.id]);
    let changed = true;
    while (changed) {
      changed = false;
      for (const child of scene.layers) {
        if (deleted.has(child.parentId) && !deleted.has(child.id)) {
          deleted.add(child.id);
          changed = true;
        }
      }
    }
    const gone = scene.layers.filter((l) => deleted.has(l.id));
    scene.layers = scene.layers.filter((l) => !deleted.has(l.id));
    // A move whose last layer or animation went leaves the scene too (its record would otherwise
    // keep counting its techniques in check), and strips its leftover show/hide steps (moveLeftovers.js).
    if (scene.moves?.length) {
      settleDeletedMoves(scene, gone);
      const holds = (l, id) => l.move?.instance === id || animationTreeEntries(l.animations).some(({ animation }) => String(animation.id ?? "").startsWith(`${id}.`));
      scene.moves = scene.moves.filter((entry) => !gone.some((l) => holds(l, entry.id)) || scene.layers.some((l) => holds(l, entry.id)));
    }
  },
  add_animation: addLayerAnimation,
};

// ---- Main dispatcher ----

export const ENGINE_OPERATION_TYPES = Object.freeze([
  ...Object.keys(DOCUMENT_OPS),
  ...AUDIO_CAPTION_OPS,
  ...Object.keys(SCENE_OPS),
  ...ANIMATION_GROUP_OP_TYPES,
  ...Object.keys(LAYER_OPS),
  "update_animation",
  "delete_animation",
]);

export function applyOperations(source, operations, { fonts, mediaBySrc, mediaById, reports, soundLevels } = {}) {
  if (!Array.isArray(operations) || operations.length > 1000)
    throw new Error("Provide an array of at most 1000 editing operations.");
  const document = structuredClone(source);
  const context = { fonts, mediaBySrc, mediaById, reports, soundLevels };
  // A board that tiles the video or its music now follows a small change to that length made by
  // any of these operations (sceneLength.js); measured once before and once after them.
  const boardBefore = boardSpanBefore(document);
  const lengthsBefore = new Map(document.scenes.map((scene) => [scene.id, scene.duration]));

  for (const given of operations) {
    // An op that names a song a song_move split reaches each of its pieces too (songMoves.js).
    for (const operation of songPieceOperations(document, given)) {
      if (!operation || typeof operation !== "object")
        throw new Error("Each operation must be an object.");
      if (Object.hasOwn(DOCUMENT_OPS, operation.type)) {
        DOCUMENT_OPS[operation.type](document, operation, context);
        continue;
      }
      // Cues, captions, beats, sequences and ducking (audioCaptionOperations.js); reports go to the agent.
      if (AUDIO_CAPTION_OPS.has(operation.type)) {
        applyAudioCaptionOperation(document, operation, { fonts, reports });
        continue;
      }
      const scene = document.scenes.find((s) => s.id === operation.sceneId);
      if (!scene) throw new Error(`Scene ${operation.sceneId} was not found.`);
      if (Object.hasOwn(SCENE_OPS, operation.type)) {
        SCENE_OPS[operation.type](document, scene, operation, context);
        continue;
      }
      if (isAnimationGroupOp(operation.type)) {
        applyAnimationGroupOp(document, scene, operation);
        continue;
      }
      const layer = scene.layers.find((l) => l.id === operation.layerId);
      if (!layer) throw new Error(`Layer ${operation.layerId} was not found.`);
      if (Object.hasOwn(LAYER_OPS, operation.type)) {
        LAYER_OPS[operation.type](document, scene, layer, operation, context);
        continue;
      }
      const animation = animationTreeEntries(layer.animations).find(({ animation: item }) => item.id === operation.animationId)?.animation;
      if (!animation) throw new Error(`Animation ${operation.animationId} was not found.`);
      if (operation.type === "update_animation") {
        updateLayerAnimation(document, scene, layer, animation, operation, fonts);
        continue;
      }
      if (operation.type === "delete_animation") {
        deleteLayerAnimation(scene, layer, animation, operation);
        continue;
      }
      throw new Error(`Unsupported editing operation: ${operation.type}`);
    }
  }

  const boardFollow = followBoardLength(document, boardBefore);
  if (boardFollow && reports) reports.set(BOARD_FOLLOW, { boardFollow });
  // A scene given another length by any operation (update_scene, fit_music): the full-frame pictures
  // that hid at its old end hide at the new one, so the end is not bare background.
  for (const scene of document.scenes) {
    const layers = followLastLayers(scene, lengthsBefore.get(scene.id), { fps: document.fps });
    if (layers && reports) reports.set({ type: "layer_follow", sceneId: scene.id }, { layerFollow: { was: lengthsBefore.get(scene.id), now: scene.duration, ...layers } });
  }
  assertAxesInRange(source, document, fonts);
  // A waiver on a layer lapses when the layer is deleted or its file changes (projectSettings.js).
  if (document.checkWaivers?.length) document.checkWaivers = keptWaivers(source, document);
  // follow and audio behaviors save what they read from their layer (behaviorLinks.js).
  return refreshBehaviorLinks(parseDocument(document), { soundLevels });
}

// ---- Scene/layer editing helpers ----

function storeOverrides(layer, overrides) {
  if (Object.keys(overrides).length) layer.componentOverrides = overrides;
  else delete layer.componentOverrides;
}

function resetPaths(layer, componentPaths) {
  if (layer.type !== "component")
    throw new Error("reset_component_overrides needs layerId: the ID of a component instance.");
  if (componentPaths === undefined || componentPaths === null) return null;
  if (!Array.isArray(componentPaths) || componentPaths.length > MAX_OVERRIDES_PER_INSTANCE)
    throw new Error(`reset_component_overrides componentPaths must be null (reset everything) or an array of at most ${MAX_OVERRIDES_PER_INSTANCE} component paths.`);
  for (const componentPath of componentPaths) {
    const problem = componentPathProblem(componentPath);
    if (problem) throw new Error(`reset_component_overrides: "${String(componentPath)}" is not a component path: it ${problem}.`);
  }
  return componentPaths;
}

function alignSceneLayers(document, scene, { layerIds, align }, fonts) {
  if (!Array.isArray(layerIds) || layerIds.length === 0 || layerIds.length > 5000)
    throw new Error("align_layers needs layerIds: an array of 1 to 5000 layer IDs.");
  for (const id of layerIds) {
    if (typeof id !== "string" || !scene.layers.some((l) => l.id === id))
      throw new Error(`Layer ${String(id)} was not found.`);
  }
  if (!ALIGNMENT_IDS.includes(align))
    throw new Error(`align_layers needs align: one of ${ALIGNMENT_IDS.join(", ")}.`);
  if (!alignmentFrame(scene, layerIds, document.scenes, fonts))
    throw new Error("Audio layers have no position on the canvas to align.");
  for (const move of alignLayers(scene, layerIds, align, document.scenes, fonts))
    Object.assign(scene.layers.find((l) => l.id === move.id), move);
}

function groupSceneLayers(document, scene, { layerIds, name, groupId }, fonts) {
  if (!layerIdList(layerIds))
    throw new Error("group_layers needs layerIds: an array of 1 to 5000 layer IDs.");
  if (name !== undefined && (typeof name !== "string" || !name.trim() || name.length > 256))
    throw new Error("group_layers name must be text of 1 to 256 characters.");
  if (groupId !== undefined && (typeof groupId !== "string" || !ID_PATTERN.test(groupId)))
    throw new Error("group_layers groupId must be 1 to 128 letters, digits, or . _ : - characters.");
  scene.layers = groupLayers(document, scene.id, layerIds, { name, id: groupId, fonts }).layers;
}

function createSceneMask(document, scene, { layerIds, maskLayerId, name, groupId, maskInvert, maskMode }, fonts) {
  if (!Array.isArray(layerIds) || layerIds.length < 2 || layerIds.length > 5000 || layerIds.some((id) => typeof id !== "string"))
    throw new Error("create_mask needs layerIds: an array of 2 to 5000 layer IDs.");
  if (maskLayerId !== undefined && typeof maskLayerId !== "string")
    throw new Error("create_mask maskLayerId must be the ID of one of the layerIds.");
  if (name !== undefined && (typeof name !== "string" || !name.trim() || name.length > 256))
    throw new Error("create_mask name must be text of 1 to 256 characters.");
  if (groupId !== undefined && (typeof groupId !== "string" || !ID_PATTERN.test(groupId)))
    throw new Error("create_mask groupId must be 1 to 128 letters, digits, or . _ : - characters.");
  if (maskInvert !== undefined && typeof maskInvert !== "boolean") throw new Error("create_mask maskInvert must be true or false.");
  if (maskMode !== undefined && maskMode !== "luminance" && maskMode !== "alpha") throw new Error('create_mask maskMode must be "luminance" or "alpha".');
  const made = createMask(document, scene.id, layerIds, { maskLayerId, name, id: groupId, fonts });
  scene.layers = maskInvert === undefined && maskMode === undefined ? made.layers
    : made.layers.map((layer) => (layer.id === made.groupId ? { ...layer, ...(maskInvert === undefined ? {} : { maskInvert }), ...(maskMode === undefined ? {} : { maskMode }) } : layer));
}

// maskInvert and maskMode change only a mask layer or a mask group (render.js maskDefinition).
function validateMaskFields(layers, properties, operation) {
  const keys = ["maskInvert", "maskMode"].filter((key) => properties?.[key] != null);
  if (!keys.length) return;
  const masks = (layer) => (properties.isMask ?? layer.isMask) === true || (properties.isMaskGroup ?? layer.isMaskGroup) === true;
  const other = layers.find((layer) => !masks(layer));
  if (other) throw new Error(`${operation} ${keys.join(" and ")} only change a mask layer or a mask group; ${other.name ?? other.id} is neither. Make one with create_mask, then set it on the mask group.`);
}

function validatePathFillRule(layers, properties, operation) {
  if (!properties || !Object.hasOwn(properties, "fillRule")) return;
  if (!Array.isArray(layers) || !layers.length || layers.some((layer) => layer.type !== "path"))
    throw new Error(`${operation} fillRule can only be set on path layers.`);
  if (properties.fillRule !== "nonzero" && properties.fillRule !== "evenodd")
    throw new Error(`${operation} fillRule must be "nonzero" or "evenodd".`);
}

function reorderSceneLayer(scene, { layerId, to }) {
  if (typeof layerId !== "string") throw new Error("reorder_layer needs layerId: the ID of a layer.");
  if (!ORDER_MOVES.includes(to) && !Number.isInteger(to))
    throw new Error('reorder_layer needs to: "front", "back", "forward", "backward", or a whole number (0 is the bottom of its group).');
  scene.layers = reorderLayers(scene.layers, [layerId], to) ?? scene.layers;
}

function setSceneLayerFlags(scene, { layerIds, visible, locked }) {
  if (!layerIdList(layerIds)) throw new Error("set_layer_flags needs layerIds: an array of 1 to 5000 layer IDs.");
  if (visible === undefined && locked === undefined) throw new Error("set_layer_flags needs visible, locked, or both: true or false.");
  for (const [name, value] of [["visible", visible], ["locked", locked]])
    if (value !== undefined && typeof value !== "boolean") throw new Error(`set_layer_flags ${name} must be true or false.`);
  scene.layers = setLayerFlags(scene.layers, layerIds, { visible, locked }) ?? scene.layers;
}

function updateSceneLayers(document, scene, operation, fonts, reports) {
  const { layerIds, properties } = operation;
  if (!layerIdList(layerIds)) throw new Error("update_layers needs layerIds: an array of 1 to 5000 layer IDs.");
  const layers = layerIds.map((id) => {
    const layer = scene.layers.find((l) => l.id === id);
    if (!layer) throw new Error(`Layer ${id} was not found.`);
    return layer;
  });
  validatePathFillRule(layers, properties, "update_layers");
  validateMaskFields(layers, properties, "update_layers");
  const edit = updateLayersEdit(layers, properties);
  scene.layers = editLayers(scene.layers, layerIds, edit, { scenes: document.scenes, fonts });
  const old = new Map(layers.map((layer) => [layer.id, layer]));
  const moved = scene.layers.filter((layer) => old.has(layer.id)).flatMap((layer) => [...carryPresets(old.get(layer.id), layer, { document, fonts }), ...(Object.hasOwn(properties ?? {}, "animations") ? [] : carryVolume(old.get(layer.id), layer))]);
  reportMoved(reports, operation, moved);
  for (const layer of scene.layers) if (old.has(layer.id)) followClipTiming(scene, old.get(layer.id), layer);
}

// update_layer and update_layers: a moved or resized layer's presets move with it (presetMove.js).
function carryPresets(before, layer, { document, fonts }) {
  const { animations, moved } = movePresetAnimations(before, layer, { document, fonts });
  if (moved.length) layer.animations = animations;
  return moved.map((animation) => ({ layerId: layer.id, animationId: animation.id, name: animation.name }));
}

// update_layer and update_layers: a new volume on a sound layer whose Volume animations go to or
// from its old volume scales those animations by new / old, so fades, dips and holds keep their shape.
function carryVolume(before, layer) {
  const [was, now] = [Number(before?.volume ?? 1), Number(layer.volume ?? 1)];
  if ((layer.type !== "audio" && layer.type !== "video") || !(was > 0) || !(now >= 0) || Math.abs(was - now) < 1e-6 || !Array.isArray(layer.animations)) return [];
  const volumes = (animation) => ["from", "to"].filter((side) => typeof animation?.[side]?.volume === "number");
  if (!layer.animations.some((animation) => volumes(animation).some((side) => Math.abs(animation[side].volume - was) < 1e-3))) return [];
  const scale = now / was;
  const changed = [];
  layer.animations = layer.animations.map((animation) => {
    const sides = volumes(animation);
    if (!sides.length) return animation;
    const copy = { ...animation };
    for (const side of sides) copy[side] = { ...animation[side], volume: Math.round(Math.min(MAX_VOLUME, animation[side].volume * scale) * 1000) / 1000 };
    changed.push({ layerId: layer.id, animationId: animation.id, name: animation.name, what: "volume" });
    return copy;
  });
  return changed;
}

function reportMoved(reports, operation, moved) {
  if (moved.length && reports) reports.set(operation, { presetsMoved: moved });
}

function moveSceneLayers(document, scene, { layerIds, position, referenceId, parentId, mask }, fonts) {
  if (!layerIdList(layerIds)) throw new Error("move_layers needs layerIds: an array of 1 to 5000 layer IDs.");
  if (mask !== undefined && typeof mask !== "boolean") throw new Error("move_layers mask must be true or false.");
  if (position === "above" || position === "below") {
    if (typeof referenceId !== "string") throw new Error(`move_layers with position "${position}" needs referenceId: the layer to move next to.`);
    const moved = moveLayers(document, scene.id, layerIds, { side: position, referenceId }, { fonts, mask });
    if (moved) scene.layers = moved.layers;
    return;
  }
  if (position !== "top" && position !== "bottom")
    throw new Error('move_layers needs position: "above" or "below" (with referenceId), or "top" or "bottom" (with parentId, or none for the top level).');
  if (parentId !== undefined && parentId !== null && typeof parentId !== "string")
    throw new Error("move_layers parentId must be the ID of a group, or null for the scene's top level.");
  const moved = moveLayers(document, scene.id, layerIds, { side: position, parentId: parentId ?? null }, { fonts, mask });
  if (moved) scene.layers = moved.layers;
}
