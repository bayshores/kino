import { atFullOpacity, coversFrame, inMask, inRest, isHelperLayer, sec } from "../analysis.js";
import { area, boxAt, chainOf, intersection, itemById, longestRun, roundBox, runs, sceneOf, tweensOf, visibleBoxAt } from "../checkView.js";
import { coveredAt } from "../techniques.js";
import { frozenStretches } from "./screens.js";
import { safeRect } from "./layout.js";
import { volumeAt } from "../../animation.js";
import { mediaPlaybackRange } from "../../playback.js";
import { FRAME, frameShare, importantPictures, motionAt, percent, pictureShown, samplesIn, screenSize, seconds, spanOf, unionOf } from "./polishShared.js";

// ---------------------------------------------------------------- cut_off_at_rest

// True when the item's box barely moves around this sample: under 1% of the frame diagonal a second.
function restingAt(model, item, index, diagonal) {
  const lag = samplesIn(model, 0.25);
  const [a, b] = [Math.max(0, index - lag), Math.min(model.times.length - 1, index + lag)];
  if (a === b) return true;
  const [one, two] = [visibleBoxAt(model, item, a), visibleBoxAt(model, item, b)];
  const moved = Math.max(Math.abs(one.x0 - two.x0), Math.abs(one.y0 - two.y0), Math.abs(one.x1 - two.x1), Math.abs(one.y1 - two.y1));
  return (moved * model.fps) / (b - a) <= 0.01 * diagonal;
}

const outward = (value) => (value > 0 ? Math.ceil(value) : value < 0 ? Math.floor(value) : 0);

/**
 * The fix that puts a box (where a layer rests) inside the safe area: a move when it fits, else a
 * scale around its middle (keeping its shape, 1% under the most that fits) and a move.
 */
export function fitInside(box, safe, itemId) {
  const [width, height] = [box.x1 - box.x0, box.y1 - box.y0];
  const most = Math.min((safe.x1 - safe.x0) / width, (safe.y1 - safe.y0) / height);
  const scale = most < 1 ? Math.floor(most * 0.99 * 1000) / 1000 : 1;
  const [middleX, middleY] = [(box.x0 + box.x1) / 2, (box.y0 + box.y1) / 2];
  const sized = { x0: middleX - (width * scale) / 2, y0: middleY - (height * scale) / 2, x1: middleX + (width * scale) / 2, y1: middleY + (height * scale) / 2 };
  const dx = outward(sized.x0 < safe.x0 ? safe.x0 - sized.x0 : sized.x1 > safe.x1 ? safe.x1 - sized.x1 : 0);
  const dy = outward(sized.y0 < safe.y0 ? safe.y0 - sized.y0 : sized.y1 > safe.y1 ? safe.y1 - sized.y1 : 0);
  if (scale === 1) return { kind: "move", itemId, dx, dy, auto: true, why: `moved ${Math.round(Math.hypot(dx, dy))}px inside the safe area` };
  return { kind: "transform", itemId, scale, dx, dy, auto: true, why: `scaled to ${Math.round(scale * 100)}% to sit inside the safe area` };
}

function clippedFix(model, item, fix) {
  const clip = itemById(model, item.clipIds?.at(-1));
  if (!clip) return fix;
  const holder = clip.kind === "group" ? clip : itemById(model, clip.parentId);
  if (holder && (holder === clip || holder.maskId === clip.id)) return { ...fix, itemId: holder.id };
  return { kind: "hint", text: `Move ${item.name ?? item.id} together with its mask ${clip.name ?? clip.id} (group them as a mask group), inside the safe area.` };
}

