// Polish rules: the things a viewer calls sloppy even when every gate passes:
//   font_fallback (gate)        a text drawn in another face than the one asked for
//   text_wrap                   a short title that breaks, punctuation alone on a line, an orphan
//   text_collision (gate)       two texts (or a text and another text's plate) touching on screen
//   text_ghost (gate)           two texts crossfading in one place, so their letters mix
//   cut_off_at_rest             a picture or device cut by, or crowding, the frame edge while still (polishStatic.js)
//   held_static                 nothing moves on screen for more than 1.5 s (polishStatic.js)
//   off_brand_font              text outside the brand's fonts, or 3+ type families with no brand
//   text_on_busy (rendered)     text over fine detail (a phone screen, a busy recording) (polishPixels.js)
//   small_on_empty (rendered)   the picture is a small island on a flat empty frame (polishPixels.js)
//   render_artifact (rendered)  flat saturated slabs an RGB split draws over the picture (polishPixels.js)
// The rendered rules share the frames the contrast check renders (ctx.renderFrames caches them).
import { atFullOpacity, coversFrame, headlines, maxOpacity, readableFloor, readingTexts, sec, wordsOf } from "../analysis.js";
import { area, boxAt, chainOf, intersection, longestRun, overlapArea, roundBox, runs, tweensOf, visibleBoxAt } from "../checkView.js";
import { safeRect } from "./layout.js";
import { anchorOf, brandFamilies, familyKey, frameShare, freeSpot, samplesIn, seconds, sharesBox, spanOf, unionOf } from "./polishShared.js";

export { freeSpot, frozenAt, layerMovingAt, motionAt, screenSize } from "./polishShared.js";
export { cutOffAtRest, fitInside, heldStatic } from "./polishStatic.js";
export { BUSY_SHARE, contentShare, edgeShare, renderArtifact, slabShare, smallOnEmpty, textOnBusy } from "./polishPixels.js";

// ---------------------------------------------------------------- font_fallback

/**
 * A text the renderer cannot draw in the face it asks for: the family is not loaded or the weight
 * is not (nearest loaded weight is 100 or more away). One finding per asked face.
 */
export function fontFallback(model, ctx) {
  const byFace = new Map();
  const axesOff = [];
  for (const item of readingTexts(model)) {
    const font = item.font;
    if (!font) continue;
    const familyOff = !font.sameFamily;
    const weightOff = Math.abs(font.drawnWeight - font.weight) >= 100;
    const styleOff = font.drawnStyle !== font.style;
    // Axes (fontAxes.js) the face drawn does not have: the variable face did not load.
    if (!familyOff && !weightOff && !styleOff && font.missingAxes?.length) {
      axesOff.push({ item, font });
      continue;
    }
    if (!familyOff && !weightOff && !styleOff) continue;
    const key = `${familyKey(font.family)}|${font.weight}|${font.style}`;
    if (!byFace.has(key)) byFace.set(key, { font, items: [], familyOff });
    byFace.get(key).items.push(item);
  }
  const brand = brandFamilies(ctx);
  const axisFindings = axesOff.map(({ item, font }) => ({
    rule: "font_fallback", severity: "error", itemId: item.id, itemIds: [item.id],
    measured: `${font.drawnFamily} has no ${font.missingAxes.join(", ")} axis`, required: `a variable ${font.family} with ${font.missingAxes.join(", ")}`,
    message: `${ctx.name(item)} asks for the ${font.missingAxes.join(", ")} axis, but the ${font.drawnFamily} face loaded is not variable on it, so the axes do nothing. Import the variable ${font.family} file, or remove axes.`,
  }));
  return [...axisFindings, ...[...byFace.values()].map(({ font, items, familyOff }) => {
    const face = (family, weight, style) => `${family} ${weight}${style === "italic" ? " italic" : ""}`;
    const asked = face(font.family, font.weight, font.style);
    const drawn = face(font.drawnFamily, font.drawnWeight, font.drawnStyle);
    const names = items.slice(0, 4).map((item) => ctx.name(item)).join(", ") + (items.length > 4 ? ` and ${items.length - 4} more` : "");
    const itemIds = items.map((item) => item.id);
    // The automatic fix asks for a face kino has: the nearest loaded weight of the same family,
    // else the brand's first font (at the nearest weight it has), else the face it draws now.
    const fix = !familyOff ? { kind: "font", itemIds, family: font.family, weight: font.drawnWeight, style: font.drawnStyle, auto: true, why: `the nearest weight loaded (${font.drawnWeight})` }
      : brand.length ? { kind: "font", itemIds, family: brand[0], weight: font.weight, nearest: true, auto: true, why: `the brand font ${brand[0]}` }
      : { kind: "font", itemIds, family: font.drawnFamily, weight: font.drawnWeight, style: font.drawnStyle, auto: true, why: `the face it draws in now (${drawn})` };
    return {
      rule: "font_fallback", severity: "error", itemId: items[0].id, itemIds,
      measured: `drawn in ${drawn}`, required: asked,
      message: `${names} ${items.length === 1 ? "asks" : "ask"} for ${asked}, which is not loaded, so ${items.length === 1 ? "it draws" : "they draw"} in ${drawn}${familyOff ? ", another typeface" : ", the nearest weight kino has"}. The fix asks for a face kino has; to get ${asked} instead, set_font it again when the font catalog has it.`,
      fix,
    };
  })];
}

