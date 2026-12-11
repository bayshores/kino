import { layoutText, textUnits, glyphPath, glyphDrawBounds, resizeTextLayer } from "./textLayout.js";
import { defaultFonts } from "./fonts.js";
import { effectsAt } from "./effects/animation.js";
import { echoBlend, hasEcho } from "./effects/echo.js";
import { smearLength } from "./effects/motionBlurs.js";
import { renderEffectPreset } from "./effects/presets.js";
import { calmLightAnimations } from "./effects/light.js";
import { copyContent } from "./effects/svg.js";
import { renderBackdropBlur, renderGlassBackdrop } from "./effects/backdrop.js";
import { maskStyle, maskSwitchedOff } from "./maskVisibility.js";
import { FULL_REVEAL, isGeneralReveal, normalizeReveal } from "./reveal.js";
import { generalReveal } from "./wipe.js";
import { strokeReach } from "./stackedStrokes.js";
import { expandEffectBounds, mappedBounds, mergeBounds } from "./effectBounds.js";
import { enabledAnimations } from "./animationEnabled.js";
import { hasTextChanges } from "./textChange.js";
import { textAnimationMode } from "./textAnimation.js";
import { resolvedCornerRadii, shapePath } from "./shapes.js";
import { repeatBounds, repeatMarkup, repeaterOf } from "./repeater.js";
import { isFillEnabled } from "./paints.js";
import { backgroundPaintAt } from "./sceneBackground.js";
import { inverse, layerMatrix, multiply } from "./geometry.js";
import { PREVIEW_BLUR_FROM, previewSampleTimes, previewShutter, shutterTravel, smearTag, whipShutter } from "./previewBlur.js";
import { hasTilt } from "./tilt.js";
import { footageLogMarkup } from "./footageLog.js";
import { withSceneFinish } from "./sceneFinish.js";
import {
  TO_BLACK, ancestorsOnlyMove, blendStyle, checkedNumber, escapeXml, evaluatedState, filterFor, finite, fmt,
  geometry, getAnimatedLayer, glassSilhouetteState, hasFilterEffect, idFor, paintFor, parentWorldMatrix,
  rasterClipBounds, safeColor, shownState, transformFor,
} from "./renderSvgPrimitives.js";
import {
  EXPORT_FRAME_URL, SAFE_MEDIA_PATH, VIDEO_PREROLL_SECONDS, decoderVideoMarkup, holdsLiveVideo, imageHref,
  mapValue, mediaClock, normalizeHref, scriptHref, showsSoon, softVideoBlur, softVideoMarkup, videoHolderIds, videoHref,
} from "./renderMedia.js";
import { tiltedTag } from "./renderTilt.js";
import { changedTextSvg, contentBounds, drawnContentBounds, paintBoundsInParent, textGlyphPaths, textSvg } from "./renderText.js";

export { EXPORT_FRAME_URL, VIDEO_PREROLL_SECONDS, escapeXml, normalizeHref as normalizeMediaHref };

function makeTree(layers) {
  const nodes = new Map();
  for (const layer of layers ?? [])
    nodes.set(layer.id, { layer, children: [] });
  const roots = [];
  for (const node of nodes.values()) {
    const parent = node.layer.parentId == null ? null : nodes.get(node.layer.parentId);
    if (parent) parent.children.push(node);
    else roots.push(node);
  }
  const visiting = new Set();
  const checked = new Set();
  const visit = (node) => {
    if (visiting.has(node.layer.id))
      throw new Error("Layer parent references contain a cycle.");
    if (checked.has(node.layer.id)) return;
    visiting.add(node.layer.id);
    for (const child of node.children) visit(child);
    visiting.delete(node.layer.id);
    checked.add(node.layer.id);
  };
  for (const root of roots) visit(root);
  if (checked.size !== nodes.size)
    throw new Error("Layer parent references contain an unreachable cycle.");
  return roots;
}

function canCullRasterLayer(state, context) {
  if (!context.raster || context.capture?.id === state.id) return false;
  return ancestorsOnlyMove(state, context);
}

function revealRectangle(state, reveal) {
  const width = Math.max(0, finite(state.width));
  const height = Math.max(0, finite(state.height));
  const progress = reveal.progress;
  switch (reveal.direction) {
    case "right": return { x: 0, y: 0, width: width * progress, height };
    case "left": return { x: width * (1 - progress), y: 0, width: width * progress, height };
    case "down": return { x: 0, y: 0, width, height: height * progress };
    case "up": return { x: 0, y: height * (1 - progress), width, height: height * progress };
    default: throw new TypeError("Reveal direction is invalid");
  }
}

function revealPath(rect) {
  const x = fmt(rect.x);
  const y = fmt(rect.y);
  const width = fmt(rect.width);
  const height = fmt(rect.height);
  return `M${x} ${y}h${width}v${height}h-${width}z`;
}

