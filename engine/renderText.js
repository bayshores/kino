import { layoutText, textUnits, unitGlyphs, glyphPath, glyphPathBounds, glyphDrawBounds, resizeTextLayer } from "./textLayout.js";
import { splitLetterStrokes, stackedStrokes, strokeReach } from "./stackedStrokes.js";
import { drawMaterial, hasMaterial, withPrintBounds } from "./typeMaterial.js";
import { expandEffectBounds, mappedBounds, mergeBounds } from "./effectBounds.js";
import { enabledAnimations } from "./animationEnabled.js";
import { hasTextChanges } from "./textChange.js";
import { plainPaintKey, rememberForLayout } from "./textSvgCache.js";
import { textDrawingsAt } from "./textChangeDraw.js";
import { textAnimationMode, textAnimationPlan, textAnimationUnitState } from "./textAnimation.js";
import { repeatBounds } from "./repeater.js";
import { modifierReach } from "./shapeModifiers.js";
import { layerMatrix } from "./geometry.js";
import {
  escapeXml, fillPaintFor, filterFor, finite, fmt, getAnimatedLayer, hasFilterEffect, idFor, listStrokes, paintedVector, transformFor,
} from "./renderSvgPrimitives.js";

function clipTextUnit(markup, state, context) {
  for (const polygon of state._textClips ?? []) {
    const id = idFor(context, "text-clip");
    context.defs.push(`<clipPath id="${id}" clipPathUnits="userSpaceOnUse"><polygon points="${polygon.map(({ x, y }) => `${fmt(x)},${fmt(y)}`).join(" ")}"/></clipPath>`);
    markup = `<g clip-path="url(#${id})">${markup}</g>`;
  }
  return markup;
}

function glyphPaths(unit, state, context) {
  const paints = new Map();
  return unit.glyphs.filter((glyph) => glyph.path || glyph.color).map((glyph) => {
    if (glyph.color?.kind === "image") {
      const bounds = glyphDrawBounds(glyph);
      return `<image x="${fmt(bounds.x)}" y="${fmt(bounds.y)}" width="${fmt(bounds.width)}" height="${fmt(bounds.height)}" href="${escapeXml(glyph.color.href)}" preserveAspectRatio="none"/>`;
    }
    if (glyph.color?.kind === "layers") return glyph.color.layers.map((part) =>
      `<path d="${escapeXml(glyphPath({ ...glyph, path: part.path }))}" fill="${escapeXml(part.fill)}"/>`).join("");
    const styled = glyph.fill === undefined ? state : { ...state, fill: glyph.fill };
    const key = JSON.stringify(styled.fill);
    if (!paints.has(key)) paints.set(key, fillPaintFor(styled, context, { width: state.width, height: state.height }));
    const path = glyphPath(glyph);
    return paintedVector((attributes) => `<path d="${escapeXml(path)}" ${attributes}/>`, styled, context, paints.get(key), glyphPathBounds(glyph), { width: state.width, height: state.height });
  }).join("");
}

// The `strokes` list around all the outlined letters of `unit` together.
function textListStrokes(unit, state, context) {
  const outlined = unit.glyphs.filter((glyph) => glyph.path && !glyph.color);
  if (!outlined.length) return "";
  const d = outlined.map((glyph) => glyphPath(glyph)).join(" ");
  const bounds = mergeBounds(outlined.map(glyphPathBounds).filter(Boolean)) ?? { x: 0, y: 0, width: state.width, height: state.height };
  return listStrokes((attributes) => `<path d="${escapeXml(d)}" ${attributes}/>`, state, context, bounds, () => d);
}

// The glyph outlines of `unit`, painted with `state`'s fill and stroke.
export function textGlyphPaths(unit, state, context) {
  if (!stackedStrokes(state).length) return glyphPaths(unit, state, context);
  return `${glyphPaths(unit, { ...state, strokes: null }, context)}${textListStrokes(unit, state, context)}`;
}

// The letters of `unit` as drawn (`paths`) with the layer's material on them (typeMaterial.js).
function withMaterial(paths, unit, state, context, { only = null, reach = strokeReach(state) } = {}) {
  if (!hasMaterial(state)) return paths;
  const outlined = unit.glyphs.filter((glyph) => glyph.path && !glyph.color);
  if (!outlined.length) return paths;
  const bounds = mergeBounds(outlined.map(glyphPathBounds).filter(Boolean));
  return drawMaterial(paths, {
    material: state.material,
    outline: escapeXml(outlined.map((glyph) => glyphPath(glyph)).join(" ")),
    bounds,
    fontSize: finite(state.fontSize, 100),
    fill: state.fill,
    reach,
    defs: context.defs,
    id: (kind) => idFor(context, kind),
    only,
  });
}