// ---------------------------------------------------------------- text_wrap

const PUNCTUATION_ONLY = /^[\p{P}\p{S}]+$/u;

// What is wrong with one set of lines, or null: a title of 1 to 3 words that the layout wraps,
// a line that is only punctuation, or a last line of one short word under a much longer line.
function wrapProblem(item, lines) {
  if (!lines.some((line) => line.soft)) return null;
  const words = wordsOf(item.text).length;
  const lone = lines.find((line, index) => index > 0 && lines[index - 1].soft && PUNCTUATION_ONLY.test(line.text));
  if (lone) return { kind: "punctuation", severity: "error", text: `"${lone.text}" alone on a line` };
  // One word broken over lines is always wrong; a 2 or 3 word title stacked by the wrap may be
  // on purpose (a slam title), so it is a warning.
  if (words <= 3) return { kind: "title", severity: words === 1 ? "error" : "warn", text: `a ${words}-word title broken over ${lines.length} lines` };
  for (let index = 1; index < lines.length; index += 1) {
    const [above, line] = [lines[index - 1], lines[index]];
    if (!above.soft || line.soft) continue;
    if (wordsOf(line.text).length === 1 && line.width <= 0.4 * above.width)
      return { kind: "orphan", severity: "warn", text: `"${line.text}" alone under "${above.text}"` };
  }
  return null;
}

// The fix for a wrapped text: the width that fits it on one line (inside the safe area), or the
// narrowest width that balances its lines. A title of 1 to 3 words too wide for one line gets a
// smaller size that fits when still above type_min. Applied automatically only when the layer's
// own box is in frame pixels (no group around it, drawn at its own size).
function wrapFix(model, item, run, safe) {
  const hint = { kind: "hint", text: "Make the text box wider, set fewer words per line, or put a line break where it reads best." };
  const widths = item.wrapWidths;
  if (!widths || item.textResize === "width-height") return hint;
  const scale = item.samples.scale[run.from] || 1;
  const plain = !item.parentId && Math.abs(scale - 1) < 0.02;
  const anchor = anchorOf(item);
  const safeWidth = safe.x1 - safe.x0;
  const place = (width) => {
    const x = item.restX - (width - item.restWidth) * anchor;
    return Math.round(plain ? Math.min(Math.max(x, safe.x0), safe.x1 - width) : x);
  };
  const fitsOne = widths.oneLine * scale <= safeWidth;
  if (fitsOne || wordsOf(item.text).length > 3) {
    const width = fitsOne ? widths.oneLine : widths.balanced;
    if (Math.abs(width - item.restWidth) < 2) return hint;
    return {
      kind: "item", itemId: item.id, properties: { width, x: place(width) },
      auto: plain && width * scale <= safeWidth,
      why: fitsOne ? "width fits one line" : `width balances its ${widths.lines} lines`,
    };
  }
  const floor = readableFloor(model);
  const least = (item.role === "headline" ? floor.headline : floor.body) / scale;
  const size = Math.floor((item.fontSize * (safeWidth / scale - 4)) / widths.oneLine);
  if (size < least) return { kind: "hint", text: `It is too long for one line at a readable size (${Math.ceil(least)}px or more): say it in fewer letters, or set the line break yourself.` };
  const width = Math.min(Math.floor(safeWidth / scale), Math.ceil((widths.oneLine * size) / item.fontSize) + 4);
  return { kind: "item", itemId: item.id, properties: { fontSize: size, width, x: place(width) }, auto: plain, why: `size ${size} fits one line` };
}