function revealAttributes(state, reveal, context) {
  if (reveal.progress >= 1) return { attribute: "", sentinel: "", hidden: false };
  if (reveal.progress <= 0 || finite(state.width) <= 0 || finite(state.height) <= 0)
    return { attribute: "", sentinel: "", hidden: true };

  // A repeated layer wipes over the box around all its copies, drawn by the general wipe.
  const copies = repeaterOf(state) && repeatBounds({ x: 0, y: 0, width: finite(state.width), height: finite(state.height) }, state);
  if (copies || isGeneralReveal(reveal)) {
    const box = copies || { x: 0, y: 0, width: finite(state.width), height: finite(state.height) };
    const general = generalReveal(box.width, box.height, reveal, context.defs, (kind) => idFor(context, kind), box);
    return { ...general, sentinel: context.canvas ? "" : rasterClipBounds(state, context), hidden: false };
  }
  const rect = revealRectangle(state, reveal);
  let attribute;
  if (reveal.softness <= 0) {
    const id = idFor(context, "reveal-clip");
    context.defs.push(`<clipPath id="${id}" clipPathUnits="userSpaceOnUse"><path d="${revealPath(rect)}"/></clipPath>`);
    attribute = ` clip-path="url(#${id})"`;
  } else {
    const maskId = idFor(context, "reveal-mask");
    const gradientId = idFor(context, "reveal-gradient");
    const horizontal = reveal.direction === "right" || reveal.direction === "left";
    const dimension = horizontal ? Math.max(1e-6, finite(state.width)) : Math.max(1e-6, finite(state.height));
    const feather = reveal.softness / 100;
    const visibleLow = reveal.direction === "right" || reveal.direction === "down";
    // Sweep the whole feather beyond the box at each endpoint. Clamping its stops to the
    // box would pop half a feather into view at 0 and leave a faded strip until exactly 1.
    const edge = reveal.progress * (1 + feather);
    const from = (visibleLow ? edge - feather : 1 - edge) * dimension;
    const to = from + feather * dimension;
    const lowColor = visibleLow ? "white" : "black";
    const highColor = visibleLow ? "black" : "white";
    const gradientAxis = horizontal
      ? `x1="${fmt(from)}" y1="0" x2="${fmt(to)}" y2="0"`
      : `x1="0" y1="${fmt(from)}" x2="0" y2="${fmt(to)}"`;
    context.defs.push(`<linearGradient id="${gradientId}" gradientUnits="userSpaceOnUse" spreadMethod="pad" ${gradientAxis}><stop offset="0" stop-color="${lowColor}"/><stop offset="1" stop-color="${highColor}"/></linearGradient>`);
    context.defs.push(`<mask id="${maskId}" maskUnits="userSpaceOnUse" maskContentUnits="userSpaceOnUse" x="-100000" y="-100000" width="200000" height="200000" style="mask-type:luminance"><rect x="-100000" y="-100000" width="200000" height="200000" fill="black"/><rect x="0" y="0" width="${fmt(Math.max(0, finite(state.width)))}" height="${fmt(Math.max(0, finite(state.height)))}" fill="url(#${gradientId})"/></mask>`);
    attribute = ` mask="url(#${maskId})"`;
  }
  return { attribute, sentinel: context.canvas ? "" : rasterClipBounds(state, context), hidden: false };
}

function coversFrame(state, context) {
  const width = finite(state.width);
  const height = finite(state.height);
  if (!(width > 0 && height > 0 && context.width > 0 && context.height > 0)) return false;
  const back = inverse(multiply(parentWorldMatrix(state.parentId, context), layerMatrix(state)));
  if (!back) return false;
  const [a, b, c, d, e, f] = back;
  return [[0, 0], [context.width, 0], [0, context.height], [context.width, context.height]].every(([x, y]) => {
    const u = a * x + c * y + e;
    const v = b * x + d * y + f;
    return u >= -0.5 && v >= -0.5 && u <= width + 0.5 && v <= height + 0.5;
  });
}

// A blurred picture that fills the frame repeats its edges as a mirror image so edges do not darken.
function mirroredEdges(body, state, context) {
  const id = idFor(context, "edges");
  const w = fmt(2 * finite(state.width));
  const h = fmt(2 * finite(state.height));
  const flips = [[-1, 1, 0, 0], [-1, 1, w, 0], [1, -1, 0, 0], [1, -1, 0, h], [-1, -1, 0, 0], [-1, -1, w, 0], [-1, -1, 0, h], [-1, -1, w, h]];
  return `<g id="${id}">${body}</g>` + flips.map(([sx, sy, x, y]) => `<use href="#${id}" transform="matrix(${sx} 0 0 ${sy} ${x} ${y})"/>`).join("");
}