function textGlyphBounds(unit) {
  return mergeBounds(unit.glyphs.map(glyphDrawBounds).filter(Boolean));
}

const remember = (layout, context, key, make) => rememberForLayout(layout, context.ids, key, make);

function layoutUnit(layout, range, list, context) {
  return remember(layout, context, `glyphs ${range}`, () => {
    const glyphs = Object.freeze(list().map((glyph) => Object.freeze(glyph)));
    return { glyphs, gradientFill: glyphs.some((glyph) => glyph.fill !== null && typeof glyph.fill === "object") };
  });
}

const wholeLayout = (layout, context) => layoutUnit(layout, "layer", () => textUnits(layout, "layer")[0].glyphs, context);
const unitRange = (unit) => `${unit.sourceStart} ${unit.sourceEnd}`;

function layoutUnitBounds(layout, range, unit, context) {
  return remember(layout, context, `bounds ${range}`, () => {
    const bounds = textGlyphBounds(unit);
    return bounds && Object.freeze(bounds);
  });
}

function layoutUnitPaths(layout, range, unit, state, context) {
  const paint = unit.gradientFill ? null : plainPaintKey(state, context);
  if (paint === null) return textGlyphPaths(unit, state, context);
  return remember(layout, context, `paths ${range} ${paint}`, () => textGlyphPaths(unit, state, context));
}

function shapeBox(state) {
  const reach = modifierReach(state);
  if (!reach) return { x: 0, y: 0, width: Math.max(0, state.width), height: Math.max(0, state.height) };
  return { x: -reach, y: -reach, width: Math.max(0, state.width) + reach * 2, height: Math.max(0, state.height) + reach * 2 };
}

export function contentBounds(node, state, context) {
  if (state.type === "text") {
    const layout = layoutText(state, context.fonts);
    return repeatBounds(withPrintBounds(layoutUnitBounds(layout, "layer", wholeLayout(layout, context), context), state), state);
  }
  return repeatBounds(mergeBounds([shapeBox(state),
    ...node.children.map((child) => paintBoundsInParent(child, context))]), state);
}

export function drawnContentBounds(node, state, context) {
  if (state.type === "text") return contentBounds(node, state, context);
  return repeatBounds(mergeBounds([shapeBox(state),
    ...node.children.map((child) => context.drawnBounds.has(child.layer.id)
      ? context.drawnBounds.get(child.layer.id) : paintBoundsInParent(child, context))]), state);
}

export function paintBoundsInParent(node, context) {
  const { layer } = node;
  if (context.renderedBounds.has(layer.id)) return context.renderedBounds.get(layer.id);
  if (layer.visible === false || layer.type === "audio") return null;
  const state = resizeTextLayer(getAnimatedLayer(layer, context), context.fonts);
  if (state.visible === false) return null;
  const boundUnit = ({ unit, state: shown }) => shown.visible === false ? null
    : mappedBounds(expandEffectBounds(textGlyphBounds({ glyphs: unitGlyphs(layoutText(shown, context.fonts), unit) }), shown), layerMatrix(shown));
  if (layer.type === "text" && !context.design && hasTextChanges(layer))
    return mergeBounds(textDrawingsAt(layer, context.time, context.fonts).flatMap((drawing) => drawing.units.map(boundUnit)));
  if (layer.type === "text" && (textAnimationMode(layer) !== "layer" || enabledAnimations(layer.animations).some((animation) => animation.textClip))) {
    const plan = textAnimationPlan(layer, context.fonts);
    return mergeBounds(plan.units.map((unit, index) => boundUnit({
      unit,
      state: textAnimationUnitState(plan, index, context.time, { design: context.design }),
    })));
  }
  return mappedBounds(expandEffectBounds(contentBounds(node, state, context), state), layerMatrix(state));
}

function recordTextUnitBounds(layer, state, { bounds, drawn }, context) {
  const painted = mappedBounds(expandEffectBounds(bounds, state), layerMatrix(state));
  context.renderedBounds.set(layer.id, mergeBounds([context.renderedBounds.get(layer.id), painted]));
  const whole = mappedBounds(expandEffectBounds(drawn ?? bounds, state), layerMatrix(state));
  context.drawnBounds.set(layer.id, mergeBounds([context.drawnBounds.get(layer.id), whole]));
}