export function cutOffAtRest(model, ctx) {
  const findings = [];
  const safe = safeRect(model);
  const diagonal = Math.hypot(model.width, model.height);
  for (const item of importantPictures(model)) {
    const problemAt = (index) => {
      if (!atFullOpacity(item, index) || !pictureShown(model, item, index) || coveredAt(model, item, index)) return null;
      const box = visibleBoxAt(model, item, index);
      const whole = area(box);
      if (!whole) return null;
      const cut = 1 - area(intersection(box, FRAME(model))) / whole;
      if (cut > 0.3) return null;
      if (!restingAt(model, item, index, diagonal)) return null;
      const gaps = { left: box.x0, top: box.y0, right: model.width - box.x1, bottom: model.height - box.y1 };
      const margins = { left: safe.x0, top: safe.y0, right: model.width - safe.x1, bottom: model.height - safe.y1 };
      const side = Object.keys(gaps).reduce((worst, key) => (gaps[key] / margins[key] < gaps[worst] / margins[worst] ? key : worst));
      if (gaps[side] >= margins[side] - 0.5) return null;
      if (Math.abs(gaps[side]) <= 0.5) return null;
      return { cut, side, gap: gaps[side], margin: margins[side], box };
    };
    const found = new Map();
    const spans = runs(model.times.length, (index) => {
      const problem = problemAt(index);
      if (problem) found.set(index, problem);
      return Boolean(problem);
    }).filter((span) => seconds(model, span) >= 1);
    const run = longestRun(spans);
    if (!run) continue;
    const total = spans.reduce((sum, span) => sum + seconds(model, span), 0);
    const all = spans.length > 1 ? ` (${sec(total)}s in all, in ${spans.length} stretches from ${sec(model.times[spans[0].from])}s to ${sec(model.times[spans.at(-1).to])}s)` : "";
    let worst = null;
    for (let index = run.from; index <= run.to; index += 1) {
      const problem = found.get(index);
      if (problem && (!worst || problem.gap < worst.gap)) worst = { ...problem, index };
    }
    const { side } = worst;
    const rest = unionOf([...found.values()].map((problem) => problem.box));
    const measured = worst.cut > 0.005 ? `${percent(worst.cut)} cut off at the ${side}` : `${Math.round(worst.gap)}px from the ${side} edge`;
    findings.push({
      rule: "cut_off_at_rest", severity: "warn", itemId: item.id, ...spanOf(model, run), bbox: roundBox(worst.box),
      measured, required: `inside the ${Math.round(worst.margin)}px margin, or clearly bleeding off`,
      message: `${ctx.name(item)} sits ${measured} for ${sec(seconds(model, run))}s${all} while it is still: it looks cut off or cramped against the frame.`,
      fix: clippedFix(model, item, fitInside(rest, safe, item.id)),
    });
  }
  return findings;
}

// ---------------------------------------------------------------- held_static

const STILL_SECONDS = 1.5;
const END_HOLD = 3;
const END_FROZEN = 4.5;
const END_DEAD = 5;
const END_KEEP = 2.5;
const SOUND_STEP = 0.1;
const END_PUSH_MIN = 1.04;
const END_PUSH_MAX = 1.15;
const HOLD_EASING = [0.37, 0, 0.63, 1];
const PICTURE_MOTIONS = ["slow-push", "drift"];
const TEXT_MOTIONS = ["type-kinetic", "drift"];

// Total eased edge travel (frame pixels) needed over `duration` to clear the held_static speed bar
// by 1.2 s from each end, with 10% margin.
function easedHoldTravel(model, box, duration) {
  const diagonal = Math.hypot(model.width, model.height);
  const ends = (Math.PI / 2) * Math.sin(Math.min(Math.PI / 2, (1.2 * Math.PI) / Math.max(1.2, duration)));
  return (1.1 / ends) * (frameShare(model, box) >= 0.3 ? 0.004 : 0.01) * diagonal * duration;
}

