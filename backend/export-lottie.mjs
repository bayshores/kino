// Lottie export: transform decomposition, image asset density sizing, feature validation,
// composition/layer serialization, and rasterized-effect sequence embedding.
import { createHash } from "node:crypto";
import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import { evaluateLayer } from "../engine/animation.js";
import { isAnimationCompatible } from "../engine/animationCompatibility.js";
import { enabledAnimations } from "../engine/animationEnabled.js";
import { effectDefinition } from "../engine/effects/catalog.js";
import { exportFrameCount, exportFrameTime } from "../engine/exportOptions.js";
import { pivotOf } from "../engine/geometry.js";
import { maskStyle, maskSwitchedOff } from "../engine/maskVisibility.js";
import { isFillEnabled } from "../engine/paints.js";
import { captureLayerSvg, heldSceneTime, layerClocks } from "../engine/render.js";
import { isGeneralReveal } from "../engine/reveal.js";
import { backgroundLayer, isBackgroundEnabled } from "../engine/sceneBackground.js";
import { resizeTextLayer } from "../engine/textLayout.js";
import { hasMaterial } from "../engine/typeMaterial.js";
import { claimRasterWorkers, createChromiumRasterizer } from "./chromium-raster.mjs";
import { runExportProcess as runProcess } from "./export-process.mjs";
import { compositionBounds } from "./lottie-bounds.mjs";
import { effectPadding, lottieEffects, transparentEffectBounds } from "./lottie-effects.mjs";
import { inspectLottieImage, resizeLottieImage } from "./lottie-images.mjs";
import { discreteOpacityProperty, lottieFramePosition } from "./lottie-opacity.mjs";
import { collectRasterSequences, DEFAULT_RASTER_SEQUENCE_LIMITS } from "./lottie-raster-sequences.mjs";
import { hasSoftReveal, lottieRevealMask, revealSampleTimes } from "./lottie-reveal.mjs";
import { lottieShapeParts, roundedBoxMask } from "./lottie-shapes.mjs";
import { lottieTextLayers } from "./lottie-text.mjs";
import { vectorLayer } from "./lottie-vector.mjs";
import { holdKeyframesAt, loopRestartFrames, stepFrames, visibilitySwitchFrames } from "./lottie-visibility.mjs";
import { aborted, clamp, colorToRgba, finite, visibleLayerIds, visibleTree } from "./export-media.mjs";
import { chromiumFrameMaps, linkEmbeddedPictures } from "./export-raster.mjs";

// An open-ended video Play (duration 0) runs until the video ends; as a still image it needs a
// finite duration that outlasts any export, because image layers only play with a duration.
const OPEN_PLAY_SECONDS = 1e9;

/** In Lottie a video becomes one still image that keeps the video's Play visibility. */
function lottieVideoStill(layer) {
  return {
    ...layer,
    type: "image",
    lottieFitMode: "contain",
    mediaDuration: layer.mediaDuration > 0 ? layer.mediaDuration : OPEN_PLAY_SECONDS,
    mediaFreeze: layer.mediaFreeze ?? "both",
  };
}

function property(values, dimension = 1) {
  const normalized = values.map((value) =>
    Array.isArray(value) ? value.slice(0, dimension) : [value],
  );
  const same = normalized.every(
    (value) =>
      value.length === normalized[0].length &&
      value.every((part, index) => Math.abs(finite(part) - finite(normalized[0][index])) < 1e-7),
  );
  if (same) return { a: 0, k: dimension === 1 ? normalized[0][0] : normalized[0] };
  const keyframes = normalized.map((value, index) => {
    const next = normalized[index + 1];
    const frame = { t: index, s: value };
    if (next) {
      frame.e = next;
      frame.i = { x: 1, y: 1 };
      frame.o = { x: 0, y: 0 };
    } else frame.h = 1;
    return frame;
  });
  return { a: 1, k: keyframes };
}

function evaluated(layer, time, unitIndex = 0, unitCount = 1, unit = "layer", fonts = undefined) {
  const result = evaluateLayer(layer, time, { unitIndex, unitCount, unit, ...(fonts ? { fonts } : {}) });
  if (result.visible === false) result.opacity = 0;
  return { ...layer, ...result };
}

function localMatrix(layer, state) {
  const x = finite(state.x);
  const y = finite(state.y);
  const width = finite(state.width);
  const height = finite(state.height);
  const rotation = (finite(state.rotation) * Math.PI) / 180;
  const sx = finite(state.scaleX, 1);
  const sy = finite(state.scaleY, 1);
  const cos = Math.cos(rotation);
  const sin = Math.sin(rotation);
  const shear = Math.tan((finite(state.skewX) * Math.PI) / 180);
  let a = cos * sx;
  let b = sin * sx;
  const c = cos * sx * shear - sin * sy;
  const d = sin * sx * shear + cos * sy;
  if (finite(state.skewY)) {
    const shearY = Math.tan((finite(state.skewY) * Math.PI) / 180);
    a += c * shearY;
    b += d * shearY;
  }
  const [cx, cy] = pivotOf(state, width, height);
  return [a, b, c, d, x + cx - a * cx - c * cy, y + cy - b * cx - d * cy];
}

function multiplyMatrix(parent, child) {
  const [a, b, c, d, e, f] = parent;
  const [g, h, i, j, k, l] = child;
  return [a * g + c * h, b * g + d * h, a * i + c * j, b * i + d * j, a * k + c * l + e, b * k + d * l + f];
}

