// Advice for hand-drawn strokes (never a gate): pen strokes and boiling edges (engine/pen.js,
// shapeModifiers.js) that read as weak drawing. Each reads the model (no render): a layer's `drawn`
// facts (kinoTimeline.js) and its sampled opacity and scale.
import { boxAt, longestRun, runs } from "../model.js";
import { sec } from "../analysis.js";

// Under this many pixels at output size a pen line reads as a hairline, not a hand stroke.
export const PEN_MIN_PX = 2;
// The size a fix draws: a clear stroke, not just over the floor.
const PEN_FIX_PX = 3;
// A drawn boil reads as hand animation at 8 to 12 new drawings a second; over 15 it shimmers.
export const BOIL_MAX = 15;
const BOIL_FIX = 10;
// More than this many pen-stroked path accents on screen together for longer than the hold is clutter.
export const DOODLES_MAX = 2;
export const CLUTTER_HOLD = 0.5;
// A layer seen at 5% opacity or more is on screen.
const SEEN = 0.05;
// A thin or scaled-in moment shorter than this is an entrance, not the stroke's look.
const THIN_HOLD = 0.3;

const seenAt = (item, index) => item.samples.opacity[index] >= SEEN;
const drawnItems = (model) => model.items.filter((item) => item.drawn && !item.isMask);

/** pen_too_thin: a pen stroke drawn under 2 px wide at output size (the layer's and groups' scale counted). */
export function penTooThin(model, ctx) {
  const findings = [];
  const hold = Math.max(1, Math.round(THIN_HOLD * model.fps));
  for (const item of drawnItems(model)) {
    if (!(item.drawn.penSize > 0)) continue;
    const thin = (index) => seenAt(item, index) && item.drawn.penSize * item.samples.scale[index] < PEN_MIN_PX;
    const run = longestRun(runs(model.times.length, thin).filter((one) => one.length >= hold));
    if (!run) continue;
    const scale = item.samples.scale[Math.round((run.from + run.to) / 2)];
    const drawn = item.drawn.penSize * scale;
    // The pen that draws PEN_FIX_PX at this scale, inside the pen's own range (0..500).
    const penSize = Math.min(500, Math.ceil(PEN_FIX_PX / Math.max(scale, 1e-3)));
    findings.push({
      rule: "pen_too_thin", severity: "info", itemId: item.id, at: sec(model.times[run.from]), until: sec(model.times[run.to]),
      message: `${ctx.name(item)} draws a pen stroke ${drawn.toFixed(1)} px wide at output size; under ${PEN_MIN_PX} px reads as a hairline, not a hand-drawn line.`,
      measured: `penSize ${item.drawn.penSize} at scale ${scale.toFixed(2)} = ${drawn.toFixed(1)} px`,
      required: `at least ${PEN_MIN_PX} px at output size (3 to 12 px reads as hand-drawn)`,
      fix: { kind: "item", itemId: item.id, properties: { penSize }, why: `penSize ${penSize} draws ${PEN_FIX_PX} px` },
    });
  }
  return findings;
}

/** boil_too_fast: penBoil or roughenBoil over 15 a second shimmers; hand animation boils at 8 to 12. */
export function boilTooFast(model, ctx) {
  const findings = [];
  for (const item of drawnItems(model)) {
    const pen = item.drawn.penSize > 0 && item.drawn.penBoil > BOIL_MAX;
    const rough = item.drawn.roughenSize > 0 && item.drawn.roughenBoil > BOIL_MAX;
    if (!pen && !rough) continue;
    const first = model.times.findIndex((_, index) => seenAt(item, index));
    if (first < 0) continue;
    const fields = [pen ? ["penBoil", item.drawn.penBoil] : null, rough ? ["roughenBoil", item.drawn.roughenBoil] : null].filter(Boolean);
    findings.push({
      rule: "boil_too_fast", severity: "info", itemId: item.id, at: sec(model.times[first]),
      message: `${ctx.name(item)} redraws its ${pen ? "stroke" : "edge"} ${fields.map(([, value]) => value).join(" and ")} times a second; over ${BOIL_MAX} shimmers, hand animation boils at 8 to 12.`,
      measured: fields.map(([key, value]) => `${key} ${value}`).join(", "),
      required: `at most ${BOIL_MAX} a second (8 to 12 reads as drawn on twos)`,
      fix: { kind: "item", itemId: item.id, properties: Object.fromEntries(fields.map(([key]) => [key, BOIL_FIX])), why: `boil ${BOIL_FIX} a second` },
    });
  }
  return findings;
}