// Whether any sound plays from `from` to `to` (audio or video layer of the scene at audible
// volume) and whether it changes there (starts, stops, volume moves, or a song reaches its end).
// Without the raw scene: falls back to model.audio with no change.
function soundIn(model, ctx, from, to) {
  const scene = sceneOf(model, ctx);
  if (!scene) return { heard: Boolean(model.audio), changes: false };
  let heard = false;
  let changes = false;
  for (const layer of scene.layers ?? []) {
    if (!["audio", "video"].includes(layer.type) || layer.enabled === false || !layer.src) continue;
    const range = mediaPlaybackRange(layer, scene.duration);
    if (!range || range.end <= from + 0.05 || range.start >= to - 0.05) continue;
    let low = 1;
    let high = 0;
    for (let time = Math.max(from, range.start); time < Math.min(to, range.end); time += SOUND_STEP) {
      const volume = volumeAt(layer, time);
      low = Math.min(low, volume);
      high = Math.max(high, volume);
    }
    if (high < 0.08) continue;
    heard = true;
    const source = Number(layer.mediaSourceDuration);
    const ending = layer.type === "audio" && !range.remapped && Number.isFinite(source) && range.offset + range.duration >= source - 0.5;
    if (range.start > from + 0.25 || range.end < to - 0.25 || high - low >= 0.2 || ending) changes = true;
  }
  return { heard, changes };
}

const changeHint = (keep) => ({ kind: "hint", text: `End the scene at ${keep}s (lengthen earlier shots to keep the running time), bring one more element in after ${keep}s (the link or call to action), or end the song under the card.` });

// An end card where only a slow push or drift moves (under the 1% bar a large picture is let off
// with) for over END_FROZEN s, the sound not changing: it reads as frozen all the same (a 3% push
// over the last 6 s judged a frozen card). A bigger push would look wrong on a card, so the fix
// is a change: end sooner, bring one more element in partway, or let the song end there.
function creepingEnd(model, ctx) {
  const last = runs(model.times.length, (index) => !motionAt(model, index, { creep: false }) && !inRest(model, model.times[index])).at(-1);
  if (!last || last.to !== model.times.length - 1) return null;
  const from = model.times[last.from];
  const length = model.duration - from;
  if (length <= END_FROZEN || from < 2) return null;
  // The song fading out over the last 2 s does not carry the seconds before it.
  const sound = soundIn(model, ctx, from, Math.max(from + 1, model.duration - 2));
  if (sound.changes) return null;
  const keep = sec(from + END_KEEP);
  return {
    rule: "held_static", severity: "error", ...spanOf(model, last),
    measured: `only a slow creep moves from ${sec(from)}s to the end (${sec(length)}s)`, required: `an end card changes within ${END_FROZEN}s`,
    message: `From ${sec(from)}s to the end (${sec(length)}s) only a slow push or drift moves${sound.heard ? " and the sound does not change" : " and nothing is heard"}: it reads as a frozen card.`,
    fix: changeHint(keep),
  };
}