function effectContent(content, layer, state, context, paintBounds, drawnBounds = paintBounds) {
  if (context.design) return { content, bounds: paintBounds, drawn: drawnBounds };
  if (!context.effectFrames.has(layer)) context.effectFrames.set(layer, effectsAt(context.calmLight ? { ...layer, animations: calmLightAnimations(layer.animations) } : layer, context.time));
  let frames = context.effectFrames.get(layer);
  if (state.effectPreset) {
    const value = state.effectPreset;
    const order = enabledAnimations(layer.animations).map((animation) => animation.id);
    frames = [...frames, {
      operation: state._effectPresetOperation ?? { start: 0 },
      effect: { render: (frame) => renderEffectPreset(value.id, frame) },
      parameters: value.parameters,
      progress: Math.max(0, Math.min(1, value.progress)),
      time: 0,
    }].sort((left, right) => left.operation.start - right.operation.start || order.indexOf(left.operation.id) - order.indexOf(right.operation.id));
  }
  if (!frames.length) return { content, bounds: paintBounds, drawn: drawnBounds };
  const bounds = { x: 0, y: 0, width: Math.max(0.001, finite(state.width)), height: Math.max(0.001, finite(state.height)) };
  let extent = expandEffectBounds(paintBounds ?? bounds, { strokeWidth: strokeReach(state) });
  extent = { ...extent, width: Math.max(0.001, extent.width), height: Math.max(0.001, extent.height) };
  // Everything drawn so far, also where a later effect keeps the paint inside a smaller box.
  let drawn = mergeBounds([expandEffectBounds(drawnBounds ?? bounds, { strokeWidth: strokeReach(state) }), extent]);
  // The scene's size and this layer's place in it, for effects that reach across the picture
  // (lens flare) or stop at its edge (light rays). `tilted`: the matrix leaves out a 3D tilt.
  const scene = { width: context.width, height: context.height, matrix: multiply(parentWorldMatrix(state.parentId, context), layerMatrix(state)), tilted: hasTilt(state) };
  for (const frame of frames) {
    content = frame.effect.render({
      content,
      bounds,
      paintBounds: extent,
      drawnBounds: drawn,
      parameters: frame.parameters,
      time: frame.time,
      progress: frame.progress,
      // The operation lets an effect read its settings at other moments (particle births).
      operation: frame.operation,
      helpers: {
        defs: context.defs,
        id: (kind) => idFor(context, `effect-${kind}`),
        raster: context.raster,
        scene,
        // layerType: pixel layers (video, image) have stair-stepped mattes that rim-light smooths.
        layerType: state.type ?? layer.type,
        // cutout: the layer is a cut_out copy, whose matte fades out along its box (glow.js).
        cutout: Boolean(layer.cutoutOf),
        blurCopies: context.blurCopies,
        transform: multiply(context.rasterMatrix, multiply(parentWorldMatrix(state.parentId, context), layerMatrix(state))),
        clipSentinel: (matrix) => rasterClipBounds(state, context, matrix),
        // Loaded .cube LUTs by src, for the lut effect (see the `luts` option of renderSceneSvg).
        luts: context.luts,
        // The layer's measured luma levels for duotone, tritone and section-grade normalize.
        levels: context.levels?.get(layer.id),
        includeBounds: (next) => { extent = next; drawn = mergeBounds([drawn, next]); },
      },
    });
  }
  return { content, bounds: extent, drawn };
}

function backdropHelpers(state, context) {
  return {
    defs: context.defs,
    id: (kind) => idFor(context, kind),
    raster: context.raster,
    transform: multiply(context.rasterMatrix, multiply(parentWorldMatrix(state.parentId, context), layerMatrix(state))),
    clipSentinel: () => rasterClipBounds(state, context),
  };
}

// Geometry supplies the mask even when the layer's own Fill is off or translucent.
// Media retain their source alpha; groups use their design box, and text uses glyph
// outlines (including a color glyph's alpha image). This is separate from hit targets.
function backdropSilhouette(layer, state, context, mediaContent, unit) {
  const white = { ...glassSilhouetteState(state), fill: "#FFFFFF", fillEnabled: true, strokeWidth: 0, strokes: null };
  if (layer.type === "text") {
    const glyphs = unit ?? textUnits(layoutText(state, context.fonts), "layer")[0];
    return {
      markup: copyContent(textGlyphPaths(glyphs, white, context)),
      path: glyphs.glyphs.flatMap((glyph) => {
        if (glyph.path) return glyphPath(glyph);
        if (glyph.color?.kind === "layers") return glyph.color.layers.map((part) => glyphPath({ ...glyph, path: part.path }));
        const box = glyphDrawBounds(glyph);
        return box ? `M${box.x} ${box.y}h${box.width}v${box.height}h-${box.width}z` : "";
      }).join(" "),
      fillRule: "nonzero",
    };
  }
  if (layer.type === "image" || layer.type === "video")
    return { markup: copyContent(mediaContent), path: shapePath("rectangle", white), fillRule: "nonzero" };
  const type = layer.type === "group" ? "rectangle" : layer.type;
  const markup = geometry({ ...layer, type }, white, { ...context, canvas: false }, { fill: "#FFFFFF" });
  return {
    markup,
    path: type === "path" ? (markup.match(/\bd="([^"]*)"/)?.[1] ?? "") : shapePath(type, white),
    fillRule: state.fillRule === "evenodd" ? "evenodd" : "nonzero",
  };
}

function backdropContent(content, layer, state, context, { mediaContent = content, unit } = {}) {
  const blur = state.backgroundBlur?.enabled ? state.backgroundBlur : null;
  const glass = state.glass?.enabled ? state.glass : null;
  if (!blur && !glass) return content;
  const blurBlend = blur ? checkedNumber(blur.blend, 20, 0, 100) / 100 : 1;
  const blend = blurBlend * (glass ? checkedNumber(glass.blend, 0, 0, 100) / 100 : 1);
  if (!glass && blend === 0) return `<g opacity="0">${content}</g>`;
  const local = inverse(layerMatrix(state));
  const bounds = { x: 0, y: 0, width: Math.max(0.001, finite(state.width)), height: Math.max(0.001, finite(state.height)) };
  if (!local) return content;
  const frame = {
    content: `<g transform="matrix(${local.map(fmt).join(" ")})">${context.backdrop ?? ""}</g>`,
    bounds,
    helpers: backdropHelpers(state, context),
  };
  const silhouette = backdropSilhouette(layer, state, context, mediaContent, unit);
  let backdrop = blur && blurBlend > 0 ? renderBackdropBlur(frame, blur.radius, silhouette) : frame.content;
  if (glass) backdrop = renderGlassBackdrop({ ...frame, content: backdrop }, glass, silhouette);
  return `${backdrop}<g opacity="${fmt(blend)}">${content}</g>`;
}