/** doodle_clutter: more than two pen-stroked path accents on screen together for over 0.5 s. Advice only. */
export function doodleClutter(model, ctx) {
  // Path accents with a pen; traced line art is a drawing of the footage, not an accent.
  const doodles = drawnItems(model).filter((item) => item.kind === "path" && item.drawn.penSize > 0 && !item.drawn.lineArt);
  if (doodles.length <= DOODLES_MAX) return [];
  const hold = Math.max(1, Math.ceil(CLUTTER_HOLD * model.fps + 1e-6));
  const together = (index) => doodles.filter((item) => seenAt(item, index)).length > DOODLES_MAX;
  const run = longestRun(runs(model.times.length, together).filter((one) => one.length > hold));
  if (!run) return [];
  const mid = Math.round((run.from + run.to) / 2);
  const shown = doodles.filter((item) => seenAt(item, mid));
  return [{
    rule: "doodle_clutter", severity: "info", at: sec(model.times[run.from]), until: sec(model.times[run.to]),
    message: `${shown.length} pen-stroked doodles are on screen together for ${sec((run.length - 1) / model.fps)} s (${shown.slice(0, 4).map((item) => ctx.name(item)).join(", ")}); that reads like a stock hand-drawn pack.`,
    measured: `${shown.length} doodles at once from ${sec(model.times[run.from])} s to ${sec(model.times[run.to])} s`,
    required: `at most ${DOODLES_MAX} on screen together for over ${CLUTTER_HOLD} s: one doodle per subject, on a hit, gone soon after`,
    fix: { kind: "hint", text: "Keep one doodle per subject: hide or delete the extras, or stagger them so one leaves before the next draws." },
  }];
}

// A doodle off its target: the layer it was drawn around moved this far (px, or this share of the box's short side).
export const OFF_TARGET_PX = 12;
export const OFF_TARGET_SHARE = 0.08;

/**
 * doodle_off_target: a doodle is drawn once, on the box of the layer it goes around (doodleFrom). When
 * that layer has since moved, resized or animates away from that box while both are on screen for
 * over 0.3 s, the mark no longer sits on it. Advice only; the fix is to send the doodle again.
 */
export function doodleOffTarget(model, ctx) {
  const findings = [];
  const hold = Math.max(1, Math.round(THIN_HOLD * model.fps));
  for (const item of model.items) {
    const placed = item.doodleFrom?.box;
    const target = placed && model.items.find((entry) => entry.id === item.doodleFrom.layer);
    if (!target || target === item || placed.length !== 4) continue;
    const [left, top, right, bottom] = placed;
    const tolerance = Math.max(OFF_TARGET_PX, OFF_TARGET_SHARE * Math.min(right - left, bottom - top));
    const off = (index) => {
      const { x0, y0, x1, y1 } = boxAt(target, index);
      return Math.max(Math.abs(x0 - left), Math.abs(y0 - top), Math.abs(x1 - right), Math.abs(y1 - bottom));
    };
    const away = (index) => seenAt(item, index) && seenAt(target, index) && off(index) > tolerance;
    const run = longestRun(runs(model.times.length, away).filter((one) => one.length >= hold));
    if (!run) continue;
    const worst = Math.max(...Array.from({ length: run.length }, (_, step) => off(run.from + step)));
    findings.push({
      rule: "doodle_off_target", severity: "info", itemId: item.id, at: sec(model.times[run.from]), until: sec(model.times[run.to]),
      message: `${ctx.name(item)} was drawn around ${ctx.name(target)}, which is up to ${Math.round(worst)} px away from there from ${sec(model.times[run.from])} s; the mark no longer sits on it.`,
      measured: `${Math.round(worst)} px off the box it was drawn on (${Math.round(left)},${Math.round(top)} to ${Math.round(right)},${Math.round(bottom)})`,
      required: `within ${Math.round(tolerance)} px of that box while both are on screen`,
      fix: { kind: "hint", text: `Send the doodle again: update_layer {layer:"${item.name ?? item.id}", properties:{doodle:${JSON.stringify({ kind: item.doodleFrom.kind, around: target.name ?? target.id, pad: item.doodleFrom.pad, seed: item.doodleFrom.seed, ...(item.doodleFrom.poses ? { poses: item.doodleFrom.poses } : {}) })}}} draws it on ${ctx.name(target)} where it rests now.` },
    });
  }
  return findings;
}