// The end card's push: everything shown on the card grows together about the card's middle (a
// camera pushing in), not a drift of one small layer. Each top layer (a group with its children)
// gets one slow eased scale over the hold, moved outward with the card. The scale is the least that
// makes the card's largest layer pass the held_static bar, at least END_PUSH_MIN; past END_PUSH_MAX
// the card is too small for a push to show, and the fix is the cut. A plain full-frame shape stays.
function cardPush(model, run) {
  const middle = Math.round((run.from + run.to) / 2);
  const start = model.times[run.from];
  const duration = model.duration - start;
  // A cut_out's source that shows stays in: it must grow with its copy, which sits on its pixels.
  const shown = model.items.filter((item) => !inMask(model, item) && item.kind !== "group" && !item.source?.sceneBackground && item.samples.opacity[middle] >= 0.3
    && !coveredAt(model, item, middle) && (["image", "video", "text"].includes(item.kind) || !coversFrame(model, item)));
  if (!shown.length || duration < 1.2) return null;
  const card = unionOf(shown.map((item) => boxAt(item, middle)));
  const [cx, cy] = [(card.x0 + card.x1) / 2, (card.y0 + card.y1) / 2];
  // The average speed the push must give some layer's fastest edge: an edge `reach` from the card's
  // middle travels reach times (scale - 1).
  const needed = Math.min(...shown.map((item) => {
    const box = boxAt(item, middle);
    const reach = Math.max(Math.abs(box.x0 - cx), Math.abs(box.x1 - cx), Math.abs(box.y0 - cy), Math.abs(box.y1 - cy));
    return reach > 0 ? 1 + easedHoldTravel(model, box, duration) / reach : Infinity;
  }));
  if (needed > END_PUSH_MAX) return null;
  const scale = Math.round(Math.max(END_PUSH_MIN, needed) * 1000) / 1000;
  // One push per top layer. A scale animation that spans under 60% of the hold leaves the card to the cut.
  const tops = [...new Set(shown.map((item) => chainOf(model, item).at(-1)))];
  const busy = tops.some((top) => chainOf(model, top).flatMap((entry) => tweensOf(model, entry.id))
    .some((tween) => tween.end > start && tween.keys.some((key) => key.startsWith("scale")) && tween.end - Math.max(tween.start, start) < 0.6 * duration));
  if (busy) return null;
  const changes = tops.map((top) => {
    const box = unionOf(shown.filter((item) => chainOf(model, item).includes(top)).map((item) => boxAt(item, middle)));
    const [dx, dy] = [((box.x0 + box.x1) / 2 - cx) * (scale - 1), ((box.y0 + box.y1) / 2 - cy) * (scale - 1)].map(Math.round);
    return { kind: "motion", technique: "slow-push", card: true, itemId: top.id, start: sec(start), duration: sec(duration), easing: HOLD_EASING, scale, dx, dy };
  });
  const main = shown.reduce((best, item) => (area(boxAt(item, middle)) > area(boxAt(best, middle)) ? item : best));
  return { changes, itemId: main.id, why: `a slow push (scale 1 to ${scale}) on the whole end card at ${sec(start)}s` };
}

// The end card finding: dead silent air is cut; a held card under sound gets a slow push
// (`push` marks a fix check {fix:"auto"} applies to layers the agent just placed too).
function stillEnd(model, ctx, run, sound) {
  const from = model.times[run.from];
  const length = model.duration - from;
  const dead = length > END_DEAD && !sound.heard && from >= 2;
  const frozen = length > END_FROZEN && sound.heard && from >= 2;
  const push = cardPush(model, run);
  const keep = sec(from + END_KEEP);
  const pushText = push ? push.why : "a slow push (scale 1 to 1.06) on the whole card";
  const fix = dead
    ? { kind: "scene", properties: { duration: keep } }
    : frozen ? changeHint(keep) : push ? { kind: "group", changes: push.changes, auto: true, push: true, why: push.why } : { kind: "hint", text: `Add ${pushText}, or end the scene at ${keep}s.` };
  return {
    rule: "held_static", severity: dead || frozen ? "error" : "warn", itemId: push?.itemId, ...spanOf(model, run),
    measured: `the end holds still for ${sec(length)}s${sound.heard ? "" : " with no sound"}`, required: `a still end card at most ${END_HOLD}s${sound.heard ? `, never over ${END_FROZEN}s` : `, never over ${END_DEAD}s silent`}`,
    message: `Nothing moves from ${sec(from)}s to the end (${sec(length)}s)${sound.heard ? " and the sound does not change" : " and nothing is heard"}: the video ${dead ? "dies" : "stalls"} on a frozen card. End the scene at ${keep}s, or add ${pushText}; a song ending under it also carries it.`,
    fix,
  };
}

// A cut_out copy sits on its source's pixels: a hold motion on one of them goes on the clip and
// every copy of it, so the subject never shows twice.
function withCutouts(model, change) {
  const item = itemById(model, change.itemId);
  const root = item?.cutoutOf && itemById(model, item.cutoutOf) ? item.cutoutOf : change.itemId;
  const family = model.items.filter((other) => other.id === root || other.cutoutOf === root);
  return family.length > 1 ? family.map((other) => ({ ...change, itemId: other.id })) : [change];
}