function decompose(matrix, width, height, label, anchor = [width / 2, height / 2]) {
  const [a, b, c, d, e, f] = matrix;
  const sx = Math.hypot(a, b);
  const determinant = a * d - b * c;
  const sy = sx > 1e-12 ? determinant / sx : Math.hypot(c, d);
  const dot = a * c + b * d;
  if (Math.abs(determinant) < 1e-12 && Math.abs(dot) > 1e-8)
    throw new Error(`${label} has a collapsed, sheared transform that Lottie cannot preserve.`);
  const rotation = (sx > 1e-12 ? Math.atan2(b, a) : Math.atan2(-c, d)) * 180 / Math.PI;
  const skew = Math.abs(determinant) > 1e-12 ? -Math.atan(dot / determinant) * 180 / Math.PI : 0;
  return {
    p: [e + a * anchor[0] + c * anchor[1], f + b * anchor[0] + d * anchor[1], 0],
    a: [anchor[0], anchor[1], 0],
    s: [sx * 100, sy * 100, 100],
    r: rotation,
    sk: skew,
  };
}

function imageFitMatrix(state, image) {
  const fitSize = state.lottieFitMode === "contain" ? Math.min : Math.max;
  const fit = fitSize(finite(state.width) / image.sourceWidth, finite(state.height) / image.sourceHeight);
  return [fit, 0, 0, fit,
    (finite(state.width) - image.sourceWidth * fit) / 2,
    (finite(state.height) - image.sourceHeight * fit) / 2];
}

function measureLottieImageAssets(scene, options, images, signal) {
  if (options.imageDPIRatio === "original") return;
  const duration = finite(options.duration, finite(scene.duration, 1));
  const basisProperties = new Set(["width", "height", "rotation", "scaleX", "scaleY", "skewX", "skewY"]);
  const visit = (nodes, parents = []) => {
    for (const { layer, children } of nodes) {
      if (layer.visible === false) continue;
      const chain = [...parents, layer];
      const image = images.get(layer.id);
      if (image) {
        const boundaries = new Set([0, duration]);
        let animated = false;
        const states = chain.map((item) => {
          const operations = enabledAnimations(item.animations).filter((animation) =>
            isAnimationCompatible(item, animation) &&
            Object.keys({ ...animation.from, ...animation.to }).some((key) => basisProperties.has(key)));
          for (const animation of operations) {
            const start = finite(animation.start);
            const end = start + Math.max(0, finite(animation.duration));
            if (start < duration && end > 0) animated = true;
            if (start > 0 && start < duration) boundaries.add(start);
            if (end > 0 && end < duration) boundaries.add(end);
          }
          for (const window of item.playbackWindows ?? []) {
            if (window.start > 0 && window.start < duration) boundaries.add(window.start);
            if (window.end > 0 && window.end < duration) boundaries.add(window.end);
          }
          return operations.length ? null : evaluated(item, 0);
        });
        const measure = (time) => {
          aborted(signal);
          let matrix = [1, 0, 0, 1, 0, 0];
          let imageState;
          for (let index = 0; index < chain.length; index += 1) {
            const state = states[index] ?? evaluated(chain[index], time);
            matrix = multiplyMatrix(matrix, localMatrix(chain[index], state));
            if (index === chain.length - 1) imageState = state;
          }
          matrix = multiplyMatrix(matrix, imageFitMatrix(imageState, image));
          image.maxWidth = Math.max(image.maxWidth, image.sourceWidth * Math.hypot(matrix[0], matrix[1]));
          image.maxHeight = Math.max(image.maxHeight, image.sourceHeight * Math.hypot(matrix[2], matrix[3]));
        };
        if (!animated) measure(0);
        else {
          const times = [...boundaries].sort((left, right) => left - right);
          for (let index = 1; index < times.length; index += 1) {
            const start = times[index - 1], end = times[index];
            for (let sample = 0; sample <= 1000; sample += 1)
              measure(start + (end - start) * sample / 1000);
          }
        }
      }
      visit(children, chain);
    }
  };
  visit(visibleTree(scene));
}

async function prepareLottieImageAssets(scene, options, media, { directory, signal, warnings }) {
  const sources = new Map();
  const images = new Map();
  for (const [id, source] of media.imageSources) {
    aborted(signal);
    const digest = createHash("sha256").update(source.mime).update(source.buffer).digest("hex");
    let image = sources.get(digest);
    if (!image) {
      image = await inspectLottieImage(source, { directory, index: sources.size, signal, runProcess });
      Object.assign(image, { index: sources.size, maxWidth: 0, maxHeight: 0 });
      sources.set(digest, image);
    }
    images.set(id, image);
  }
  if (!images.size) return images;

  measureLottieImageAssets(scene, options, images, signal);
  for (const image of sources.values()) {
    aborted(signal);
    const result = await resizeLottieImage(image, {
      maxWidth: image.maxWidth,
      maxHeight: image.maxHeight,
      imageDPIRatio: options.imageDPIRatio ?? "3x",
      directory,
      index: image.index,
      signal,
      runProcess,
    });
    Object.assign(image, result);
    if (image.clamped && !warnings.some((warning) => warning.code === "lottie-image-clamped")) {
      warnings.push({
        code: "lottie-image-clamped",
        message: "At least one image was too large to be exported at full size. Images in the exported Lottie file may appear slightly blurry.",
      });
    }
  }
  return images;
}

function sampleLayer(layer, times, unitIndex = 0, unitCount = 1, unit = "layer", fonts = undefined) {
  return times.map((time) => evaluated(layer, time, unitIndex, unitCount, unit, fonts));
}

function sampledTransform(layer, matrices, states, label, anchor = null) {
  const decomposed = matrices.map((matrix, index) =>
    decompose(
      matrix,
      finite(states[index].width),
      finite(states[index].height),
      label,
      anchor ?? pivotOf(states[index], finite(states[index].width), finite(states[index].height)),
    ),
  );
  const restarts = new Set([...loopRestartFrames(states), ...stepFrames(states)]);
  const sampled = (values, dimension) => holdKeyframesAt(property(values, dimension), restarts);
  return {
    a: sampled(decomposed.map((item) => item.a), 3),
    p: sampled(decomposed.map((item) => item.p), 3),
    s: sampled(decomposed.map((item) => item.s), 3),
    r: sampled(decomposed.map((item) => item.r)),
    sk: sampled(decomposed.map((item) => item.sk)),
    sa: { a: 0, k: 0 },
    o: states[0]?._lottieOpacity ?? holdKeyframesAt(
      property(states.map((state) => clamp(state.opacity, 0, 1) * 100)),
      new Set([...visibilitySwitchFrames(states), ...restarts]),
    ),
  };
}