export function textWrap(model, ctx) {
  const findings = [];
  const safe = safeRect(model);
  for (const item of readingTexts(model)) {
    if (!item.lineSets?.length) continue;
    const problems = item.lineSets.map((lines) => wrapProblem(item, lines));
    if (!problems.some(Boolean)) continue;
    const run = longestRun(runs(model.times.length, (index) => atFullOpacity(item, index) && Boolean(problems[item.samples.lineSet[index]])));
    if (!run || seconds(model, run) < 0.2) continue;
    const problem = problems[item.samples.lineSet[run.from]];
    const lines = item.lineSets[item.samples.lineSet[run.from]];
    findings.push({
      rule: "text_wrap", severity: problem.severity, itemId: item.id, ...spanOf(model, run), bbox: roundBox(boxAt(item, run.from)),
      measured: problem.text, required: problem.kind === "orphan" ? "no one-word last line" : "no wrap",
      message: `${ctx.name(item)} wraps as ${lines.map((line) => `"${line.text}"`).join(" / ")}: ${problem.text} (${sec(seconds(model, run))}s).`,
      fix: wrapFix(model, item, run, safe),
    });
  }
  return findings;
}

// ---------------------------------------------------------------- text_collision

// A plate: a painted shape drawn just under a text that holds it (a pill, a tile, a card), no
// more than 6 times the text's area and 15% of the frame. Its edge belongs to the text.
function platesOf(model, text, index, shapes) {
  const box = boxAt(text, index);
  const size = area(box);
  if (!size) return [];
  return shapes.filter((shape) => shape.z < text.z && shape.samples.opacity[index] >= 0.3 && !chainOf(model, text).includes(shape)
    && overlapArea(boxAt(shape, index), box) >= 0.9 * size
    && area(boxAt(shape, index)) <= 6 * size && frameShare(model, boxAt(shape, index)) <= 0.15);
}

function textPriority(item) {
  if (item.role === "caption") return 0;
  return ["headline", "logo", "cta"].includes(item.role) ? 2 : 1;
}
const firstShown = (item) => item.samples.opacity.findIndex((value) => value >= 0.5);

/** [mover, keeper] of two colliding texts: the lower priority one moves, else the later one, else the one on top. */
export function collisionMover(model, one, two) {
  const rank = (item) => [textPriority(item), -firstShown(item), -item.z];
  const [a, b] = [rank(one), rank(two)];
  for (let key = 0; key < a.length; key += 1) if (a[key] !== b[key]) return a[key] < b[key] ? [one, two] : [two, one];
  return [two, one];
}