const TEXT_HELPERS = Object.freeze({ backdropContent, effectContent });

function isolatesBackdrop(layer, state, context) {
  return layer.clipContent || layer.isMaskGroup || layer.isMask || state.opacity < 1 ||
    (state.blendMode && state.blendMode !== "normal") || hasFilterEffect(state) ||
    state.backgroundBlur?.enabled || state.glass?.enabled || state.effectPreset ||
    (!context.design && effectsAt(layer, context.time).length > 0);
}

export function steppedTime(time, frameRate) {
  if (!(frameRate > 0)) return time;
  return Math.floor(time * frameRate + 1e-6) / frameRate;
}

function steppedContext(layer, context) {
  if (context.design || !(layer.frameRate > 0)) return context;
  const time = steppedTime(context.time, layer.frameRate);
  return {
    ...context,
    time,
    mediaTime: steppedTime(context.mediaTime ?? context.time, layer.frameRate),
    sceneTime: context.sceneTime ?? context.time,
    frameRates: [...(context.frameRates ?? []), layer.frameRate],
  };
}

/** A scene time through held clocks (frameRates, from the outside in): the time a held layer shows. */
export function heldSceneTime(time, frameRates = []) {
  return frameRates.reduce((held, rate) => steppedTime(held, rate), time);
}

/**
 * The held clocks a layer is drawn on, from the outside in: the frameRate of each group around it
 * and its own, as renderLayer steps them. An export decodes a clip's pictures at these held times.
 */
export function layerClocks(layers, layer) {
  const byId = new Map((layers ?? []).map((item) => [item.id, item]));
  const rates = [];
  const seen = new Set();
  for (let at = layer; at && !seen.has(at.id); at = at.parentId == null ? null : byId.get(at.parentId)) {
    seen.add(at.id);
    if (at.frameRate > 0) rates.unshift(at.frameRate);
  }
  return rates;
}

function renderLayer(node, context, options = {}) {
  const stepped = steppedContext(node.layer, context);
  const drawn = renderLayerAt(node, stepped, options);
  if (!drawn || context.design || context.echoing || options.maskContent || !hasEcho(node.layer) || context.videoHolders?.has(node.layer.id)
    || (node.layer.type === "video" && context.decodedVideos?.has(node.layer.id))) return drawn;
  return drawn + echoMarkup(node, stepped, options);
}

function echoMarkup(node, context, options) {
  const echo = effectsAt(node.layer, context.time).find((frame) => frame.effect.key === "echo");
  if (!echo) return "";
  const { count, every, decay, mode, tint } = echo.parameters;
  let filter = "";
  if (typeof tint === "string" && tint.toUpperCase() !== "#FFFFFF") {
    const [r, g, b] = [1, 3, 5].map((index) => parseInt(tint.slice(index, index + 2), 16) / 255);
    const id = idFor(context, "echo-tint");
    context.defs.push(`<filter id="${id}" color-interpolation-filters="sRGB"><feColorMatrix type="matrix" values="${fmt(r)} 0 0 0 0 0 ${fmt(g)} 0 0 0 0 0 ${fmt(b)} 0 0 0 0 0 1 0"/></filter>`);
    filter = ` filter="url(#${id})"`;
  }
  const media = context.mediaTime ?? context.time;
  const parts = [];
  for (let k = Math.round(count); k >= 1; k -= 1) {
    const back = k * every;
    if (context.time - back < 0) continue;
    const earlier = {
      ...context,
      time: context.time - back,
      mediaTime: media - back,
      echoing: true,
      animated: new Map(),
      worldMatrices: new Map(),
      effectFrames: new Map(),
      renderedBounds: new Map(),
      drawnBounds: new Map(),
      ahead: undefined,
    };
    const markup = renderLayerAt(node, earlier, options);
    if (markup) parts.push(`<g opacity="${fmt(decay ** k)}" style="mix-blend-mode:${echoBlend(mode)}"${filter}>${markup}</g>`);
  }
  return parts.join("");
}

