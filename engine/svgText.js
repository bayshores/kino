import { LETTER_SPACING_LIMIT, letterSpacingPercent } from "./letterSpacing.js";
import { normalizeTextStyleRanges } from "./textStyleRanges.js";
import { fail, finiteNumber, getAttribute, gradientPaint, parseLength, styleFor, validateAttributes } from "./svgStyle.js";

const SVG_GRAPHEMES = new Intl.Segmenter(undefined, { granularity: "grapheme" });
const RANGE_STYLE_KEYS = ["fontFamily", "fontSource", "fontWeight", "fontStyle", "fontSize", "fill", "letterSpacing"];
const POSITIONED_TSPAN_ATTRIBUTES = new Set(["x", "y", "dx", "dy", "rotate", "textlength", "lengthadjust", "baseline-shift"]);
const SUPPORTED_TSPAN_ATTRIBUTES = new Set([
  "id", "class", "style", "font-family", "font-size", "font-weight", "font-style",
  "letter-spacing", "fill", "fill-opacity", "color",
]);

// SVG letter-spacing in pixels: "normal" is 0, "0.1em" is a tenth of the font size, and any
// other length is read like the other SVG lengths (px, pt, mm, ...). A percentage is refused.
function svgLetterSpacingPixels(value, fontSize) {
  const text = String(value ?? "").trim();
  if (text.toLowerCase() === "normal") return 0;
  const em = text.match(/^([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)em$/i);
  if (em) return finiteNumber(em[1], "letter-spacing") * fontSize;
  return parseLength(text, 0, 0, "letter-spacing", { percent: false });
}

function textStyle(style, viewport, gradients, warnings, label = "text") {
  if (String(style["font-size"]).trim().endsWith("%"))
    fail("Percentage font-size needs ancestor font metrics that this importer does not have.");
  const fontSize = parseLength(style["font-size"], 16, viewport.height, `${label} font-size`, { percent: true });
  if (!(fontSize > 0) || fontSize > 10_000) fail(`${label} font-size must be from 0 to 10,000 pixels.`);
  const letterSpacingPixels = svgLetterSpacingPixels(style["letter-spacing"], fontSize);
  const letterSpacing = letterSpacingPercent(letterSpacingPixels, fontSize);
  if (!Number.isFinite(letterSpacing) || Math.abs(letterSpacing) > LETTER_SPACING_LIMIT)
    fail(`${label} letter-spacing exceeds the model limit.`);
  const weightValue = style["font-weight"] === "normal" ? "400" : style["font-weight"] === "bold" ? "700" : style["font-weight"];
  const fontWeight = finiteNumber(weightValue, `${label} font-weight`, { min: 1, max: 1000 });
  const rawFamily = String(style["font-family"] ?? "Arial").split(",")[0].trim().replace(/^['"]|['"]$/g, "");
  if (/url\s*\(/i.test(rawFamily)) fail("SVG font URL references are unsupported; font files are never fetched during import.");
  const fontFamily = rawFamily || "Arial";
  const rawFontStyle = String(style["font-style"] ?? "normal").trim().toLowerCase();
  let fontStyle = rawFontStyle;
  if (rawFontStyle === "oblique") {
    fontStyle = "italic";
    warnings.add(`${label} oblique text is imported as italic.`);
  } else if (rawFontStyle !== "normal" && rawFontStyle !== "italic") {
    fail(`${label} font-style must be normal, italic, or oblique.`);
  }
  const fill = gradientPaint(style, gradients, warnings, "fill", "fill-opacity");
  return { fontFamily: fontFamily.slice(0, 256), fontSource: "", fontWeight, fontStyle, fontSize, fill, letterSpacing, letterSpacingPixels };
}

function sameStyleValue(left, right) {
  return JSON.stringify(left) === JSON.stringify(right);
}

function textStyleDelta(style, base) {
  const result = {};
  for (const key of RANGE_STYLE_KEYS) {
    if (key === "fontSource") continue;
    if (!sameStyleValue(style[key], base[key])) result[key] = style[key];
  }
  if ((result.fontFamily !== undefined || result.fontWeight !== undefined || result.fontStyle !== undefined) && base.fontSource)
    result.fontSource = "";
  return result;
}

function sameTextStyle(left, right) {
  return RANGE_STYLE_KEYS.every((key) => sameStyleValue(left[key], right[key])) &&
    sameStyleValue(left.letterSpacingPixels, right.letterSpacingPixels);
}

function rangesOnGraphemes(text, runs, base, warnings) {
  if (runs.every((run) => sameTextStyle(run.style, base))) return [];
  const candidates = [];
  let runIndex = 0;
  let expandedBoundary = false;
  for (const grapheme of SVG_GRAPHEMES.segment(text)) {
    const start = grapheme.index;
    const end = start + grapheme.segment.length;
    while (runIndex < runs.length && runs[runIndex].end <= start) runIndex += 1;
    const first = runs[runIndex];
    if (!first || first.start > start || first.end < start + 1)
      fail("text style runs do not cover a grapheme boundary.");
    let check = runIndex;
    while (check < runs.length && runs[check].start < end) {
      const run = runs[check];
      if (run.start < end && run.end > start && !sameTextStyle(first.style, run.style))
        expandedBoundary = true;
      check += 1;
    }
    const delta = textStyleDelta(first.style, base);
    if (Object.keys(delta).length) candidates.push({ start, end, style: delta });
  }
  if (expandedBoundary)
    warnings.add("An SVG tspan style boundary inside a grapheme is applied to the whole grapheme using its first character's style.");
  return normalizeTextStyleRanges(text, candidates, "SVG text");
}

function inspectTspan(element, warnings) {
  let positioned = false;
  let otherUnsupported = false;
  for (const attribute of Array.from(element.attributes || [])) {
    const name = attribute.name.toLowerCase();
    if (POSITIONED_TSPAN_ATTRIBUTES.has(name)) positioned = true;
    else if (!SUPPORTED_TSPAN_ATTRIBUTES.has(name) && !name.startsWith("data-") && !name.startsWith("aria-") && name !== "role")
      otherUnsupported = true;
  }
  if (positioned) warnings.add("Positioned <tspan> text is flattened to one text layer; character positions are not preserved.");
  if (otherUnsupported) warnings.add("Unsupported <tspan> styling is flattened to one text layer.");
}

function collectTextRuns(element, baseStyle, viewport, gradients, warnings) {
  const runs = [];
  let offset = 0;
  const visit = (parent, inherited) => {
    for (const child of Array.from(parent.childNodes || [])) {
      if (child.nodeType === 3 || child.nodeType === 4) {
        const value = String(child.nodeValue ?? "");
        if (!value) continue;
        runs.push({ start: offset, end: offset + value.length, text: value, style: textStyle(inherited, viewport, gradients, warnings, "tspan") });
        offset += value.length;
      } else if (child.nodeType === 1) {
        const tag = child.localName || child.nodeName;
        if (tag === "tspan") inspectTspan(child, warnings);
        else if (tag !== "a") warnings.add(`Nested <${tag}> text is flattened to one text layer.`);
        validateAttributes(child, warnings);
        visit(child, styleFor(child, inherited, warnings));
      }
    }
  };
  visit(element, baseStyle);
  return runs;
}

export function parseText(element, style, viewport, gradients, warnings) {
  const base = textStyle(style, viewport, gradients, warnings);
  const text = String(element.textContent || "");
  if (text.length > 2_000_000) fail("text content exceeds the model's 2 MB layer text limit.");
  if (!text) return null;
  const runs = collectTextRuns(element, style, viewport, gradients, warnings);
  if (runs.map((run) => run.text).join("") !== text)
    fail("text node content could not be read without changing its offsets.");
  const textStyleRanges = rangesOnGraphemes(text, runs, base, warnings);
  if (text.includes("\n")) warnings.add("Multiline SVG text uses kino line spacing and may need adjustment.");
  warnings.add("Text width uses an approximate font metric; font shaping and wrapping may differ from the source SVG.");
  const x = parseLength(getAttribute(element, "x"), 0, viewport.width, "text x");
  const baseline = parseLength(getAttribute(element, "y"), 0, viewport.height, "text y");
  const width = Math.max(1, runs.reduce((sum, run) => sum + [...run.text].reduce((line, character) => {
    let factor = 0.56;
    if (/\s/.test(character)) factor = 0.32;
    else if (/[ilI.,'!:;|]/.test(character)) factor = 0.28;
    else if (/[MW@#%&]/.test(character)) factor = 0.82;
    else if (/[\u2e80-\uffff]/u.test(character)) factor = 1;
    return line + Math.max(0, run.style.fontSize * factor + run.style.letterSpacingPixels);
  }, 0), 0));
  let lineHeight = 1.2;
  const rawLineHeight = style["line-height"];
  if (rawLineHeight && rawLineHeight !== "normal") {
    const parsedLineHeight = Number(rawLineHeight);
    if (Number.isFinite(parsedLineHeight) && parsedLineHeight > 0 && parsedLineHeight <= 100) lineHeight = parsedLineHeight;
    else warnings.add("Text line-height units are not represented; standard spacing is used.");
  }
  const height = Math.max(base.fontSize, ...runs.map((run) => run.style.fontSize)) * lineHeight;
  const anchor = style["text-anchor"];
  if (!["start", "middle", "end"].includes(anchor))
    warnings.add(`Text anchor “${anchor}” is unsupported; start alignment is used.`);
  const left = anchor === "middle" ? x - width / 2 : anchor === "end" ? x - width : x;
  const { letterSpacingPixels: _letterSpacingPixels, ...baseProperties } = base;
  return {
    text,
    x: left,
    y: baseline - base.fontSize,
    width,
    height,
    ...baseProperties,
    ...(textStyleRanges.length ? { textStyleRanges } : {}),
    lineHeight,
  };
}