function assertLottieFeatures(scene, media = {}) {
  const renderedIds = visibleLayerIds(scene);
  for (const layer of scene.layers) {
    if (!renderedIds.has(layer.id)) continue;
    if (media.effectCoveredIds?.has(layer.id) || media.nativeEffectFills?.has(layer.id)) continue;
    const effect = enabledAnimations(layer.animations).find((animation) => animation.kind === "effect");
    if (effect) throw new Error(`Lottie export cannot yet render ${effectDefinition(effect.effect).label} on layer “${layer.name ?? layer.id}”. Use PNG, video, or GIF export for this effect.`);
    const presetEffect = enabledAnimations(layer.animations).find((animation) => animation.from?.effectPreset || animation.to?.effectPreset);
    if (presetEffect) throw new Error(`Lottie export cannot yet render effect preset ${(presetEffect.to?.effectPreset ?? presetEffect.from.effectPreset).id} on layer “${layer.name ?? layer.id}”. Use PNG, video, or GIF export for this effect.`);
    if (layer.backgroundBlur?.enabled || layer.glass?.enabled)
      throw new Error(`Lottie export could not prepare backdrop effects on layer “${layer.name ?? layer.id}”.`);
    const anyValues = (test) => enabledAnimations(layer.animations).some((animation) =>
      test(animation.from) || test(animation.to) || (animation.keys ?? []).some((key) => test(key.value)));
    const tilted = (values) => ["rotateX", "rotateY"].some((key) => Math.abs(finite(values?.[key])) > 1e-6);
    if (tilted(layer) || anyValues(tilted))
      throw new Error(`Lottie export cannot yet render the 3D tilt (rotateX, rotateY) on layer “${layer.name ?? layer.id}”. Use PNG, video, or GIF export, or set rotateX and rotateY to 0 for Lottie.`);
    const repeated = (values) => finite(values?.repeatCopies, 1) > 1;
    if (repeated(layer) || anyValues(repeated))
      throw new Error(`Lottie export cannot yet render the repeater (repeatCopies) on layer “${layer.name ?? layer.id}”. Use PNG, video, or GIF export, or set repeatCopies to 1 for Lottie.`);
    if (Array.isArray(layer.shadows) && layer.shadows.length)
      throw new Error(`Lottie export cannot render stacked shadows (shadows) on layer “${layer.name ?? layer.id}”. Use PNG, video, or GIF export, or keep one shadow (shadow) for Lottie.`);
    if (Array.isArray(layer.strokes) && layer.strokes.length)
      throw new Error(`Lottie export cannot render stacked strokes (strokes) on layer “${layer.name ?? layer.id}”. Use PNG, video, or GIF export, or keep one stroke (stroke) for Lottie.`);
    if (hasMaterial(layer))
      throw new Error(`Lottie export cannot render a text material (material) on layer “${layer.name ?? layer.id}”. Use PNG, video, or GIF export, or set material to null for Lottie.`);
    if (layer.type === "script")
      throw new Error(`Lottie export cannot hold script layer “${layer.name ?? layer.id}”: its picture is drawn by code each frame. Use PNG, video, or GIF export, or hide the layer for Lottie.`);
    if (["video", "audio"].includes(layer.type))
      throw new Error(`Lottie export does not support ${layer.type} layer “${layer.name ?? layer.id}”.`);
  }
}

const staticTransform = (x = 0, y = 0) => ({
  a: { a: 0, k: [0, 0, 0] },
  p: { a: 0, k: [x, y, 0] },
  s: { a: 0, k: [100, 100, 100] },
  r: { a: 0, k: 0 },
  o: { a: 0, k: 100 },
});