function renderLayerBody(layer, state, paintState, context, changingText) {
  let soft = 0;
  let leadImage = "";
  let body = "";
  if (layer.type === "rectangle" || layer.type === "ellipse" || layer.type === "star" || layer.type === "path") {
    body = geometry(layer, paintState, context);
  } else if (changingText) {
    body = changedTextSvg(layer, context, TEXT_HELPERS);
  } else if (layer.type === "text") {
    body = textSvg(layer, state, context, TEXT_HELPERS);
  } else if (layer.type === "video" && context.interactiveMedia && mapValue(context.videoFrames, layer) === undefined) {
    const source = mapValue(context.embedMedia, layer) ?? layer.src;
    if (typeof source !== "string" || !SAFE_MEDIA_PATH.test(source))
      throw new Error(`Video layer “${layer.name ?? layer.id}” needs a local /api/media/... source for interactive preview.`);
    soft = softVideoBlur(state);
    if (context.decodedVideos?.has(layer.id)) {
      const lead = mapValue(context.videoLead, layer);
      if (lead) leadImage = `<image x="0" y="0" width="${fmt(Math.max(0, finite(state.width)))}" height="${fmt(Math.max(0, finite(state.height)))}" href="${escapeXml(lead)}" preserveAspectRatio="xMidYMid meet" opacity="0.004"/>`;
      body = decoderVideoMarkup(layer, state, soft);
    } else {
      body = soft ? softVideoMarkup(layer, state, source, soft)
        : `<foreignObject x="0" y="0" width="${fmt(Math.max(0, finite(state.width)))}" height="${fmt(Math.max(0, finite(state.height)))}"><video xmlns="http://www.w3.org/1999/xhtml" data-media-layer-id="${escapeXml(String(layer.id ?? ""))}" src="${escapeXml(source)}" preload="auto" muted="" playsinline="" style="width:100%;height:100%;object-fit:contain"/></foreignObject>`;
    }
  } else if (layer.type === "image" || layer.type === "video") {
    const { time, sourceTime } = mediaClock(layer, context);
    const href = layer.type === "video" ? videoHref(layer, time, sourceTime, context) : imageHref(layer, time, sourceTime, context);
    body = `<image x="0" y="0" width="${fmt(Math.max(0, finite(state.width)))}" height="${fmt(Math.max(0, finite(state.height)))}" href="${escapeXml(href)}" preserveAspectRatio="xMidYMid ${layer.type === "image" ? "slice" : "meet"}"/>`;
  } else if (layer.type === "script") {
    const href = context.liveScripts?.has(layer.id) ? "" : scriptHref(layer, context);
    if (context.liveScripts?.has(layer.id)) body = `<foreignObject x="0" y="0" width="${fmt(Math.max(0, finite(state.width)))}" height="${fmt(Math.max(0, finite(state.height)))}"><canvas xmlns="http://www.w3.org/1999/xhtml" data-kino-script="${escapeXml(String(layer.id ?? ""))}" width="1" height="1" style="display:block;width:100%;height:100%"/></foreignObject>`;
    else if (href) body = `<image x="0" y="0" width="${fmt(Math.max(0, finite(state.width)))}" height="${fmt(Math.max(0, finite(state.height)))}" href="${escapeXml(href)}" preserveAspectRatio="none"/>`;
  } else if (!["group", "audio"].includes(layer.type)) {
    throw new Error(`Layer “${layer.name ?? layer.id}” has unsupported type “${layer.type}”.`);
  }
  if (layer.type === "video" && layer.log) {
    body = footageLogMarkup(layer, {
      content: body,
      bounds: { x: 0, y: 0, width: Math.max(0.001, finite(state.width)), height: Math.max(0.001, finite(state.height)) },
      helpers: { defs: context.defs, id: (kind) => idFor(context, `log-${kind}`), raster: context.raster },
    });
  }
  return { body, soft, leadImage };
}