/**
 * The motion for one hold, or null: the largest picture or text shown there moves just fast
 * enough for the eye, a push of 2 to 4% or a drift of at most 4% of the frame diagonal, in a
 * property nothing else animates then. The deck's techniques go first.
 */
function holdMotion(model, run, ctx) {
  const middle = Math.round((run.from + run.to) / 2);
  const candidates = model.items.filter((item) => ["image", "video", "text"].includes(item.kind) && !isHelperLayer(model, item) && !["decor", "background"].includes(item.role)
    && !item.source?.sceneBackground && item.samples.opacity[middle] >= 0.3 && !coveredAt(model, item, middle));
  const main = candidates.reduce((best, item) => (!best || area(boxAt(item, middle)) > area(boxAt(best, middle)) ? item : best), null);
  if (!main) return null;
  const start = model.times[run.from];
  const end = run.to === model.times.length - 1 ? model.duration : model.times[run.to];
  const duration = end - start;
  if (duration < 1.2) return null;
  // A screenshot frozen_screen finds still here gets its stronger push instead (rules/screens.js).
  if (screenSize(ctx, main) && frozenStretches(model, main).some((still) => still.from <= run.to && run.from <= still.to)) return null;
  const box = boxAt(main, middle);
  const diagonal = Math.hypot(model.width, model.height);
  const travel = easedHoldTravel(model, box, duration);
  // Properties another animation of the layer (or a group around it) moves during the hold.
  const busy = new Set(chainOf(model, main).flatMap((entry) => tweensOf(model, entry.id)).filter((tween) => tween.start < end && tween.end > start).flatMap((tween) => tween.keys));
  const free = (...keys) => !keys.some((key) => busy.has(key));
  const deck = new Set((ctx.deck?.cards ?? []).map((card) => card.tag));
  const order = (list) => [...list.filter((tag) => deck.has(tag)), ...list.filter((tag) => !deck.has(tag))];
  const safe = safeRect(model);
  const base = { kind: "motion", itemId: main.id, start: sec(start), duration: sec(duration), easing: HOLD_EASING };
  for (const technique of order(main.kind === "text" ? TEXT_MOTIONS : PICTURE_MOTIONS)) {
    if (technique === "slow-push" && free("scaleX", "scaleY")) {
      const scale = 1 + (2 * travel) / Math.max(box.x1 - box.x0, box.y1 - box.y0);
      if (scale <= 1.04) return { ...base, technique, scale: Math.round(Math.max(1.02, scale) * 1000) / 1000, why: `a slow push on ${ctx.name(main)} at ${sec(start)}s` };
    }
    // Only a text that sizes itself to its line: in a fixed box, wider letters would wrap.
    if (technique === "type-kinetic" && free("letterSpacing") && main.textAlign === "center" && main.textResize === "width-height") {
      const gaps = Math.max(1, String(main.text ?? "").length - 1);
      const spread = (2 * travel) / gaps;
      // Letter spacing is a percentage of the font size (engine/letterSpacing.js): at most 12% more.
      const percentMore = (100 * spread) / ((main.fontSize ?? 48) * (main.samples.scale[middle] || 1));
      if (percentMore <= 12) return { ...base, technique, spacing: Math.round(percentMore * 10) / 10, why: `the letters of ${ctx.name(main)} spread slowly from ${sec(start)}s` };
    }
    if (technique === "drift") {
      const distance = Math.round(Math.min(travel, 0.04 * diagonal));
      // A picture inside a mask or a clipping group would show its edge: it only gets the push.
      if (main.kind !== "text" && main.clipIds?.length) continue;
      const sideways = main.kind !== "text" && free("x");
      if (sideways) return { ...base, technique, dx: -distance, dy: 0, why: `a slow drift of ${ctx.name(main)} at ${sec(start)}s` };
      if (free("y")) {
        // The room above and below: to the safe area's edge, or to the nearest other thing shown.
        const others = model.items.filter((item) => item !== main && !item.isMask && item.kind !== "group" && !item.source?.sceneBackground && item.samples.opacity[middle] >= 0.3
          && !coversFrame(model, item)).map((item) => boxAt(item, middle)).filter((other) => other.x1 > box.x0 && other.x0 < box.x1);
        const above = Math.min(box.y0 - safe.y0, ...others.filter((other) => other.y1 <= box.y0).map((other) => box.y0 - other.y1));
        const below = Math.min(safe.y1 - box.y1, ...others.filter((other) => other.y0 >= box.y1).map((other) => other.y0 - box.y1));
        return { ...base, technique, dx: 0, dy: above >= below ? -distance : distance, why: `a slow drift of ${ctx.name(main)} at ${sec(start)}s` };
      }
    }
  }
  return null;
}

