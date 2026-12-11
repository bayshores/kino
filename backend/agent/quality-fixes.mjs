// Translates tool-neutral quality checker fixes (engine/quality/) into agent edit operations
// using layer names/codes and safe IDs (backend/agent/quality.mjs).
import { shiftAnimation } from "../../engine/animationShift.js";
import { isComposedAnimation } from "../../engine/animationTree.js";
import { evaluateLayer } from "../../engine/animation.js";
import { moveLayerByWorldDelta } from "../../engine/geometry.js";
import { judderBlurId } from "../../engine/quality/techniques.js";
import { round as round3 } from "../../engine/numbers.js";
import { refName } from "./describe.mjs";
import { keyedProperties } from "./overridden-values.mjs";

const LAYER_FIXES = new Set(["transform", "plate", "motion", "retime", "smear"]);
const familyKey = (family) => String(family ?? "").split(",")[0].trim().replace(/^["']|["']$/g, "").toLowerCase();

/** How a finding's item is named: its layer's name or code, a component copy as instance>layer. */
export function refOfItem(item, model, codes) {
  if (!item) return refName(model.sceneId, codes);
  const source = item.source ?? {};
  if (source.sceneBackground) return `${refName(model.sceneId, codes)}.background`;
  if (source.componentBackground) return `${refName(source.instanceId, codes)}.background`;
  if (source.componentPath) return `${refName(source.instanceId, codes)}›${refName(source.layerId, codes)}`;
  return refName(source.layerId ?? item.id, codes);
}

/** The layer in the document a finding's item stands for, and the scene it is in. */
export function sourceLayer(document, item) {
  const source = item?.source;
  if (!source || source.sceneBackground || source.componentBackground) return null;
  const scene = document.scenes.find((entry) => entry.id === source.sceneId);
  const layer = scene?.layers.find((entry) => entry.id === source.layerId);
  return layer ? { scene, layer } : null;
}

const componentHint = (item, model, codes, withScene = true) =>
  `${refOfItem(item, model, codes)} is a copy of a component; change it in the component's scene${withScene ? ` (${refName(item.source.sceneId, codes)})` : ""}.`;

/**
 * Resolves a model item to its directly editable layer/scene, or returns a refusal hint when the
 * item is missing or lives inside a component copy.
 */
function editableLayer(itemId, model, document, codes, { withScene = true, fallback } = {}) {
  const item = model.itemOf(itemId);
  const found = sourceLayer(document, item);
  if (!found || item.source.componentPath) {
    return { item, found: null, hint: fallback ?? (item ? componentHint(item, model, codes, withScene) : undefined) };
  }
  return { item, found, hint: null };
}

/**
 * The update_animation properties that move each of `animations` by (dx, dy) in the layer's
 * own space, as [{animation, properties}]. With `scale`, animated scale values scale by it too.
 */
function shiftedAnimations(animations, dx, dy, scale = 1) {
  const changes = [];
  const position = (value, change) => Math.round((value + change) * 1e6) / 1e6 + 0;
  const scaled = (values) => {
    if (scale === 1 || !values || typeof values !== "object" || !("scaleX" in values || "scaleY" in values)) return values;
    const times = (value) => (Number.isFinite(value) ? Math.round(value * scale * 1e4) / 1e4 : value);
    return { ...values, ...("scaleX" in values ? { scaleX: times(values.scaleX) } : {}), ...("scaleY" in values ? { scaleY: times(values.scaleY) } : {}) };
  };
  for (const animation of Array.isArray(animations) ? animations : []) {
    if (!animation || typeof animation !== "object") continue;
    const moved = dx || dy ? shiftAnimation({ ...animation, animations: undefined }, dx, dy, position) : animation;
    const next = { from: scaled(moved.from), to: scaled(moved.to), motionPath: moved.motionPath };
    let properties = Object.fromEntries(["from", "to", "motionPath"].filter((key) => next[key] !== animation[key]).map((key) => [key, next[key]]));
    if (animation.keys?.length) {
      const keys = moved.keys.map((key) => ({ ...key, value: scaled(key.value) }));
      properties = keys.some((key, index) => key.value !== animation.keys[index].value) ? { keys } : {};
    }
    if (Object.keys(properties).length) changes.push({ animation, properties });
    if (isComposedAnimation(animation)) changes.push(...shiftedAnimations(animation.animations, dx, dy, scale));
  }
  return changes;
}

function nearestWeight(fonts, family, weight, style = "normal") {
  if (!fonts?.resolve) return weight;
  try {
    const face = fonts.resolve({ fontFamily: family, fontWeight: weight, fontStyle: style });
    if (familyKey(face.family) !== familyKey(family)) return weight;
    return face.font?.variationAxes?.wght ? weight : Number(face.weight) || weight;
  } catch { return weight; }
}

function freeUniqueId(taken, base) {
  if (!taken.has(base)) return base;
  for (let number = 2; ; number += 1) if (!taken.has(`${base}-${number}`)) return `${base}-${number}`;
}

const freeId = (scene, base) => freeUniqueId(new Set(scene.layers.map((layer) => layer.id)), base);
const freeAnimationId = (scene, base) => freeUniqueId(
  new Set(scene.layers.flatMap((layer) => (Array.isArray(layer.animations) ? layer.animations : []).map((animation) => animation?.id))),
  base,
);

/**
 * The animations that show or hide a layer, or fade it, copied for a layer drawn with it (a
 * plate under a text): show and hide as they are, and only the opacity of the others, times `opacity`.
 */
export function timingCopies(animations, opacity) {
  const copies = [];
  for (const animation of Array.isArray(animations) ? animations : []) {
    if (!animation || typeof animation !== "object" || animation.enabled === false) continue;
    const intensity = animation.intensity !== undefined ? { intensity: animation.intensity } : {};
    if (animation.kind === "show" || animation.kind === "hide") {
      copies.push({ kind: animation.kind, name: animation.name ?? animation.kind, start: animation.start });
      continue;
    }
    if (animation.keys?.length && animation.kind === "custom") {
      const key = Number.isFinite(animation.to?.speed) ? "speed" : Number.isFinite(animation.to?.opacity) ? "opacity" : null;
      if (key) {
        copies.push({
          kind: "custom", name: `${animation.name ?? "Fade"} (copy)`, start: animation.start, duration: animation.duration,
          easing: animation.easing ?? "smooth", ...intensity,
          keys: animation.keys.map((entry) => ({ ...entry, value: { [key]: key === "speed" ? entry.value.speed : round3(entry.value.opacity * opacity) } })),
        });
      }
      continue;
    }
    if (Number.isFinite(animation.to?.speed)) {
      copies.push({ kind: "custom", name: animation.name ?? "Speed", start: animation.start, duration: animation.duration, easing: animation.easing, ...intensity, from: { speed: animation.from?.speed ?? 1 }, to: { speed: animation.to.speed } });
      continue;
    }
    const from = animation.from?.opacity, to = animation.to?.opacity;
    if (!Number.isFinite(from) && !Number.isFinite(to)) continue;
    copies.push({
      kind: ["in", "out"].includes(animation.kind) ? animation.kind : "custom", name: `${animation.name ?? "Fade"} (copy)`,
      start: animation.start, duration: animation.duration, easing: animation.easing ?? "smooth", ...intensity,
      ...(Number.isFinite(from) ? { from: { opacity: round3(from * opacity) } } : {}),
      ...(Number.isFinite(to) ? { to: { opacity: round3(to * opacity) } } : {}),
    });
  }
  return copies;
}

/**
 * The polish fixes that change a layer and its animations (engine/quality/rules/polish.js), as
 * {fix: ops, auto}; null for other fix kinds.
 */
function layerFix(fix, model, document, codes) {
  if (!LAYER_FIXES.has(fix.kind)) return null;
  const { found, hint } = editableLayer(fix.itemId, model, document, codes, { withScene: false });
  if (!found) return { fix: hint, auto: false };
  const { layer, scene } = found;
  const ref = refName(layer.id, codes);
  const sceneField = scene.id !== model.sceneId ? { sceneId: refName(scene.id, codes) } : {};
  const auto = Boolean(fix.auto);
  const updates = (changes) => changes.map(({ animation, properties }) => ({ op: "update_animation", animationId: refName(animation.id, codes), ...sceneField, properties }));

  if (fix.kind === "transform") {
    const place = moveLayerByWorldDelta(layer, scene.layers, fix.dx, fix.dy);
    const [x, y] = [Math.round(place.x), Math.round(place.y)];
    const properties = { x, y, scaleX: round3((layer.scaleX ?? 1) * fix.scale), scaleY: round3((layer.scaleY ?? 1) * fix.scale) };
    return { fix: [{ op: "update_layer", layerId: ref, ...sceneField, properties }, ...updates(shiftedAnimations(layer.animations, x - (layer.x ?? 0), y - (layer.y ?? 0), fix.scale))], auto };
  }
  if (fix.kind === "plate") {
    if (layer.parentId) return { fix: "Put a solid plate under the text (add_layer a rectangle, then move_layers below it).", auto: false };
    const name = freeId(scene, `${layer.id}-plate`);
    const { box } = fix;
    const properties = { name, role: "decor", x: box.x0, y: box.y0, width: box.x1 - box.x0, height: box.y1 - box.y0, fill: fix.fill, opacity: fix.opacity, radius: fix.radius };
    const animations = timingCopies(layer.animations, fix.opacity).map((animation, index) => ({ animation: { id: `${name}.${index + 1}`, ...animation } }));
    return {
      fix: [
        { op: "add_layer", ...sceneField, layerType: "rectangle", properties, ...(animations.length ? { animations } : {}) },
        { op: "move_layers", ...sceneField, layerIds: [name], position: "below", referenceId: ref },
      ],
      auto,
    };
  }
  if (fix.kind === "motion") {
    const state = evaluateLayer(layer, fix.start);
    const end = fix.start + fix.duration;
    let from, to, change;
    if (fix.technique === "slow-push") {
      from = { scaleX: round3(state.scaleX ?? 1), scaleY: round3(state.scaleY ?? 1) };
      to = { scaleX: round3(from.scaleX * fix.scale), scaleY: round3(from.scaleY * fix.scale) };
      change = (values) => ({ ...values, ...("scaleX" in values ? { scaleX: round3(values.scaleX * fix.scale) } : {}), ...("scaleY" in values ? { scaleY: round3(values.scaleY * fix.scale) } : {}) });
      if (fix.dx || fix.dy) {
        const place = moveLayerByWorldDelta(layer, scene.layers, fix.dx ?? 0, fix.dy ?? 0);
        const [dx, dy] = [place.x - (layer.x ?? 0), place.y - (layer.y ?? 0)];
        const [x, y] = [round3(state.x ?? layer.x ?? 0), round3(state.y ?? layer.y ?? 0)];
        Object.assign(from, { x, y });
        Object.assign(to, { x: round3(x + dx), y: round3(y + dy) });
        const scaled = change;
        change = (values) => ({ ...scaled(values), ...("x" in values ? { x: round3(values.x + dx) } : {}), ...("y" in values ? { y: round3(values.y + dy) } : {}) });
      }
    } else if (fix.technique === "type-kinetic") {
      from = { letterSpacing: round3(state.letterSpacing ?? 0) };
      to = { letterSpacing: round3(from.letterSpacing + fix.spacing) };
      change = (values) => ("letterSpacing" in values ? { ...values, letterSpacing: round3(values.letterSpacing + fix.spacing) } : values);
    } else {
      const place = moveLayerByWorldDelta(layer, scene.layers, fix.dx, fix.dy);
      const [dx, dy] = [place.x - (layer.x ?? 0), place.y - (layer.y ?? 0)];
      const keys = [...(fix.dx ? ["x"] : []), ...(fix.dy ? ["y"] : [])];
      from = Object.fromEntries(keys.map((key) => [key, round3(state[key] ?? 0)]));
      to = Object.fromEntries(keys.map((key) => [key, round3(from[key] + (key === "x" ? dx : dy))]));
      change = (values) => ({ ...values, ...("x" in values ? { x: round3(values.x + dx) } : {}), ...("y" in values ? { y: round3(values.y + dy) } : {}) });
    }
    const names = { "slow-push": "Slow push", "type-kinetic": "Letters spread", drift: "Drift" };
    const overlap = (animation) => Math.min(end, animation.start + (animation.duration ?? 0)) - Math.max(fix.start, animation.start);
    const animations = Array.isArray(layer.animations) ? layer.animations : [];
    const held = fix.technique === "slow-push" && (fix.dx || fix.dy || fix.card)
      ? animations.find((animation) => animation?.kind === "custom" && !animation.keys && animation.from && animation.to && "scaleX" in animation.to && overlap(animation) >= 0.6 * fix.duration)
      : null;
    if (held) {
      const start = { x: layer.x ?? 0, y: layer.y ?? 0, scaleX: 1, scaleY: 1, ...held.from };
      const next = { ...held.to, scaleX: round3(start.scaleX * fix.scale), scaleY: round3(start.scaleY * fix.scale), x: round3(start.x + ((to.x ?? 0) - (from.x ?? 0))), y: round3(start.y + ((to.y ?? 0) - (from.y ?? 0))) };
      const old = { ...start, ...held.to };
      const heldEnd = held.start + (held.duration ?? 0);
      const shift = (values) => Object.fromEntries(Object.entries(values).map(([key, value]) => [key, key in next && typeof value === "number"
        ? round3(key.startsWith("scale") ? value * (next[key] / (old[key] || 1)) : value + next[key] - old[key]) : value]));
      const after = animations.filter((animation) => animation !== held && animation?.from && animation.start >= heldEnd - 1e-3 && JSON.stringify(shift(animation.from)) !== JSON.stringify(animation.from));
      return {
        fix: [
          { op: "update_animation", animationId: refName(held.id, codes), ...sceneField, properties: { easing: fix.easing, from: start, to: next } },
          ...after.map((animation) => ({ op: "update_animation", animationId: refName(animation.id, codes), ...sceneField, properties: keyedProperties(animation, { from: shift(animation.from) }) })),
        ],
        auto,
      };
    }
    const add = { op: "add_animation", layerId: ref, ...sceneField, animation: { id: freeAnimationId(scene, `${layer.id}.hold`), kind: "custom", name: names[fix.technique] ?? "Hold motion", start: fix.start, duration: fix.duration, easing: fix.easing, from, to } };
    const later = animations.filter((animation) => animation?.from && animation.start >= end - 1e-3 && change(animation.from) !== animation.from && JSON.stringify(change(animation.from)) !== JSON.stringify(animation.from));
    return {
      fix: [add, ...later.map((animation) => ({ op: "update_animation", animationId: refName(animation.id, codes), ...sceneField, properties: keyedProperties(animation, { from: change(animation.from) }) }))],
      auto,
    };
  }
  if (fix.kind === "smear") {
    const stretch = judderBlurId(layer.id, fix.animations[0]?.start ?? 0);
    return {
      fix: fix.animations.map((animation, index) => ({
        op: "add_animation", layerId: ref, ...sceneField,
        animation: { id: freeAnimationId(scene, `${stretch}.${index + 1}`), kind: "effect", effect: "directional-blur", name: "Motion blur", ...animation },
      })),
      auto,
    };
  }
  // retime: end the text's exit and hide by `end`, or start its entrance and show at `start`.
  const animations = Array.isArray(layer.animations) ? layer.animations : [];
  const ops = [];
  const set = (animation, start) => ops.push({ op: "update_animation", animationId: refName(animation.id, codes), ...sceneField, properties: { start: round3(start) } });
  if (fix.end != null) {
    for (const animation of animations.filter((entry) => entry.kind === "out")) if (animation.start + (animation.duration ?? 0) > fix.end) set(animation, Math.max(0, fix.end - (animation.duration ?? 0)));
    for (const animation of animations.filter((entry) => entry.kind === "hide" && entry.start > fix.end)) set(animation, fix.end);
    if (!animations.some((entry) => entry.kind === "hide")) ops.push({ op: "add_animation", layerId: ref, ...sceneField, animation: { id: freeAnimationId(scene, `${layer.id}.leave`), kind: "hide", name: "Hide", start: fix.end } });
  } else {
    const delay = fix.start - Math.min(...animations.filter((entry) => entry.kind === "in" || entry.kind === "show").map((entry) => entry.start), fix.start);
    for (const animation of animations.filter((entry) => (entry.kind === "in" || entry.kind === "show") && entry.start < fix.start)) set(animation, animation.start + delay);
    if (!animations.some((entry) => entry.kind === "in" || entry.kind === "show")) ops.push({ op: "add_animation", layerId: ref, ...sceneField, animation: { id: freeAnimationId(scene, `${layer.id}.arrive`), kind: "show", name: "Show", start: fix.start } });
  }
  return ops.length ? { fix: ops, auto } : null;
}

/** Turns a neutral fix into edit operations (agent names), or an instruction. */
export function fixOps(fix, finding, model, document, codes, fonts = null) {
  if (!fix) return { fix: undefined, auto: false };
  if (fix.kind === "group") {
    const parts = fix.changes.map((change) => fixOps({ ...change, auto: fix.auto }, finding, model, document, codes, fonts));
    const hint = parts.find((part) => typeof part.fix !== "object" || part.fix === null);
    if (hint) return { fix: hint.fix, auto: false };
    return { fix: parts.flatMap((part) => [part.fix].flat()), auto: parts.every((part) => part.auto) };
  }
  const placed = layerFix(fix, model, document, codes);
  if (placed) return placed;
  const itemOf = (id) => model.itemOf(id);
  const sceneField = (sceneId) => (sceneId && sceneId !== model.sceneId ? { sceneId: refName(sceneId, codes) } : {});
  const auto = Boolean(fix.auto);
  const oneOrMany = (ops) => (ops.length === 1 ? ops[0] : ops);

  if (fix.kind === "animation") {
    const { found, hint } = editableLayer(fix.itemId, model, document, codes, { withScene: false });
    if (!found) return { fix: hint, auto: false };
    return { fix: { op: "update_animation", animationId: refName(fix.animationId, codes), ...sceneField(found.scene.id), properties: fix.properties }, auto };
  }
  if (fix.kind === "hint") return { fix: fix.text, auto: false, ...(fix.call ? { call: fix.call } : {}) };
  if (fix.kind === "frame_shot") {
    const { found } = editableLayer(fix.itemId, model, document, codes);
    if (!found || found.layer.parentId) return { fix: fix.text, auto: false };
    return { fix: { op: "frame_shot", layerId: refName(found.layer.id, codes), ...sceneField(found.scene.id) }, auto };
  }
  if (fix.kind === "reorder") {
    const a = editableLayer(fix.itemId, model, document, codes);
    const b = editableLayer(fix.aboveId, model, document, codes);
    if (!a.found || !b.found) return { fix: a.item ? `Move ${refOfItem(a.item, model, codes)} above ${refOfItem(b.item, model, codes)} in the layer order.` : undefined, auto: false };
    return { fix: { op: "move_layers", ...sceneField(a.found.scene.id), layerIds: [refName(a.found.layer.id, codes)], position: "above", referenceId: refName(b.found.layer.id, codes) }, auto };
  }
  if (fix.kind === "layer") return { fix: { op: "update_layer", layerId: refName(fix.layerId, codes), properties: fix.properties }, auto };
  if (fix.kind === "tween" || fix.kind === "tweens") {
    const list = fix.kind === "tween" ? [fix] : fix.changes;
    const ops = list.map(({ tweenId, properties }) => {
      const tween = model.tweens.find((entry) => entry.id === tweenId);
      const animationId = tween?.source?.animationId;
      return animationId ? { op: "update_animation", animationId: refName(animationId, codes), ...sceneField(tween.source.sceneId), properties } : null;
    });
    if (!ops.length || ops.some((op) => !op)) {
      const item = itemOf(list[0]?.itemId ?? finding.itemId);
      return { fix: item?.source?.componentPath ? componentHint(item, model, codes) : "Change the animation's timing as described.", auto: false };
    }
    const fromCopy = list.some((entry) => itemOf(entry.itemId)?.source?.componentPath);
    return { fix: oneOrMany(ops), auto: auto && !fromCopy };
  }
  if (fix.kind === "fades") {
    const ops = fix.changes.flatMap(({ itemId, tweenId, mode, start, end, unblur }) => {
      const { found } = editableLayer(itemId, model, document, codes);
      if (!found) return [null];
      const fade = { op: "add_animation", layerId: refName(found.layer.id, codes), ...sceneField(found.scene.id), id: freeAnimationId(found.scene, `${found.layer.id}.fade-${mode}`), preset: "preset-fade", mode, start: round3(start), duration: round3(Math.max(0.05, end - start)) };
      if (!unblur) return [fade];
      const animationId = model.tweens.find((entry) => entry.id === tweenId)?.source?.animationId;
      const animation = found.layer.animations?.find((entry) => entry.id === animationId);
      if (!animation) return [null];
      const target = { animationId: refName(animation.id, codes), ...sceneField(found.scene.id) };
      const preset = animation.preset?.id;
      if (preset === "blur") return [{ op: "update_animation", ...target, properties: { preset: { id: "fade", mode: "in" } } }];
      if (preset === "blur-slide") {
        const { direction, distance } = animation.preset.parameters ?? {};
        return [{ op: "update_animation", ...target, properties: { preset: { id: "slide", mode: "in", parameters: { direction: direction ?? "up", distance: distance ?? 50 } } } }, fade];
      }
      const without = (values) => Object.fromEntries(Object.entries(values ?? {}).filter(([key]) => key !== "blur"));
      const [from, to] = [without(animation.from), without(animation.to)];
      if (!Object.keys(from).length && !Object.keys(to).length) return [{ op: "delete_animation", ...target }, fade];
      return [{ op: "update_animation", ...target, properties: { from, to } }, fade];
    });
    if (!ops.length || ops.some((op) => !op)) {
      const item = itemOf(fix.changes[0]?.itemId ?? finding.itemId);
      return { fix: item ? componentHint(item, model, codes) : "Add a fade with the same timing as the exit or entrance named.", auto: false };
    }
    return { fix: oneOrMany(ops), auto };
  }
  if (fix.kind === "remove") {
    if (fix.move) return { fix: { op: "move", name: fix.move.name, id: fix.move.id, remove: true, scene: refName(model.sceneId, codes) }, auto };
    if (fix.layerItemId) {
      const found = sourceLayer(document, itemOf(fix.layerItemId));
      if (!found) return { fix: "Take the effect off.", auto: false };
      return { fix: { op: "delete_layer", layerId: refName(found.layer.id, codes), ...sceneField(found.scene.id) }, auto };
    }
    return { fix: oneOrMany(fix.animationIds.map((animationId) => ({ op: "delete_animation", animationId: refName(animationId, codes) }))), auto };
  }
  if (fix.kind === "delete_item") {
    const { found, hint } = editableLayer(fix.itemId, model, document, codes);
    if (!found) return { fix: hint, auto: false };
    return { fix: { op: "delete_layer", layerId: refName(found.layer.id, codes), ...sceneField(found.scene.id) }, auto: false };
  }
  if (fix.kind === "item") {
    const item = itemOf(fix.itemId);
    if (item?.source?.sceneBackground) {
      const properties = "fill" in fix.properties ? { background: fix.properties.fill } : fix.properties;
      return { fix: { op: "update_scene", sceneId: refName(model.sceneId, codes), properties }, auto };
    }
    const found = sourceLayer(document, item);
    if (!found) return { fix: item ? componentHint(item, model, codes) : undefined, auto: false };
    return { fix: { op: "update_layer", layerId: refName(found.layer.id, codes), ...sceneField(found.scene.id), properties: fix.properties }, auto: auto && !item.source.componentPath };
  }
  if (fix.kind === "move") {
    const { found, hint } = editableLayer(fix.itemId, model, document, codes);
    if (!found) return { fix: hint, auto: false };
    const { layer, scene } = found;
    const place = moveLayerByWorldDelta(layer, scene.layers, fix.dx, fix.dy);
    const [x, y] = [Math.round(place.x), Math.round(place.y)];
    const ops = [
      { op: "update_layer", layerId: refName(layer.id, codes), ...sceneField(scene.id), properties: { x, y } },
      ...shiftedAnimations(layer.animations, x - (layer.x ?? 0), y - (layer.y ?? 0)).map(({ animation, properties }) =>
        ({ op: "update_animation", animationId: refName(animation.id, codes), ...sceneField(scene.id), properties })),
    ];
    return { fix: oneOrMany(ops), auto };
  }
  if (fix.kind === "font") {
    const items = fix.itemIds.map(itemOf);
    const layers = items.map((item) => sourceLayer(document, item)).filter(Boolean);
    if (!layers.length) return { fix: `Set the font of these layers to ${fix.family}${fix.weight ? ` ${fix.weight}` : ""} with set_font.`, auto: false };
    const byWeight = new Map();
    for (const { layer } of layers) {
      const weight = fix.nearest ? nearestWeight(fonts, fix.family, Number(layer.fontWeight) || 400, fix.style ?? layer.fontStyle ?? "normal") : fix.weight ?? null;
      if (!byWeight.has(weight)) byWeight.set(weight, []);
      const id = refName(layer.id, codes);
      if (!byWeight.get(weight).includes(id)) byWeight.get(weight).push(id);
    }
    const ops = [...byWeight].map(([weight, layerIds]) => ({ op: "set_font", layerIds, family: fix.family, ...(weight ? { weight } : {}), ...(fix.style ? { style: fix.style } : {}) }));
    return { fix: oneOrMany(ops), auto: auto && !items.some((item) => item?.source?.componentPath) };
  }
  if (fix.kind === "layer_animation") return { fix: { op: "update_animation", animationId: refName(fix.animationId, codes), properties: fix.properties }, auto };
  if (fix.kind === "add_layer_animation") {
    const scene = document.scenes.find((entry) => entry.id === model.sceneId);
    return { fix: { op: "add_animation", layerId: refName(fix.layerId, codes), animation: { id: freeAnimationId(scene, `${fix.layerId}.fade-out`), ...fix.animation } }, auto };
  }
  if (fix.kind === "match_references") return { fix: { op: "match_references", sceneId: refName(model.sceneId, codes), ...(fix.lower ? { lower: true } : {}), made: false }, auto };
  if (fix.kind === "scene") return { fix: { op: "update_scene", sceneId: refName(model.sceneId, codes), properties: fix.properties }, auto };
  if (fix.kind === "project") return { fix: { op: "update_project", properties: fix.properties }, auto };
  return { fix: undefined, auto: false };
}