function renderLayerAt(node, context, { maskContent = false, maskInvert = null } = {}) {
  const { layer } = node;
  if (layer.visible === false || layer.type === "audio") return "";
  let state = resizeTextLayer(getAnimatedLayer(layer, context), context.fonts);
  let ahead = false;
  if (state.visible === false && !context.design && context.mediaTime !== undefined && context.mediaTime !== context.time) {
    const atFrame = resizeTextLayer(getAnimatedLayer(layer, { ...context, time: context.mediaTime }), context.fonts);
    if (atFrame.visible !== false) state = atFrame;
  }
  if (state.visible === false) {
    if (!showsSoon(node, context, maskContent)) return "";
    ahead = true;
    state = { ...state, visible: true };
  }
  const paintState = glassSilhouetteState(state);
  const changingText = layer.type === "text" && !context.design && hasTextChanges(layer);
  const textHasUnits = layer.type === "text" && (changingText || textAnimationMode(layer) !== "layer" || enabledAnimations(layer.animations).some((animation) => animation.textClip));
  let opacity = textHasUnits ? 1 : Math.max(0, Math.min(1, finite(state.opacity, 1)));
  const reveal = context.design ? FULL_REVEAL : normalizeReveal(state.reveal);
  const revealRender = revealAttributes(state, reveal, context);
  if (revealRender.hidden) opacity = 0;
  const blend = maskInvert === "luminance" ? ' style="mix-blend-mode:difference"' : blendStyle(layer);
  const transform = textHasUnits ? "" : transformFor(state);
  let children = context.trackBackdrop ? "" : renderSiblings(node.children, context, layer.type === "group" && layer.isMaskGroup === true && layer);
  let { body, soft, leadImage } = renderLayerBody(layer, state, paintState, context, changingText);
  const safeId = escapeXml(String(layer.id ?? ""));
  const isMedia = layer.type === "image" || layer.type === "video" || (layer.type === "script" && body !== "");
  const rasterBounds = (isMedia || layer.type === "group") ? rasterClipBounds(state, context) : "";
  const clipState = { ...paintState, width: Math.max(0, finite(state.width)), height: Math.max(0, finite(state.height)) };
  const squareRasterMedia = isMedia && context.raster && resolvedCornerRadii(clipState).every((radius) => radius <= 0);
  if (squareRasterMedia) body = `${rasterBounds}${body}`;
  else if (isMedia || (layer.clipContent && layer.type === "group")) {
    const id = idFor(context, "clip");
    context.defs.push(`<clipPath id="${id}" clipPathUnits="userSpaceOnUse"><path d="${escapeXml(shapePath("rectangle", clipState))}"/></clipPath>`);
    if (isMedia && soft) body = `${leadImage ? `<g clip-path="url(#${id})">${rasterBounds}${leadImage}</g>` : ""}${rasterBounds}${body}`;
    else if (isMedia) body = `<g clip-path="url(#${id})">${rasterBounds}${leadImage}${body}</g>`;
    else children = `<g clip-path="url(#${id})">${rasterBounds}${children}</g>`;
  }
  const liveVideo = layer.type === "video" && context.interactiveMedia && mapValue(context.videoFrames, layer) === undefined;
  if (isMedia && !soft && !liveVideo && Math.max(0, finite(state.blur)) > 0 && coversFrame(state, context)) body = mirroredEdges(body, state, context);
  if (layer.type === "group" && isFillEnabled(state))
    body = geometry({ type: "rectangle" }, { ...paintState, strokeWidth: 0 }, context);
  if (context.trackBackdrop && node.children.length) {
    const local = inverse(layerMatrix(state));
    const inherited = !isolatesBackdrop(layer, state, context) && local
      ? `<g transform="matrix(${local.map(fmt).join(" ")})">${context.backdrop ?? ""}</g>` : "";
    children = renderSiblings(node.children, { ...context, backdrop: `${inherited}${body}` }, layer.type === "group" && layer.isMaskGroup === true && layer);
    if (layer.clipContent && layer.type === "group") {
      const id = idFor(context, "children-clip");
      context.defs.push(`<clipPath id="${id}" clipPathUnits="userSpaceOnUse"><path d="${escapeXml(shapePath("rectangle", paintState))}"/></clipPath>`);
      children = `<g clip-path="url(#${id})">${rasterBounds}${children}</g>`;
    }
  }
  let border = "";
  if ((isMedia || layer.type === "group") && state.strokeWidth > 0)
    border = geometry({ type: "rectangle" }, { ...paintState, fillEnabled: false }, { ...context, canvas: false, rasterClipBounds: rasterBounds });
  const owner =
    (layer.componentOwnerId ? ` data-component-owner="${escapeXml(layer.componentOwnerId)}"` : "") +
    (layer.componentOwnerId && layer.componentPath ? ` data-component-path="${escapeXml(layer.componentPath)}"` : "");
  let content = `${body}${children}${border}`;
  if (repeaterOf(state)) content = repeatMarkup(content, state, idFor(context, "repeat"));
  if (revealRender.band) content = revealRender.band(content);
  content = `${revealRender.sentinel}${content}`;
  let filter = "";
  if (!textHasUnits) {
    content = backdropContent(content, layer, state, context, { mediaContent: body });
    const painted = effectContent(content, layer, state, context, contentBounds(node, state, context), drawnContentBounds(node, state, context));
    content = painted.content;
    const filtered = soft || (layer.cutoutOf && !state.cutoutOf) ? { ...state, ...(soft ? { blur: 0 } : {}), cutoutOf: layer.cutoutOf } : state;
    filter = filterFor(filtered, context, hasFilterEffect(filtered) ? painted.bounds : null, maskInvert === "alpha" ? TO_BLACK : "");
    context.renderedBounds.set(layer.id, mappedBounds(expandEffectBounds(painted.bounds, state), layerMatrix(state)));
    context.drawnBounds.set(layer.id, mappedBounds(expandEffectBounds(painted.drawn ?? painted.bounds, state), layerMatrix(state)));
  }
  if (maskInvert === "alpha" && !filter) filter = filterFor({}, context, null, TO_BLACK);
  let tag = `<g data-layer-id="${safeId}"${owner}${ahead ? ' visibility="hidden"' : ""} transform="${transform}" opacity="${fmt(opacity)}"${filter}${blend}${revealRender.attribute}>${content}</g>`;
  if (hasTilt(state)) tag = tiltedTag(tag, node, state, context, paintBoundsInParent);
  if (!context.design && !ahead && !maskContent) tag = motionSmear(tag, node, state, context);
  if (ahead) {
    context.renderedBounds.set(layer.id, null);
    context.drawnBounds.set(layer.id, null);
    return tag;
  }
  if (context.capture?.id === layer.id) {
    const local = inverse(layerMatrix(state));
    if (local) {
      context.capture.result = {
        content: `<g transform="matrix(${local.map(fmt).join(" ")})">${tag}</g>`,
        bounds: mappedBounds(context.renderedBounds.get(layer.id), local) ?? { x: 0, y: 0, width: Math.max(1, state.width), height: Math.max(1, state.height) },
        state,
      };
    }
  }
  if (canCullRasterLayer(state, context)) {
    let painted = mappedBounds(context.renderedBounds.get(layer.id), parentWorldMatrix(state.parentId, context));
    const viewport = context.captureBounds ?? { x: 0, y: 0, width: context.width, height: context.height };
    if (context.captureInverse) painted = mappedBounds(painted, context.captureInverse);
    if (painted && (painted.x + painted.width <= viewport.x || painted.y + painted.height <= viewport.y ||
      painted.x >= viewport.x + viewport.width || painted.y >= viewport.y + viewport.height)) {
      context.renderedBounds.set(layer.id, null);
      context.drawnBounds.set(layer.id, null);
      return "";
    }
  }
  return tag;
}

function motionSmear(tag, node, state, context) {
  const { layer } = node;
  const animations = enabledAnimations(layer.animations);
  if (!animations.length) return tag;
  const shutter = Math.max(context.previewBlur, whipShutter(animations, context.time));
  if (!shutter || holdsLiveVideo(node, context)) return tag;
  if (smearLength(effectsAt(layer, context.time), state) > 0) return tag;
  const parent = parentWorldMatrix(state.parentId, context);
  const times = previewSampleTimes(context.sceneTime ?? context.time, shutter, context.duration).map((time) => heldSceneTime(time, context.frameRates));
  const travel = shutterTravel((time) => time === context.time ? state : evaluatedState(layer, { ...context, time }), times, parent);
  if (!travel || travel.pixels < PREVIEW_BLUR_FROM) return tag;
  const bounds = context.renderedBounds.get(layer.id);
  if (!bounds) return tag;
  return smearTag(tag, travel.vector, bounds, {
    defs: context.defs,
    id: (kind) => idFor(context, `preview-${kind}`),
    raster: context.raster,
    transform: multiply(context.rasterMatrix, parent),
    includeBounds: (next) => { context.renderedBounds.set(layer.id, mergeBounds([bounds, next])); },
  });
}