// The fix for a collision: move the mover (and a plate only it sits on) to the nearest free
// place in the safe area; if there is none, end it before the collision, or start it after.
function collisionFix(model, mover, run, at, { texts, platesFor }) {
  const scale = mover.samples.scale[at] || 1;
  const gap = Math.max(4, Math.round(0.25 * (mover.fontSize ?? 40) * scale));
  const others = texts.filter((text) => text !== mover);
  const carried = platesFor(mover, at).filter((plate) => !others.some((text) => text.samples.opacity[at] >= 0.05 && overlapArea(boxAt(plate, at), boxAt(text, at)) > 0));
  const obstaclesAt = (index) => others.filter((text) => text.samples.opacity[index] >= 0.05)
    .flatMap((text) => [boxAt(text, index), ...platesFor(text, index).filter((plate) => !carried.includes(plate)).map((plate) => boxAt(plate, index))]);
  const box = boxAt(mover, at);
  const keeperBoxes = obstaclesAt(at);
  const keeperMiddle = keeperBoxes.length ? (unionOf(keeperBoxes).y0 + unionOf(keeperBoxes).y1) / 2 : 0;
  const spot = freeSpot(model, [mover, ...carried], { gap, obstaclesAt, first: keeperMiddle <= (box.y0 + box.y1) / 2 ? "down" : "up" });
  if (spot) {
    const moves = [mover, ...carried].map((item) => ({ kind: "move", itemId: item.id, dx: Math.round(spot.dx), dy: Math.round(spot.dy) }));
    return { kind: "group", changes: moves, auto: true, why: `moved ${Math.round(Math.hypot(spot.dx, spot.dy))}px to a free place` };
  }
  const shown = runs(model.times.length, (index) => mover.samples.opacity[index] >= 0.05).find((span) => span.from <= run.from && span.to >= run.to);
  const half = samplesIn(model, 0.5);
  if (shown && run.from - shown.from >= half)
    return { kind: "retime", itemId: mover.id, end: sec(model.times[run.from]), auto: true, why: `leaves at ${sec(model.times[run.from])}s, before it would touch` };
  if (shown && shown.to - run.to >= half)
    return { kind: "retime", itemId: mover.id, start: sec(model.times[Math.min(shown.to, run.to + 1)]), auto: true, why: `comes on at ${sec(model.times[run.to + 1] ?? model.duration)}s, after the other` };
  return { kind: "hint", text: "There is no free place in the safe area while both show: make one of them smaller or shorter." };
}

export function textCollision(model, ctx) {
  const texts = readingTexts(model).filter((item) => !item.allowOverlap);
  if (texts.length < 2) return [];
  const shapes = model.items.filter((item) => item.painted && !item.isMask && item.kind !== "text" && item.kind !== "image" && item.kind !== "video" && !coversFrame(model, item));
  const findings = [];
  const count = model.times.length;
  const platesAt = new Map();
  const platesFor = (text, index) => {
    const key = `${text.id}@${index}`;
    if (!platesAt.has(key)) platesAt.set(key, platesOf(model, text, index, shapes));
    return platesAt.get(key);
  };
  for (let a = 0; a < texts.length; a += 1) {
    for (let b = a + 1; b < texts.length; b += 1) {
      const [one, two] = [texts[a], texts[b]];
      let what = null;
      const touching = (index) => {
        if (one.samples.opacity[index] < 0.5 || two.samples.opacity[index] < 0.5) return false;
        const [inkOne, inkTwo] = [boxAt(one, index), boxAt(two, index)];
        const inkShared = overlapArea(inkOne, inkTwo);
        if (inkShared >= 0.02 * Math.min(area(inkOne), area(inkTwo))) return false;
        if (inkShared > 0 && sharesBox(inkOne, inkTwo)) { what ??= { index, plate: null }; return true; }
        const [platesOne, platesTwo] = [platesFor(one, index), platesFor(two, index)];
        const holds = (plate, text) => overlapArea(boxAt(plate, index), boxAt(text, index)) >= 0.9 * area(boxAt(text, index));
        const own = (list, others, other) => list.filter((plate) => !others.includes(plate) && !holds(plate, other));
        for (const plate of own(platesTwo, platesOne, one)) if (sharesBox(inkOne, boxAt(plate, index))) { what ??= { index, plate, owner: two, other: one }; return true; }
        for (const plate of own(platesOne, platesTwo, two)) if (sharesBox(inkTwo, boxAt(plate, index))) { what ??= { index, plate, owner: one, other: two }; return true; }
        return false;
      };
      const run = longestRun(runs(count, touching));
      if (!run) continue;
      const at = what?.index ?? run.from;
      const [mover, keeper] = collisionMover(model, one, two);
      const by = what?.plate ? ` touches ${ctx.name(what.owner)}'s plate ${ctx.name(what.plate)}` : " touches";
      const subject = what?.plate ? what.other : mover;
      const severity = seconds(model, run) >= 0.2 ? "error" : "info";
      findings.push({
        rule: "text_collision", severity, itemId: mover.id, otherId: keeper.id,
        ...spanOf(model, run), bbox: roundBox(intersection(boxAt(mover, at), what?.plate ? boxAt(what.plate, at) : boxAt(keeper, at))),
        measured: `${sec(seconds(model, run))}s touching`, required: "a clear gap between texts",
        message: `${ctx.name(subject)}${by}${what?.plate ? "" : ` ${ctx.name(subject === mover ? keeper : mover)}`} from ${sec(model.times[run.from])}s to ${sec(model.times[run.to])}s, so they read as one jumbled block.`,
        fix: collisionFix(model, mover, run, at, { texts, platesFor }),
      });
    }
  }
  return findings;
}