function heldFinding(model, ctx, still) {
  const longest = longestRun(still);
  const middle = Math.round((longest.from + longest.to) / 2);
  const shown = model.items.filter((item) => !isHelperLayer(model, item) && item.kind !== "group" && !item.source?.sceneBackground && item.samples.opacity[middle] >= 0.3 && !coveredAt(model, item, middle));
  const main = shown.reduce((best, item) => (!best || area(boxAt(item, middle)) > area(boxAt(best, middle)) ? item : best), null);
  const holdText = (run) => `${sec(model.times[run.from])}s for ${sec(seconds(model, run))}s${run.to === model.times.length - 1 ? " (to the end)" : ""}`;
  const pixels = Math.round(0.01 * Math.hypot(model.width, model.height));
  const motions = still.slice(0, 8).map((run) => holdMotion(model, run, ctx)).filter(Boolean).flatMap((motion) => withCutouts(model, motion));
  const hint = { kind: "hint", text: `Keep it alive through the hold: a drift of ${main ? ctx.name(main) : "the main layer"} of at least ${pixels} px a second, a slow push on a full-frame picture (scale 1 to 1.06), type that keeps building, particles or a light sweep; or cut the hold shorter.` };
  return [{
    rule: "held_static", severity: "warn", itemId: main?.id, ...spanOf(model, longest),
    measured: `${still.length} ${still.length === 1 ? "hold" : "holds"} with nothing moving (longest ${sec(seconds(model, longest))}s)`, required: `motion at least every ${STILL_SECONDS}s`,
    message: `Nothing moves on screen at ${still.slice(0, 4).map(holdText).join(", ")}${still.length > 4 ? ` and ${still.length - 4} more` : ""}${main ? `; at the longest, ${ctx.name(main)} just sits there` : ""}. A held frame reads as a slide.`,
    fix: motions.length ? { kind: "group", changes: motions, auto: true, why: [...new Set(motions.map((motion) => motion.why))].join("; ") } : hint,
  }];
}

export function heldStatic(model, ctx) {
  if (model.duration < 3) return [];
  const still = runs(model.times.length, (index) => !motionAt(model, index) && !inRest(model, model.times[index])).filter((run) => seconds(model, run) > STILL_SECONDS);
  if (!still.length) { const creep = creepingEnd(model, ctx); return creep ? [creep] : []; }
  const last = still.at(-1);
  const endHold = last.to === model.times.length - 1 && model.duration - model.times[last.from] > END_HOLD ? last : null;
  const endSound = endHold ? soundIn(model, ctx, model.times[endHold.from], model.duration) : null;
  const endCard = endHold && !endSound.changes ? endHold : null;
  const others = endCard ? still.filter((run) => run !== endCard) : still;
  const card = endCard ? stillEnd(model, ctx, endCard, endSound) : null;
  const end = card?.severity === "error" ? card : creepingEnd(model, ctx) ?? card;
  const rest = end && end !== card ? others.filter((run) => model.times[run.to] < end.at) : others;
  return [...(end ? [end] : []), ...(rest.length ? heldFinding(model, ctx, rest) : [])];
}