const MASK_AREA = 'maskUnits="userSpaceOnUse" maskContentUnits="userSpaceOnUse" x="-100000" y="-100000" width="200000" height="200000"';
const MASK_RECT = 'x="-100000" y="-100000" width="200000" height="200000"';
function maskDefinition(node, context, group = null) {
  const { invert, mode } = maskStyle(node.layer, group);
  const maskId = idFor(context, "mask");
  if (invert) {
    const graphic = renderLayer(node, context, { maskContent: true, maskInvert: mode === "alpha" ? "alpha" : "luminance" });
    context.defs.push(`<mask id="${maskId}" ${MASK_AREA} style="mask-type:luminance"><rect ${MASK_RECT} fill="white"/>${graphic}</mask>`);
    return maskId;
  }
  const maskGraphic = renderLayer(node, context, { maskContent: true });
  context.defs.push(mode === "alpha"
    ? `<mask id="${maskId}" ${MASK_AREA} style="mask-type:alpha">${maskGraphic}</mask>`
    : `<mask id="${maskId}" ${MASK_AREA} style="mask-type:luminance"><rect ${MASK_RECT} fill="black"/>${maskGraphic}</mask>`);
  return maskId;
}

function renderSiblings(nodes, context, maskGroup = false) {
  const groupMask = maskGroup ? nodes.findIndex((node) => node.layer.isMask) : -1;
  if (groupMask >= 0 && nodes[groupMask].layer.visible !== false &&
    maskSwitchedOff(nodes[groupMask].layer, context.time, context.design))
    return renderSiblings(nodes.filter((_, index) => index !== groupMask), context);
  if (groupMask >= 0 && nodes[groupMask].layer.visible !== false) {
    const below = renderSiblings(nodes.slice(0, groupMask), context);
    const above = nodes.slice(groupMask + 1);
    if (!above.some((node) => node.layer.visible !== false)) return below;
    const maskId = maskDefinition(nodes[groupMask], context, maskGroup === true ? null : maskGroup);
    return `${below}<g mask="url(#${maskId})">${renderSiblings(above, context.trackBackdrop ? { ...context, backdrop: `${context.backdrop ?? ""}${below}` } : context)}</g>`;
  }
  const visible = nodes.filter((node) => node.layer.visible !== false);
  const output = [];
  for (let index = 0; index < visible.length; index += 1) {
    const node = visible[index];
    const drawContext = context.trackBackdrop ? { ...context, backdrop: `${context.backdrop ?? ""}${output.join("")}` } : context;
    if (node.layer.isMask) {
      const target = visible[index + 1];
      if (!target || target.layer.isMask)
        throw new Error(
          `Mask layer “${node.layer.name ?? node.layer.id}” needs a following visible layer. Put the layer to mask just above it: move_layers {layers:["<layer>"], position:"above", referenceId:${JSON.stringify(node.layer.name ?? node.layer.id)}, mask:true}.`,
        );
      index += 1;
      if (maskSwitchedOff(node.layer, context.time, context.design)) {
        output.push(renderLayer(target, drawContext));
        continue;
      }
      const maskId = maskDefinition(node, context);
      output.push(`<g mask="url(#${maskId})">${renderLayer(target, drawContext)}</g>`);
      continue;
    }
    output.push(renderLayer(node, drawContext));
  }
  return output.join("");
}

export function renderLayerSvg(layer, time = 0, options = {}) {
  return renderSceneSvg({ width: layer.width || 1, height: layer.height || 1, background: "transparent", layers: [layer] }, time, options);
}