// ---------------------------------------------------------------- text_ghost

const wordsAt = (item, index) => String(item.texts?.[item.samples.textIndex?.[index]] ?? item.text ?? "").replace(/\s+/g, " ").trim().toLowerCase();
const middleOf = (box) => [(box.x0 + box.x1) / 2, (box.y0 + box.y1) / 2];

function swapsAway(model, item, run, { moving = true } = {}) {
  const start = boxAt(item, run.from);
  const [x, y] = middleOf(start);
  const shown = (index) => area(visibleBoxAt(model, item, index));
  const revealed = tweensOf(model, item.id).some((tween) => tween.keys.includes("reveal") && tween.start < model.times[run.to] && tween.end > model.times[run.from]);
  if (revealed) return true;
  for (let index = run.from; index <= run.to; index += 1) {
    const [mx, my] = middleOf(boxAt(item, index));
    if (moving && Math.hypot(mx - x, my - y) >= 0.25 * Math.max(1, start.y1 - start.y0)) return true;
    if (item.clipIds?.length && Math.abs(shown(index) - shown(run.from)) >= 0.25 * Math.max(1, shown(run.from), shown(index))) return true;
  }
  return false;
}

function ghostFix(model, outgoing, incoming, run) {
  let gone = run.to + 1;
  while (gone < model.times.length && outgoing.samples.opacity[gone] > 0.05) gone += 1;
  const entrances = tweensOf(model, incoming.id).filter((tween) => tween.kind === "in");
  const offset = { kind: "hint", text: "Stagger them (the old text fully out before the new one starts, or a 0.1 s gap), or set one in another place." };
  if (gone >= model.times.length || !entrances.length) return offset;
  const start = sec(model.times[gone]);
  const delay = start - Math.min(...entrances.map((tween) => tween.start));
  const settled = Math.max(...entrances.map((tween) => tween.end)) + delay;
  const leaves = tweensOf(model, incoming.id).filter((tween) => tween.kind === "out" && tween.start >= model.times[run.to]).map((tween) => tween.start);
  if (delay <= 0 || (leaves.length && settled + 0.3 > Math.min(...leaves))) return offset;
  return { kind: "retime", itemId: incoming.id, start, auto: true, why: `its entrance starts at ${start}s, after the old text is gone` };
}