/** Serializes `scene` into a Lottie JSON object. */
function lottieAnimation(scene, options, media, dimensions, fontRegistry, warnings = []) {
  const opacityCache = new WeakMap();
  const clocks = new WeakMap();
  const heldTimes = (layer, times) => {
    if (!clocks.has(layer)) clocks.set(layer, layerClocks(scene.layers, layer));
    const rates = clocks.get(layer);
    return rates.length ? times.map((time) => heldSceneTime(time, rates)) : times;
  };
  const sample = (layer, times, unitIndex = 0, unitCount = 1, unit = "layer") => {
    const at = heldTimes(layer, times);
    let opacity = null;
    if (times === frameTimes) {
      let cache = opacityCache.get(layer);
      if (!cache) opacityCache.set(layer, cache = new Map());
      const key = `${unit}:${unitIndex}:${unitCount}`;
      if (!cache.has(key)) cache.set(key, discreteOpacityProperty(layer, at, { unitIndex, unitCount, unit, fonts: fontRegistry }));
      opacity = cache.get(key);
    }
    return sampleLayer(layer, at, unitIndex, unitCount, unit, fontRegistry)
      .map((state, index) => ({
        ...resizeTextLayer(state, fontRegistry),
        ...(opacity ? { _lottieOpacity: opacity } : {}),
        ...(at === times ? {} : { _stepsAt: `${state._stepsAt ?? ""}held:${at[index]};` }),
      }));
  };
  assertLottieFeatures(scene, media);
  const fps = clamp(options.fps ?? 60, 1, 120);
  const duration = Math.max(1 / fps, finite(options.duration, finite(scene.duration, 1)));
  const frameCount = exportFrameCount(duration, fps);
  const frameTimes = Array.from(
    { length: frameCount + 1 },
    (_, index) => Math.min(frameCount / fps, exportFrameTime(index, fps)),
  );
  let layerIndex = 1;
  const nextIndex = () => layerIndex++;
  const layers = [];
  const assets = [];
  const imageAssetIds = new Map();
  const colorImageAssets = new Map();
  const sceneTree = visibleTree(scene);

  const compLayer = ({ name, refId, width, height, ks = staticTransform(), ...extra }) => ({
    ddd: 0, ind: nextIndex(), ty: 0, nm: name, refId, w: width, h: height,
    sr: 1, ao: 0, ip: 0, op: frameCount, st: 0, bm: 0, ks, ...extra,
  });

  const inlineImage = (color) => {
    if (![color.width, color.height].every((value) => Number.isFinite(value) && value > 0))
      throw new Error("A color glyph has invalid dimensions.");
    const source = /^data:image\/(svg\+xml|png);base64,([A-Za-z0-9+/=]+)$/u.exec(color.href ?? "");
    if (!source) throw new Error("A color glyph must contain an embedded SVG or PNG.");
    const key = createHash("sha256").update(color.href).digest("hex");
    if (colorImageAssets.has(key)) return colorImageAssets.get(key);
    let href = color.href, width = color.pixelWidth, height = color.pixelHeight;
    if (source[1] === "svg+xml") {
      const zoom = Math.min(1, 8192 / color.width, 8192 / color.height);
      width = Math.max(1, Math.ceil(color.width * zoom));
      height = Math.max(1, Math.ceil(color.height * zoom));
      const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}"><image href="${color.href}" width="${width}" height="${height}" preserveAspectRatio="none"/></svg>`;
      href = `data:image/svg+xml;base64,${Buffer.from(svg).toString("base64")}`;
      if (!warnings.some((warning) => warning.code === "lottie-svg-color-glyphs"))
        warnings.push({ code: "lottie-svg-color-glyphs", message: "Color emoji use embedded SVG images to preserve their artwork. Choose a Lottie player that supports SVG image assets; some native mobile players require a custom image loader." });
    }
    if (![width, height].every((value) => Number.isInteger(value) && value > 0 && value <= 8192))
      throw new Error("A color glyph image has invalid pixel dimensions.");
    const result = { refId: `color_glyph_${colorImageAssets.size + 1}`, width, height };
    assets.push({ id: result.refId, w: width, h: height, u: "", p: href, e: 1 });
    colorImageAssets.set(key, result);
    return result;
  };

  const compositionLayer = (content, name, domain, { precompose = false } = {}) => {
    if (content.length === 1 && !precompose) return content[0];
    const refId = `composition_${nextIndex()}`;
    assets.push({ id: refId, w: domain.width, h: domain.height, layers: content.reverse() });
    return compLayer({ name, refId, width: domain.width, height: domain.height });
  };

  const addMatte = (maskNode, addMasked, maskedName, parentMatrix, parentOpacity, target, domain, group = null) => {
    const { invert, mode } = maskStyle(maskNode.layer, group);
    const off = frameTimes.map((time) => maskSwitchedOff(maskNode.layer, time));
    if (off.every(Boolean)) { addMasked(target); return; }
    const maskContent = [], maskedContent = [];
    addLayer(maskNode, parentMatrix, parentOpacity, maskContent, domain);
    addMasked(maskedContent);
    const matte = compositionLayer(maskContent, maskNode.layer.name ?? "Mask", domain);
    const graphic = compositionLayer(maskedContent, maskedName, domain);
    matte.td = 1;
    graphic.tt = (mode === "alpha" ? 1 : 3) + (invert ? 1 : 0);
    graphic.tp = matte.ind;
    if (off.some(Boolean) && !invert) {
      const unmaskedContent = [];
      addMasked(unmaskedContent);
      const unmasked = compositionLayer(unmaskedContent, `${maskedName} (mask off)`, domain, { precompose: true });
      unmasked.ks.o = holdKeyframesAt(property(off.map((value) => (value ? 100 : 0))),
        visibilitySwitchFrames(off.map((value) => ({ visible: !value }))));
      target.push(unmasked);
    }
    target.push(graphic, matte);
  };

  let addLayer;
  const addSiblings = (nodes, parentMatrix, parentOpacity, target = layers, domain = scene, maskGroup = false) => {
    const groupMask = maskGroup ? nodes.findIndex((node) => node.layer.isMask) : -1;
    if (groupMask >= 0 && nodes[groupMask].layer.visible !== false) {
      addSiblings(nodes.slice(0, groupMask), parentMatrix, parentOpacity, target, domain);
      const above = nodes.slice(groupMask + 1);
      if (above.some((node) => node.layer.visible !== false)) {
        addMatte(nodes[groupMask], (content) => addSiblings(above, parentMatrix, parentOpacity, content, domain),
          "Masked layers", parentMatrix, parentOpacity, target, domain, maskGroup === true ? null : maskGroup);
      }
      return;
    }
    const visible = nodes.filter((node) => node.layer.visible !== false);
    for (let index = 0; index < visible.length; index += 1) {
      const node = visible[index];
      if (!node.layer.isMask) { addLayer(node, parentMatrix, parentOpacity, target, domain); continue; }
      const masked = visible[index + 1];
      if (!masked || masked.layer.isMask) throw new Error(`Mask layer “${node.layer.name ?? node.layer.id}” needs a following visible layer.`);
      addMatte(node, (content) => addLayer(masked, parentMatrix, parentOpacity, content, domain),
        masked.layer.name ?? "Masked layer", parentMatrix, parentOpacity, target, domain);
      index += 1;
    }
  };

  const applyEffects = (content, layer, states, matrices, visibleStates, { bounds, transformInChildren = false, contentOrigin = { x: 0, y: 0 } } = {}) => {
    const effects = lottieEffects(states, { property, colorToRgba });
    const fill = media.nativeEffectFills?.get(layer.id);
    if (fill) effects.unshift({ ty: 21, nm: "Duotone (equal colors)", ef: Array.from({ length: 7 }, (_, index) =>
      index === 2 ? { ty: 2, nm: "Color", v: property(fill.map((color) => colorToRgba(color).slice(0, 3).map((channel) => channel / 255)), 3) }
        : { ty: 0, nm: index === 6 ? "Opacity" : "", v: { a: 0, k: index === 6 ? 1 : 0 } }) });
    if (!effects.length) return content;
    const localBounds = bounds ?? compositionBounds([{ layer: { ...layer, animations: [] }, children: [] }], frameTimes, {
      sampleLayer: () => states, localMatrix: () => [1, 0, 0, 1, 0, 0], multiplyMatrix, fonts: fontRegistry, ignoreEffects: new Set([layer.id]),
    });
    const padding = Math.max(...states.map(effectPadding));
    const x = localBounds.x - padding, y = localBounds.y - padding;
    const width = Math.max(1, localBounds.width + padding * 2);
    const height = Math.max(1, localBounds.height + padding * 2);
    const refId = `effects_${nextIndex()}`;
    const localKs = staticTransform(-x, -y);
    if (transformInChildren) {
      const matteAsset = assets.find((asset) => asset.id === content.refId);
      if (!matteAsset?.layers?.length) throw new Error("Aligned stroke effects require a vector composition.");
      matteAsset.w = width;
      matteAsset.h = height;
      for (const drawing of matteAsset.layers) drawing.ks = structuredClone(localKs);
      content = { ...content, w: width, h: height };
      localKs.p = { a: 0, k: [0, 0, 0] };
    }
    assets.push({ id: refId, w: width, h: height, layers: [
      { ...content, ks: localKs },
      transparentEffectBounds(width, height, frameCount, nextIndex),
    ] });
    const effectTransform = sampledTransform(layer, matrices, visibleStates, `Effects on “${layer.name ?? layer.id}”`);
    effectTransform.a = property(states.map((state) => [
      finite(state.width) / 2 - contentOrigin.x - x, finite(state.height) / 2 - contentOrigin.y - y, 0,
    ]), 3);
    return compLayer({ name: layer.name ?? layer.type, refId, width, height, ef: effects, ks: effectTransform });
  };

  const styledBox = (node, states, worldMatrices, effectiveStates, imageLayer = null) => {
    const { layer } = node;
    const group = layer.type === "group";
    const clipped = !group || layer.clipContent;
    const width = Math.max(1, ...states.map((state) => Math.ceil(finite(state.width))));
    const height = Math.max(1, ...states.map((state) => Math.ceil(finite(state.height))));
    const childrenBounds = clipped ? { x: 0, y: 0, width, height }
      : compositionBounds(node.children, frameTimes, { sampleLayer: sample, localMatrix, multiplyMatrix, fonts: fontRegistry });
    const outset = Math.max(0, ...states.map((state) => Math.max(0, finite(state.strokeWidth)) *
      (state.strokeAlign === "inside" ? 0 : state.strokeAlign === "outside" ? 1 : 0.5)));
    const left = Math.floor(Math.min(-outset, childrenBounds.x));
    const top = Math.floor(Math.min(-outset, childrenBounds.y));
    const right = Math.ceil(Math.max(width + outset, childrenBounds.x + childrenBounds.width));
    const bottom = Math.ceil(Math.max(height + outset, childrenBounds.y + childrenBounds.height));
    const domain = { width: Math.max(1, right - left), height: Math.max(1, bottom - top) };
    const offset = staticTransform(-left, -top);
    const content = [];
    const paint = (stroke) => {
      const paintStates = states.map((state) => ({ ...state, opacity: 1, ...(stroke ? { fillEnabled: false } : { strokeWidth: 0 }) }));
      const parts = lottieShapeParts({ ...layer, type: "rectangle" }, paintStates,
        `${layer.name ?? layer.type} ${stroke ? "border" : "background"}`, { property, colorToRgba });
      content.push(vectorLayer([parts], offset, {
        name: `${layer.name ?? layer.type} ${stroke ? "border" : "background"}`, frameCount, nextIndex,
        compose: (items, name) => compositionLayer(items, name, domain),
      }));
    };
    if (group && states.some(isFillEnabled)) paint(false);
    const identity = states.map(() => [1, 0, 0, 1, 0, 0]);
    const opaque = states.map(() => 1);
    if (clipped) {
      const inside = imageLayer ? [imageLayer] : [];
      if (group) addSiblings(node.children, identity, opaque, inside, { width, height }, layer.isMaskGroup === true && layer);
      const refId = `composition_${nextIndex()}`;
      assets.push({ id: refId, w: width, h: height, layers: inside.reverse() });
      content.push(compLayer({ name: `${layer.name ?? layer.type} content`, refId, width, height, ks: offset, hasMask: true, masksProperties: [roundedBoxMask(states)] }));
    } else {
      addSiblings(node.children, states.map(() => [1, 0, 0, 1, -left, -top]), opaque, content, domain, layer.isMaskGroup === true && layer);
    }
    if (states.some((state) => state.strokeWidth > 0)) paint(true);
    const refId = `composition_${nextIndex()}`;
    assets.push({ id: refId, w: domain.width, h: domain.height, layers: content.reverse() });
    const transform = sampledTransform(layer, worldMatrices, effectiveStates, `Box “${layer.name ?? layer.id}”`);
    transform.a = property(states.map((state) => [finite(state.width) / 2 - left, finite(state.height) / 2 - top, 0]), 3);
    return applyEffects(compLayer({ name: layer.name ?? layer.type, refId, width: domain.width, height: domain.height, ks: transform }),
      layer, states, worldMatrices, effectiveStates, { bounds: { x: 0, y: 0, ...domain }, contentOrigin: { x: left, y: top } });
  };

  const addLayerContent = (
    node,
    parentMatrix = Array.from({ length: frameCount + 1 }, () => [1, 0, 0, 1, 0, 0]),
    parentOpacity = Array(frameCount + 1).fill(1),
    target = layers,
    domain = scene,
  ) => {
    const { layer } = node;
    if (layer.visible === false) return;
    const states = sample(layer, frameTimes);
    const parentMatrices = states.map((_, index) => parentMatrix[index]);
    const worldMatrices = states.map((state, index) => multiplyMatrix(parentMatrices[index], localMatrix(layer, state)));
    const childOpacity = states.map((state, index) => parentOpacity[index] * (state.visible === false ? 0 : clamp(state.opacity, 0, 1)));
    const effectiveStates = states.map((state, index) => ({ ...state, opacity: childOpacity[index] }));
    if (layer.type === "group") {
      if (states.some((state) => isFillEnabled(state) || state.strokeWidth > 0)) {
        target.push(styledBox(node, states, worldMatrices, effectiveStates));
        return;
      }
      if (layer.clipContent) {
        const content = [];
        const width = Math.max(1, ...states.map((state) => Math.ceil(finite(state.width))));
        const height = Math.max(1, ...states.map((state) => Math.ceil(finite(state.height))));
        addSiblings(node.children, states.map(() => [1, 0, 0, 1, 0, 0]), states.map(() => 1), content, { width, height }, layer.isMaskGroup === true && layer);
        const refId = `composition_${nextIndex()}`;
        assets.push({ id: refId, w: width, h: height, layers: content.reverse() });
        target.push(applyEffects(compLayer({
          name: layer.name ?? "Clipped group", refId, width, height,
          ks: sampledTransform(layer, worldMatrices, effectiveStates, `Group “${layer.name ?? layer.id}”`),
          hasMask: true, masksProperties: [roundedBoxMask(states)],
        }), layer, states, worldMatrices, effectiveStates, { bounds: { x: 0, y: 0, width, height } }));
        return;
      }
      const bounds = compositionBounds(node.children, frameTimes, { sampleLayer: sample, localMatrix, multiplyMatrix, fonts: fontRegistry });
      const content = [];
      addSiblings(node.children, states.map(() => [1, 0, 0, 1, -bounds.x, -bounds.y]), states.map(() => 1), content, bounds, layer.isMaskGroup === true && layer);
      const refId = `composition_${nextIndex()}`;
      assets.push({ id: refId, w: bounds.width, h: bounds.height, layers: content.reverse() });
      const matrices = worldMatrices.map((matrix) => multiplyMatrix(matrix, [1, 0, 0, 1, bounds.x, bounds.y]));
      target.push(applyEffects(compLayer({
        name: layer.name ?? "Group", refId, width: bounds.width, height: bounds.height,
        ks: sampledTransform(layer, matrices, effectiveStates, `Group “${layer.name ?? layer.id}”`, [0, 0]),
      }), layer, states, matrices, effectiveStates, { bounds: { x: 0, y: 0, width: bounds.width, height: bounds.height } }));
      return;
    }
    if (layer.type === "audio" || layer.type === "video")
      throw new Error(`Lottie export does not support ${layer.type} layer “${layer.name ?? layer.id}”.`);
    const transform = sampledTransform(layer, worldMatrices, effectiveStates, `Layer “${layer.name ?? layer.id}”`);
    if (layer.type === "text") {
      target.push(...lottieTextLayers(
        layer, states[0], frameTimes, frameCount, fps, nextIndex, parentMatrices, parentOpacity,
        { sampleLayer: sample, localMatrix, multiplyMatrix, sampledTransform, property, colorToRgba, applyEffects, inlineImage,
          compose: (content, name, opts) => compositionLayer(content, name, opts?.domain ?? domain, opts),
          warn: (warning) => { if (!warnings.some((known) => known.code === warning.code)) warnings.push(warning); } },
        fontRegistry,
      ));
      return;
    }
    if (layer.type === "image") {
      const image = media.lottieImages.get(layer.id);
      if (!image) throw new Error(`Image layer “${layer.name ?? layer.id}” could not be embedded.`);
      let assetId = imageAssetIds.get(image);
      if (!assetId) {
        assetId = `image_${imageAssetIds.size + 1}`;
        imageAssetIds.set(image, assetId);
        assets.push({ id: assetId, w: image.width, h: image.height, u: "", p: image.href, e: 1 });
      }
      const imageMatrices = states.map((state) =>
        multiplyMatrix(imageFitMatrix(state, image), [image.sourceWidth / image.width, 0, 0, image.sourceHeight / image.height, 0, 0]));
      const imageLayer = {
        ddd: 0, ind: nextIndex(), ty: 2, nm: layer.name ?? "Image", refId: assetId, sr: 1,
        ks: sampledTransform(layer, imageMatrices, states.map((state) => ({ ...state, opacity: 1, _lottieOpacity: null })), `Image “${layer.name ?? layer.id}”`, [0, 0]),
        ao: 0, ip: 0, op: frameCount, st: 0, bm: 0,
      };
      if (states.some((state) => state.strokeWidth > 0)) {
        target.push(styledBox(node, states, worldMatrices, effectiveStates, imageLayer));
        return;
      }
      const width = Math.max(1, ...states.map((state) => Math.ceil(finite(state.width))));
      const height = Math.max(1, ...states.map((state) => Math.ceil(finite(state.height))));
      const refId = `composition_${nextIndex()}`;
      assets.push({ id: refId, w: width, h: height, layers: [imageLayer] });
      target.push(applyEffects(compLayer({ name: layer.name ?? "Image", refId, width, height, ks: transform, hasMask: true, masksProperties: [roundedBoxMask(states)] }),
        layer, states, worldMatrices, effectiveStates));
      return;
    }
    if (!["rectangle", "ellipse", "star", "path"].includes(layer.type))
      throw new Error(`Lottie export does not support layer type “${layer.type}”.`);
    const parts = lottieShapeParts(layer, states, `Layer “${layer.name ?? layer.id}”`,
      { property, colorToRgba, times: heldTimes(layer, frameTimes) });
    target.push(applyEffects(vectorLayer([parts], transform, {
      name: layer.name ?? layer.type, frameCount, nextIndex,
      compose: (content, name) => compositionLayer(content, name, domain),
    }), layer, states, worldMatrices, effectiveStates, { transformInChildren: !!parts.matte }));
  };

  addLayer = (
    node,
    parentMatrix = Array.from({ length: frameCount + 1 }, () => [1, 0, 0, 1, 0, 0]),
    parentOpacity = Array(frameCount + 1).fill(1),
    target = layers,
    domain = scene,
  ) => {
    const { layer } = node;
    if (layer.visible === false) return;
    const sequence = media.rasterEffects?.get(layer.id);
    if (sequence) {
      const bounds = sequence.bounds;
      if (bounds.width > DEFAULT_RASTER_SEQUENCE_LIMITS.maxSide || bounds.height > DEFAULT_RASTER_SEQUENCE_LIMITS.maxSide)
        throw new Error(`Lottie rasterization of layer “${layer.name ?? layer.id}” exceeds the local composition side limit (${DEFAULT_RASTER_SEQUENCE_LIMITS.maxSide}).`);
      const assetIds = media.rasterAssetIds ??= new Map();
      const images = [];
      for (const frame of sequence.frames) {
        const end = Math.min(frame.end, frameCount);
        if (frame.start >= end) continue;
        let assetId = assetIds.get(frame.assetKey);
        if (!assetId) {
          const image = sequence.assets.get(frame.assetKey);
          assetId = `effect_image_${assetIds.size + 1}`;
          assetIds.set(frame.assetKey, assetId);
          assets.push({ id: assetId, w: image.width, h: image.height, u: "", p: `data:image/png;base64,${image.buffer.toString("base64")}`, e: 1 });
        }
        images.push({
          ddd: 0, ind: nextIndex(), ty: 2, nm: `${layer.name ?? layer.type} frame ${frame.start + 1}`,
          refId: assetId, sr: 1, ao: 0, ip: frame.start, op: end, st: 0, bm: 0,
          ks: {
            a: { a: 0, k: [0, 0, 0] }, p: { a: 0, k: [frame.bounds.x - bounds.x, frame.bounds.y - bounds.y, 0] },
            s: { a: 0, k: [frame.bounds.width / frame.width * 100, frame.bounds.height / frame.height * 100, 100] },
            r: { a: 0, k: 0 }, o: { a: 0, k: 100 },
          },
        });
      }
      const refId = `effect_sequence_${nextIndex()}`;
      assets.push({ id: refId, w: bounds.width, h: bounds.height, layers: images.reverse() });
      const states = sample(layer, frameTimes);
      const matrices = states.map((state, index) => multiplyMatrix(parentMatrix[index], localMatrix(layer, state)));
      const transform = sampledTransform(layer, matrices, states.map((state, index) => ({ ...state, opacity: parentOpacity[index], _lottieOpacity: null })), `Raster layer “${layer.name ?? layer.id}”`);
      transform.a = property(states.map((state) => [finite(state.width) / 2 - bounds.x, finite(state.height) / 2 - bounds.y, 0]), 3);
      target.push(compLayer({ name: layer.name ?? layer.type, refId, width: bounds.width, height: bounds.height, ks: transform }));
      return;
    }
    const hasReveal = layer.reveal || enabledAnimations(layer.animations).some((animation) => animation.from?.reveal || animation.to?.reveal);
    const revealTimes = hasReveal ? revealSampleTimes(layer, frameTimes) : frameTimes;
    const states = sample(layer, revealTimes);
    if (!states.some((state) => state.reveal && state.reveal.progress < 1)) {
      addLayerContent(node, parentMatrix, parentOpacity, target, domain);
      return;
    }
    if (states.some((state) => isGeneralReveal(state.reveal) && state.reveal.progress < 1))
      throw new Error(`Lottie export draws only straight wipes up, down, left or right; layer “${layer.name ?? layer.id}” has a wipe with a shape, angle, center or edge band. Use PNG, video, or GIF export, or remove those wipe settings for Lottie.`);
    const frames = revealTimes.map((time) => lottieFramePosition(frameTimes, time));
    const matrices = states.map((state, index) => {
      const frame = frames[index], before = Math.min(frameCount, Math.floor(frame));
      const after = Math.min(frameCount, before + 1), progress = frame - before;
      const parent = parentMatrix[before].map((value, part) => value + (parentMatrix[after][part] - value) * progress);
      return multiplyMatrix(parent, localMatrix(layer, state));
    });
    const content = [];
    addLayerContent(node, parentMatrix, parentOpacity, content, domain);
    if (!content.length) return;
    const wrapper = compositionLayer(content, `${layer.name ?? layer.type} reveal`, domain, { precompose: true });
    wrapper.hasMask = true;
    wrapper.masksProperties = [lottieRevealMask(states, matrices, domain, frames)];
    if (hasSoftReveal(states) && !warnings.some((warning) => warning.code === "lottie-reveal-softness")) {
      warnings.push({
        code: "lottie-reveal-softness",
        message: "Soft Wipe edges are exported as hard clips in Lottie; reveal timing and direction are preserved, but feathering is not.",
      });
    }
    target.push(wrapper);
  };

  addSiblings(sceneTree);
  const backgroundIsStaticSolid = isBackgroundEnabled(scene) && typeof scene.background === "string" &&
    !(Array.isArray(scene.backgroundAnimations) && scene.backgroundAnimations.length > 0);
  const bg = backgroundIsStaticSolid ? colorToRgba(scene.background ?? "transparent") : null;
  if (bg && bg[3] > 0) {
    const bgShape = {
      ty: "gr",
      it: [
        { ty: "rc", d: 1, p: { a: 0, k: [dimensions.width / 2, dimensions.height / 2] }, s: { a: 0, k: [dimensions.width, dimensions.height] }, r: { a: 0, k: 0 }, nm: "Background rectangle", hd: false },
        { ty: "fl", c: { a: 0, k: bg.slice(0, 3).map((channel) => channel / 255) }, o: { a: 0, k: bg[3] * 100 }, r: 1, bm: 0, nm: "Background fill", hd: false },
        { ty: "tr", p: { a: 0, k: [0, 0] }, a: { a: 0, k: [0, 0] }, s: { a: 0, k: [100, 100] }, r: { a: 0, k: 0 }, o: { a: 0, k: 100 }, sk: { a: 0, k: 0 }, sa: { a: 0, k: 0 }, nm: "Transform" },
      ],
      nm: "Background", np: 3, cix: 2, bm: 0, ix: 1, mn: "ADBE Vector Group", hd: false,
    };
    layers.unshift({
      ddd: 0, ind: nextIndex(), ty: 4, nm: "Background", sr: 1,
      ks: { o: { a: 0, k: 100 }, r: { a: 0, k: 0 }, p: { a: 0, k: [0, 0, 0] }, a: { a: 0, k: [0, 0, 0] }, s: { a: 0, k: [100, 100, 100] } },
      ao: 0, shapes: [bgShape], ip: 0, op: frameCount, st: 0, bm: 0,
    });
  }
  if (isBackgroundEnabled(scene) && !backgroundIsStaticSolid) {
    const backgroundLayers = [];
    addLayer({ layer: backgroundLayer(scene), children: [] }, undefined, undefined, backgroundLayers, scene);
    layers.unshift(...backgroundLayers);
  }
  return {
    v: "5.12.2", fr: fps, ip: 0, op: frameCount,
    w: Math.round(finite(scene.width)), h: Math.round(finite(scene.height)),
    nm: String(scene.name ?? "kino"), ddd: 0, assets, layers: layers.reverse(), markers: [],
  };
}