export function renderSceneSvg(
  scene,
  time = 0,
  { design = false, embedMedia, videoFrames, decodedVideos, videoLead, imageFrames, scriptFrames, liveScripts, interactiveMedia = false, canvas = false, raster = false, rasterScale = { x: 1, y: 1 }, fonts = defaultFonts, idPrefix = "", capture, mediaTime = time, luts, levels, lineArt, calmLight = false, draft = false, previewBlur = false, liveBlurCopies } = {},
) {
  if (!scene || !Array.isArray(scene.layers))
    throw new TypeError("A scene with a layers array is required.");
  if (!design && !capture) scene = withSceneFinish(scene);
  const width = Math.max(1, Math.round(checkedNumber(scene.width, 1, 1, 100000)));
  const height = Math.max(1, Math.round(checkedNumber(scene.height, 1, 1, 100000)));
  const context = {
    width,
    height,
    layersById: new Map(scene.layers.map((layer) => [layer.id, layer])),
    worldMatrices: new Map(),
    time: finite(time),
    mediaTime: finite(mediaTime),
    design: Boolean(design),
    embedMedia,
    videoFrames,
    decodedVideos,
    videoLead,
    imageFrames,
    scriptFrames,
    liveScripts,
    interactiveMedia: Boolean(interactiveMedia),
    canvas: Boolean(canvas),
    raster: Boolean(raster),
    draft: Boolean(draft),
    rasterMatrix: [checkedNumber(rasterScale.x, 1, 0.000001, 100000), 0, 0, checkedNumber(rasterScale.y, 1, 0.000001, 100000), 0, 0],
    fonts,
    idPrefix: idPrefix ? `svg-${Array.from(String(idPrefix), (char) => char.codePointAt(0).toString(16)).join("-")}-` : "",
    ids: { sequence: 0 },
    defs: [],
    effectFrames: new Map(),
    animated: new Map(),
    renderedBounds: new Map(),
    drawnBounds: new Map(),
    liveTilts: new Map(),
    capture,
    luts,
    levels,
    lineArt,
    calmLight: Boolean(calmLight),
    previewBlur: design || scene.shutterAngle === 0 ? 0 : previewShutter(previewBlur),
    blurCopies: Number.isFinite(liveBlurCopies) && liveBlurCopies >= 2 ? liveBlurCopies : undefined,
    duration: Number.isFinite(scene.duration) && scene.duration > 0 ? scene.duration : Infinity,
  };
  if (capture) {
    const target = context.layersById.get(capture.id);
    if (!target) throw new RangeError(`Layer “${capture.id}” could not be captured.`);
    const state = resizeTextLayer(getAnimatedLayer(target, context), context.fonts);
    context.captureInverse = inverse(multiply(parentWorldMatrix(state.parentId, context), layerMatrix(state)));
    if (!context.captureInverse) {
      capture.result = { content: "", bounds: { x: 0, y: 0, width: 1, height: 1 }, state };
      return '<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>';
    }
    context.captureBounds = capture.bounds ?? { x: 0, y: 0, width: Math.max(1, state.width), height: Math.max(1, state.height) };
    context.rasterMatrix = multiply(context.rasterMatrix, multiply(
      [1, 0, 0, 1, -context.captureBounds.x, -context.captureBounds.y], context.captureInverse));
  }
  const roots = makeTree(scene.layers);
  if (context.interactiveMedia && !context.design) context.videoHolders = videoHolderIds(roots, context);
  context.trackBackdrop = scene.layers.some((layer) => {
    const state = shownState(layer, context);
    return state.backgroundBlur?.enabled || state.glass?.enabled;
  });
  const paint = backgroundPaintAt(scene, context.time, { design: context.design });
  let background;
  const sceneBackground = () => paint === null ? "transparent" : typeof paint === "string"
    ? safeColor(paint, "transparent")
    : paintFor({ fill: paint, name: "Scene background" }, context, { x: 0, y: 0, width, height });
  if (context.trackBackdrop) {
    background = sceneBackground();
    context.backdrop = `<rect width="${width}" height="${height}" fill="${escapeXml(background)}"/>`;
  }
  const layers = renderSiblings(roots, context);
  background ??= sceneBackground();
  const definitions = context.defs.length ? `<defs>${context.defs.join("")}</defs>` : "";
  if (capture) capture.definitions = context.defs;
  return `<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">${definitions}<rect data-scene-background="true" width="${width}" height="${height}" fill="${escapeXml(background)}"/>${layers}</svg>`;
}

function captureDefinitions(content, definitions) {
  const byId = new Map();
  definitions.forEach((definition, index) => {
    for (const match of definition.matchAll(/\bid="([^"]+)"/g)) byId.set(match[1], index);
  });
  const needed = new Set();
  const visit = (markup) => {
    const references = [...markup.matchAll(/url\(#([^\s)]+)\)|(?:href|xlink:href)="#([^"]+)"/g)];
    for (const match of references) {
      const index = byId.get(match[1] ?? match[2]);
      if (index === undefined || needed.has(index)) continue;
      needed.add(index);
      visit(definitions[index]);
    }
  };
  visit(content);
  return definitions.filter((_, index) => needed.has(index)).join("");
}

/**
 * Paint one complete layer subtree in its own coordinates, with its real lower-layer backdrop.
 * Shared Lottie raster fallback input.
 */
export function captureLayerSvg(scene, layerId, time = 0, options = {}) {
  const capture = { id: layerId };
  renderSceneSvg(scene, time, { ...options, canvas: false, interactiveMedia: false, raster: false, capture });
  const found = capture.result;
  const raw = found?.bounds ?? { x: 0, y: 0, width: 1, height: 1 };
  const x = Math.floor(raw.x - 1);
  const y = Math.floor(raw.y - 1);
  const bounds = { x, y, width: Math.max(1, Math.ceil(raw.x + raw.width + 1) - x), height: Math.max(1, Math.ceil(raw.y + raw.height + 1) - y) };
  const scale = options.rasterScale ?? { x: 1, y: 1 };
  const width = Math.max(1, Math.round(bounds.width * checkedNumber(scale.x, 1, 0.000001, 100000)));
  const height = Math.max(1, Math.round(bounds.height * checkedNumber(scale.y, 1, 0.000001, 100000)));
  const measured = { id: layerId, bounds };
  renderSceneSvg(scene, time, {
    ...options,
    canvas: false,
    interactiveMedia: false,
    raster: options.raster !== false,
    rasterScale: { x: width / bounds.width, y: height / bounds.height },
    capture: measured,
  });
  const content = measured.result?.content ?? "";
  const defs = captureDefinitions(content, measured.definitions ?? []);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="${width}" height="${height}" viewBox="${bounds.x} ${bounds.y} ${bounds.width} ${bounds.height}"><defs>${defs}</defs>${content}</svg>`;
  return { svg, bounds, width, height, state: measured.result?.state ?? found?.state ?? null };
}