export function textGhost(model, ctx) {
  const texts = readingTexts(model).filter((item) => !item.allowOverlap);
  const findings = [];
  const count = model.times.length;
  const least = 2 / (ctx.outputFps || 30);
  for (let a = 0; a < texts.length; a += 1) {
    for (let b = a + 1; b < texts.length; b += 1) {
      const [one, two] = [texts[a], texts[b]];
      const shotOf = (item) => chainOf(model, item).slice(1).find((parent) => coversFrame(model, parent));
      if (shotOf(one) && shotOf(two) && shotOf(one) !== shotOf(two)) continue;
      const ghosted = (index) => {
        const [p, q] = [one.samples.opacity[index], two.samples.opacity[index]];
        if (p <= 0.25 || q <= 0.25 || Math.min(p, q) >= 0.95 * Math.min(maxOpacity(one), maxOpacity(two))) return false;
        if (wordsAt(one, index) === wordsAt(two, index)) return false;
        const sizes = [one, two].map((item) => (item.fontSize ?? 0) * (item.samples.scale[index] || 0));
        if ([one, two].every((item, k) => item.samples.blur[index] > 0.1 * sizes[k]) || Math.max(...sizes) > 1.4 * Math.min(...sizes)) return false;
        const [boxOne, boxTwo] = [visibleBoxAt(model, one, index), visibleBoxAt(model, two, index)];
        const smaller = Math.min(area(boxOne), area(boxTwo));
        return smaller > 0 && overlapArea(boxOne, boxTwo) > 0.3 * smaller;
      };
      const run = longestRun(runs(count, ghosted));
      if (!run || run.length / model.fps <= least + 1e-6) continue;
      const shownFrom = (item) => item.samples.opacity.findIndex((value) => value > 0.25);
      const [outgoing, incoming] = shownFrom(one) < shownFrom(two) || (shownFrom(one) === shownFrom(two) && one.z <= two.z) ? [one, two] : [two, one];
      if (swapsAway(model, outgoing, run) || swapsAway(model, incoming, run, { moving: false })) continue;
      const box = intersection(visibleBoxAt(model, outgoing, run.from), visibleBoxAt(model, incoming, run.from));
      findings.push({
        rule: "text_ghost", severity: "error", itemId: incoming.id, otherId: outgoing.id,
        ...spanOf(model, run), bbox: roundBox(box),
        measured: `${sec(seconds(model, run))}s both seen in one place`, required: "one text gone before the next shows there",
        message: `${ctx.name(outgoing)} fades out while ${ctx.name(incoming)} fades in on top of it from ${sec(model.times[run.from])}s to ${sec(model.times[run.to])}s, so for a moment their letters mix into a ghost word.`,
        fix: ghostFix(model, outgoing, incoming, run),
      });
    }
  }
  return findings;
}

// ---------------------------------------------------------------- off_brand_font

export function offBrandFont(model, ctx) {
  const texts = readingTexts(model);
  if (!texts.length) return [];
  const families = new Map();
  for (const item of texts) {
    const key = familyKey(item.fontFamily || "Inter");
    if (!families.has(key)) families.set(key, { family: item.fontFamily || "Inter", items: [] });
    families.get(key).items.push(item);
  }
  const brand = brandFamilies(ctx);
  const heads = new Set(headlines(model).map((item) => item.id));
  const findings = [];
  if (brand.length) {
    const allowed = new Set(brand.map(familyKey));
    for (const [key, { family, items }] of families) {
      if (allowed.has(key)) continue;
      const target = items.some((item) => heads.has(item.id)) ? brand[0] : brand[1] ?? brand[0];
      findings.push({
        rule: "off_brand_font", severity: "warn", itemId: items[0].id, itemIds: items.map((item) => item.id),
        measured: family, required: brand.join(" or "),
        message: `${items.length} text layer${items.length === 1 ? "" : "s"} (${items.slice(0, 3).map((item) => ctx.name(item)).join(", ")}) use${items.length === 1 ? "s" : ""} ${family}; the brand's fonts are ${brand.join(" and ")}.`,
        fix: { kind: "font", itemIds: items.map((item) => item.id), family: target, nearest: true, auto: true, why: `the brand font ${target}` },
      });
    }
    return findings;
  }
  if (families.size < 3) return [];
  const ranked = [...families.values()].sort((a, b) => b.items.length - a.items.length);
  for (const { family, items } of ranked.slice(2)) {
    findings.push({
      rule: "off_brand_font", severity: "warn", itemId: items[0].id, itemIds: items.map((item) => item.id),
      measured: `${families.size} type families (${ranked.map((entry) => `${entry.family} ×${entry.items.length}`).join(", ")})`, required: "1 or 2 families",
      message: `${ctx.name(items[0])}${items.length > 1 ? ` and ${items.length - 1} more` : ""} use${items.length === 1 ? "s" : ""} ${family}, a third typeface next to ${ranked[0].family} and ${ranked[1].family}. Say the brand's fonts with set_brand {fonts}, then keep to them.`,
      fix: { kind: "font", itemIds: items.map((item) => item.id), family: ranked[0].family, why: "the video's main typeface" },
    });
  }
  return findings;
}