// Text units drawn apart, each in its own state. Independently animated text units keep their
// motion and blur, sampling the same layer-local field/clock before each unit's shadow/blur rather
// than warping the parent coordinate system or applying its transform twice. A `strokes` list that
// starts with outside strokes draws those under every unit's letters first, one stroke at a time
// across all units, as on whole text (splitLetterStrokes). A solid first stroke casts the shadows;
// otherwise the letters do.
function unitsSvg(layer, items, context, label, helpers) {
  const drawn = items.map(({ unit, state }) => {
    // The unit's own letters, laid out in its state: a Letter spacing, size or width change can
    // wrap the text onto other lines (textLayout.js unitGlyphs).
    const layout = layoutText(state, context.fonts);
    const range = unitRange(unit);
    const current = layoutUnit(layout, range, () => unitGlyphs(layout, unit), context);
    return { unit, state, layout, range, current };
  }).filter(({ state }) => state.visible !== false);
  const unitSvg = ({ unit, state, layout, range, current }, part, entry = 0) => {
    const split = part && splitLetterStrokes(state);
    const unshadowed = { shadow: null, shadows: null };
    const shown = !split ? state : part === "under" ? { ...state, strokes: [split.under[entry]], ...(split.solid && !entry ? {} : unshadowed) }
      : { ...state, strokes: split.over, ...(split.solid ? unshadowed : {}) };
    // With outside strokes drawn first, material print goes under the first of them, wear cuts
    // every pass alike, and texture stays on the letters.
    const passes = !split ? {} : { reach: strokeReach(state), only: part === "under" ? (entry ? ["wear"] : ["wear", "print"]) : ["wear", "texture"] };
    const paths = part === "under" ? withMaterial(textListStrokes(current, shown, context), current, shown, context, passes)
      : helpers.backdropContent(withMaterial(layoutUnitPaths(layout, range, current, shown, context), current, shown, context, passes), layer, shown, context, { unit: current });
    const painted = helpers.effectContent(paths, layer, shown, context, withPrintBounds(layoutUnitBounds(layout, range, current, context), shown));
    recordTextUnitBounds(layer, shown, painted, context);
    return clipTextUnit(`<g opacity="${fmt(Math.max(0, Math.min(1, finite(state.opacity, 1))))}" transform="${transformFor(state)}"${filterFor(shown, context, hasFilterEffect(shown) ? painted.bounds : null)}${label ? ` aria-label="${escapeXml(unit.text)}"` : ""}>${painted.content}</g>`, state, context);
  };
  if (!drawn.some(({ state }) => splitLetterStrokes(state))) return drawn.map((item) => unitSvg(item, null)).join("");
  const entries = Math.max(...drawn.map(({ state }) => splitLetterStrokes(state)?.under.length ?? 0));
  const under = Array.from({ length: entries }, (_, entry) => drawn.filter(({ state }) => splitLetterStrokes(state)?.under.length > entry)
    .map((item) => unitSvg(item, "under", entry)).join("")).join("");
  return `${under}${drawn.map((item) => unitSvg(item, "over")).join("")}`;
}

export function textSvg(layer, base, context, helpers) {
  const plan = textAnimationPlan(layer, context.fonts);
  const { units } = plan;
  if (!plan.separate) {
    const layout = layoutText(base, context.fonts);
    const missing = layout.lines.some((line) => line.glyphs.some((glyph) => glyph.missing));
    const whole = wholeLayout(layout, context);
    return `<g role="img" aria-label="${escapeXml(layout.text)}"${missing ? ' data-missing-glyphs="true"' : ""}>${missing ? "<title>Some characters are unavailable and are shown as boxes.</title>" : ""}${withMaterial(layoutUnitPaths(layout, "layer", whole, base, context), whole, base, context)}</g>`;
  }
  return unitsSvg(layer, units.map((unit, index) => ({
    unit,
    state: textAnimationUnitState(plan, index, context.time, { design: context.design }),
  })), context, true, helpers);
}

// A text layer with Change text operations (textChange.js): each string drawn at this time, with
// each of its units in its own state (textChangeDraw.js), as one labelled image per string.
export function changedTextSvg(layer, context, helpers) {
  return textDrawingsAt(layer, context.time, context.fonts).map((drawing) => {
    const units = unitsSvg(layer, drawing.units, context, false, helpers);
    return `<g role="img" aria-label="${escapeXml(drawing.text)}">${units}</g>`;
  }).join("");
}