/** Runs the full Lottie export flow (raster effect sequences, image asset resizing, serialization). */
export async function exportLottieScene({ scene, options, media, effectPlan, lottieTimes, frameCount, fps, dimensions, directory, mediaRoot, fonts, machine, signal, warnings, report, gifSlots, videoLimits, flowCacheDir, prepareMedia, setRasterizer }) {
  media.nativeEffectFills = effectPlan.nativeFills;
  media.effectCoveredIds = effectPlan.coveredIds;
  if (effectPlan.targets.length) {
    const rasterDirectory = join(directory, "effect-media");
    await mkdir(rasterDirectory);
    const rasterWarnings = [];
    const rasterMedia = await prepareMedia(scene, options, mediaRoot, {
      directory: rasterDirectory, format: "png-sequence", fps, frameTimes: lottieTimes.slice(0, -1),
      design: false, dimensions, signal, warnings: rasterWarnings, gifSlots, videoLimits, flowCacheDir, scriptLane: "export",
    });
    for (const warning of rasterWarnings) if (!warnings.some((known) => known.code === warning.code &&
      known.layerId === warning.layerId && known.source === warning.source && known.message === warning.message)) warnings.push(warning);
    const density = options.imageDPIRatio === "original" ? 1 : Number.parseInt(options.imageDPIRatio ?? "3x", 10);
    const rasterizer = await createChromiumRasterizer({
      directory: join(directory, "chromium"), mediaDirectory: directory, signal,
      graphics: machine.graphics, claim: claimRasterWorkers(1),
    });
    setRasterizer(rasterizer);
    const { imageFrames, videoFrames } = chromiumFrameMaps(rasterMedia, rasterizer);
    report({ stage: "render", completed: 0, total: effectPlan.targets.length * frameCount });
    media.rasterEffects = await collectRasterSequences(effectPlan.targets, lottieTimes.slice(0, -1), {
      signal, onProgress: report,
      rasterize: (svg, width, height) => rasterizer.render(linkEmbeddedPictures(svg, rasterizer, rasterMedia.directory), width, height),
      capture: (target, time) => captureLayerSvg(scene, target.id, time, {
        raster: false, rasterScale: { x: density, y: density }, embedMedia: rasterMedia.images,
        imageFrames, videoFrames, fonts, luts: rasterMedia.luts, lineArt: rasterMedia.lineArt, levels: rasterMedia.levels,
      }),
    });
    for (const description of effectPlan.descriptions) warnings.push({
      code: "lottie-effect-rasterized", layerId: description.id, layerName: description.name, effects: description.effects,
      message: `${description.effects.join(", ")} on layer “${description.name}” uses an embedded raster image sequence in Lottie (${fps} fps, ${density}× local resolution).`,
    });
  }
  const lottieScene = { ...scene, layers: scene.layers.map((layer) => (media.lottieVideoLayerIds.has(layer.id) ? lottieVideoStill(layer) : layer)) };
  assertLottieFeatures(lottieScene, media);
  media.lottieImages = await prepareLottieImageAssets(lottieScene, { ...options, duration: frameCount / fps }, media, { directory, signal, warnings });
  const lottieSize = { width: Math.max(1, Math.round(finite(lottieScene.width))), height: Math.max(1, Math.round(finite(lottieScene.height))) };
  const animation = lottieAnimation(lottieScene, options, media, lottieSize, fonts, warnings);
  aborted(signal);
  if (!effectPlan.targets.length) report({ stage: "render", completed: 1, total: 1 });
  return Buffer.from(JSON.stringify(animation));
}
