// Temporal and continuity footage rules: jump cuts, frozen clips, source cuts, lost tracks, and
// repeated clips. Split out of engine/quality/rules/footage.js, which re-exports all of them.
import { effectiveMediaDuration, mediaFrameState, mediaPlaybackRange, mediaSoundTime } from "../../playback.js";
import { SAME_SHOT } from "../returns.js";
import { sec } from "../analysis.js";
import { constantSpeed, isReversed } from "../../mediaTime.js";
import { LOW_CONFIDENCE, lowRuns } from "../../pin.js";
import { boxAt, directItemOf, itemById, layerOf, sceneOf, visibleBoxAt } from "../checkView.js";
import { coveredAt, plateChanges } from "../techniques.js";
import { aloneFrames, lookDifference, SAME_FRAMING, SAME_LIGHT } from "./sourcePixels.js";
import { breakAfter, heardEdges, heardWords } from "./speech.js";
import { farthestCut, layerSpanChanges, layerSpanCuts } from "../../spanCuts.js";
import { damageText, damagedSpans } from "../../clipDamage.js";

// Framing this close (size ratio within maxSize, center shift within maxPlace of diagonal) reads as alike.
function sameFraming(a, b, diagonal, maxSize, maxPlace) {
  const size = (a.x1 - a.x0) / Math.max(1e-6, b.x1 - b.x0);
  const shift = Math.hypot((a.x0 + a.x1 - b.x0 - b.x1) / 2, (a.y0 + a.y1 - b.y0 - b.y1) / 2) / diagonal;
  return size <= maxSize && size >= 1 / maxSize && shift <= maxPlace;
}

const shareOfFrame = (model, box) => Math.max(0, Math.min(model.width, box.x1) - Math.max(0, box.x0))
  * Math.max(0, Math.min(model.height, box.y1) - Math.max(0, box.y0)) / (model.width * model.height);

const onScreen = (model, item, index) => item.samples.opacity[index] >= 0.5 && !coveredAt(model, item, index);

// ---------------------------------------------------------------- jump_cut

// How far around a cut a fade, move or blur makes it a transition, not a jump (seconds).
const JUMP_WINDOW = 0.2;
// A shot moving or growing this share of the frame diagonal around the cut is a transition.
const JUMP_MOVE = 0.03;
// Framing this close (size within 10%, centers within 5% of the diagonal) reads as the same shot.
const SAME_SIZE = 1.1;
const SAME_PLACE = 0.05;
// Source times closer than this are one continuous take split in two, not a jump.
const JUMP_MIN = 0.1;

// Whether an item fades, moves or blurs in the samples [from, to] around a cut.
function changesOverCut(model, item, from, to) {
  const diagonal = Math.hypot(model.width, model.height);
  const shown = [];
  for (let index = from; index <= to; index += 1) {
    const opacity = item.samples.opacity[index];
    if (opacity <= 0.05) continue;
    if (opacity < 0.95 || (item.samples.blur[index] ?? 0) > 2) return true;
    shown.push(boxAt(item, index));
  }
  if (shown.length < 2) return false;
  const [a, b] = [shown[0], shown.at(-1)];
  const moved = Math.hypot((a.x0 + a.x1 - b.x0 - b.x1) / 2, (a.y0 + a.y1 - b.y0 - b.y1) / 2);
  const grown = Math.abs((a.x1 - a.x0) - (b.x1 - b.x0));
  return Math.max(moved, grown) > JUMP_MOVE * diagonal;
}

/**
 * jump_cut: back-to-back full-frame shots from one file, a little later in it, framed alike, with
 * no transition. With rendered frames (ctx.renderFrames), the two shots' own pictures must also
 * look alike (framing and light, on small thumbnails): a walk that changes place and light between
 * the shots reads as a new shot, not a jump.
 */
export function jumpCut(model, ctx) {
  const found = jumpCandidates(model, ctx);
  if (!ctx.renderFrames || !found.length) return found.map(({ _before, _at, ...finding }) => finding);
  return (async () => {
    // Each clip drawn alone once, at all the times its cuts need (one render a clip, not one a frame).
    const wanted = new Map();
    for (const { _before, _at, itemIds } of found) {
      const [from, to] = itemIds.map((id) => itemById(model, id));
      wanted.set(from, [...(wanted.get(from) ?? []), _before]);
      wanted.set(to, [...(wanted.get(to) ?? []), _at]);
    }
    const frames = new Map();
    for (const [item, times] of wanted) {
      const rendered = await aloneFrames(model, ctx, item, times);
      times.forEach((time, index) => frames.set(`${item.id}@${time}`, rendered[index]));
    }
    const kept = [];
    for (const { _before, _at, ...finding } of found) {
      const [from, to] = finding.itemIds.map((id) => itemById(model, id));
      const a = frames.get(`${from.id}@${_before}`);
      const b = frames.get(`${to.id}@${_at}`);
      const look = a && b ? lookDifference(a, b) : null;
      if (look && (look.framing > SAME_FRAMING || look.light > SAME_LIGHT)) continue;
      if (look) finding.measured += `; the two pictures differ ${Math.round(look.framing * 100)}% in framing and ${Math.round(look.light * 100)}% in light (alike: ${SAME_FRAMING * 100}% or less)`;
      kept.push(finding);
    }
    return kept;
  })();
}

function jumpCandidates(model, ctx) {
  const scene = sceneOf(model, ctx);
  if (!scene) return [];
  const findings = [];
  const diagonal = Math.hypot(model.width, model.height);
  const reach = Math.max(1, Math.round(JUMP_WINDOW * model.fps));
  // The shot changes the checker already finds: the top full-frame picture changing.
  for (const change of plateChanges(model)) {
    const from = itemById(model, change.from), to = itemById(model, change.to);
    if (from?.kind !== "video" || to?.kind !== "video" || !from.src || from.src !== to.src) continue;
    const before = Math.max(0, change.index - 1), at = change.index;
    // Black or a smaller picture between them (a phone screen on black) is a cutaway, not a jump.
    if (from.samples.opacity[before] < 0.9) continue;
    const fromLayer = layerOf(model, ctx, from);
    const toLayer = layerOf(model, ctx, to);
    if (!fromLayer || !toLayer) continue;
    // The skip in the file: how much later the second shot is than the first would have played on to.
    const gap = mediaFrameState(toLayer, model.times[at]).sourceTime - mediaFrameState(fromLayer, model.times[before]).sourceTime - (model.times[at] - model.times[before]);
    if (!(gap >= JUMP_MIN)) continue;
    const window = [Math.max(0, at - reach), Math.min(model.times.length - 1, at + reach)];
    if (changesOverCut(model, from, ...window) || changesOverCut(model, to, ...window)) continue;
    if (!sameFraming(boxAt(from, before), boxAt(to, at), diagonal, SAME_SIZE, SAME_PLACE)) continue;
    const time = model.times[at];
    findings.push({
      rule: "jump_cut", severity: "warn", itemId: to.id, itemIds: [from.id, to.id], at: sec(time), _before: model.times[before], _at: time,
      message: `${ctx.name(from)} cuts to ${ctx.name(to)} at ${sec(time)} s: the same file ${sec(gap)} s later, framed alike, reads as a jump cut.`,
      measured: `one file, ${sec(gap)} s on in it, both full frame and framed alike, no fade, move or blur over the cut`,
      required: "a different shot between them, a dissolve, or a clearly different moment or framing",
      fix: { kind: "hint", text: "Put a different shot between them (a cutaway: another file, the phone screen, a detail), or join them with a short dissolve (about 0.3 s, both shots overlapping), or pick moments where the place clearly changes (or punch in 15% or more on the second)." },
    });
  }
  return findings;
}

// ---------------------------------------------------------------- frozen_footage

// A picture held this long reads as a freeze (a stopped clip, not a beat).
const FREEZE_MIN = 0.3;
// Over this window the file must move on at least this share of the time that passed.
const FREEZE_WINDOW = 0.25;
const FREEZE_SPEED = 0.2;
// Footage this big on screen is what the eye watches.
const FREEZE_AREA = 0.3;
// A still in the clip's own place: size within 10%, center within 5% of the diagonal.
const STILL_SIZE = 1.1;
const STILL_PLACE = 0.05;

const watched = (model, item, index) => onScreen(model, item, index) && shareOfFrame(model, boxAt(item, index)) >= FREEZE_AREA;

/** When `item` came on screen (scene seconds) in the stretch that holds sample `index`: its cut-in. */
export function cutInOf(model, item, index) {
  let at = index;
  while (at > 0 && onScreen(model, item, at - 1)) at -= 1;
  return model.times[at];
}

// The runs of samples [from, to] where `test(index)` holds for FREEZE_MIN or longer.
function longRuns(model, test) {
  const found = [];
  let start = -1;
  for (let index = 0; index <= model.times.length; index += 1) {
    if (index < model.times.length && test(index)) { if (start < 0) start = index; continue; }
    if (start >= 0 && model.times[index - 1] - model.times[start] + 1 / model.fps >= FREEZE_MIN) found.push([start, index - 1]);
    start = -1;
  }
  return found;
}

// A freeze that starts this close to a sound hit or the start of a spoken line is placed on it.
export const CUE_WINDOW = 0.2;
// A sound this short is a hit (a shutter, a whoosh), not a song or a voiceover.
const HIT_SECONDS = 3;

/**
 * What a freeze starting at `time` (scene seconds) is placed on: "a sound hit" (a short sound
 * layer starting there), "a spoken line" (a heard line's first word), or null (an accident).
 */
export function freezeCue(ctx, scene, time) {
  for (const layer of scene?.layers ?? []) {
    if (layer.type !== "audio" || !layer.src || layer.enabled === false) continue;
    const range = mediaPlaybackRange(layer, scene.duration);
    if (range && range.end - range.start <= HIT_SECONDS && Math.abs(range.start - time) <= CUE_WINDOW) return "a sound hit";
  }
  for (const voice of heardEdges(ctx)) {
    if (!voice.words?.length) continue;
    const words = heardWords(voice);
    if (words.some((word, index) => (index === 0 || breakAfter(words[index - 1], word)) && Math.abs(word.start - time) <= CUE_WINDOW)) return "a spoken line";
  }
  return null;
}

// `onCut`: the freeze starts at the shot's own cut-in (a clip held before its play range, a still
// where the clip starts). Cuts sit on hits and words, so a cue there proves nothing: it blocks.
function frozenFinding(ctx, item, from, to, model, how, other = null, onCut = false) {
  const start = model.times[from], end = model.times[to] + 1 / model.fps;
  const cue = onCut ? null : freezeCue(ctx, sceneOf(model, ctx), start);
  return {
    rule: "frozen_footage", severity: cue ? "warn" : "error", itemId: item.id, itemIds: other ? [other.id, item.id] : [item.id], at: sec(start),
    message: `${ctx.name(item)} shows a frozen picture from ${sec(start)} to ${sec(end)} s (${how})${cue ? `, placed on ${cue}: a designed freeze warns, an accidental stall blocks` : ""}.`,
    measured: `${how}, ${sec(end - start)} s`,
    required: `footage on screen keeps moving (a held picture under ${FREEZE_MIN} s), or waive_check a deliberate freeze frame`,
    fix: { kind: "hint", text: "Let the clip play through: remove the stop or the still, start it earlier in its file (mediaOffset) or slow it a little (mediaSpeed 0.85 to 1) so its footage lasts to the cut, end the shot sooner, or cut away to another shot." },
  };
}

/**
 * True when a freeze of `layerId` from `from` to `to` (seconds) is a planned freeze frame: it sits
 * inside a move tagged freeze-frame (freeze-shutter) that froze this layer.
 */
export function plannedFreeze(scene, layerId, from, to) {
  const layer = scene?.layers?.find((entry) => entry.id === layerId);
  if (!layer) return false;
  return (scene.moves ?? []).some((record) => (record.tags ?? []).includes("freeze-frame")
    && (layer.animations ?? []).some((animation) => String(animation.id ?? "").startsWith(`${record.id}.`))
    && from >= record.start - FREEZE_WINDOW - 0.05 && to <= record.end + 0.05);
}

// A drawn hold (a held drawing of drawn footage) kept by the agent's own waiver lasts under this
// long on screen (2 s is a guess: a study's held drawings ran about 0.4 to 1.5 s). A longer
// still stays the person's call. backend/agent/checks.mjs reads it.
export const DRAWN_HOLD_SECONDS = 2;
// Slack for file times that are rounded to a frame (seconds).
const POSE_SLACK = 1 / 60;

/**
 * The file's still pose (holds.stills, file seconds) that holds every file time from `from` to
 * `to`: the stop shows a drawing the file itself holds there. null when none does, and for live
 * footage (a usual hold of 1 frame): a still stretch of a live clip stays a stop, as before.
 */
export function nativeStill(holds, from, to) {
  if (!(holds?.frames >= 2)) return null;
  const [low, high] = from <= to ? [from, to] : [to, from];
  return (holds?.stills ?? []).find((still) => still.start <= low + POSE_SLACK && high < still.end + POSE_SLACK) ?? null;
}

/** frozen_footage: a clip on screen whose picture stops (a speed of 0, a held first or last frame, or a still of it). */
export function frozenFootage(model, ctx) {
  const scene = sceneOf(model, ctx);
  if (!scene) return [];
  const findings = [];
  const back = Math.max(1, Math.round(FREEZE_WINDOW * model.fps));
  for (const item of model.items) {
    const layer = item.kind === "video" ? layerOf(model, ctx, item) : null;
    if (!layer) continue;
    const sourceAt = (index) => mediaFrameState(layer, model.times[index]).sourceTime;
    const stopped = (index) => {
      const before = Math.max(0, index - back);
      const passed = model.times[index] - model.times[before];
      return passed > 0 && Math.abs(sourceAt(index) - sourceAt(before)) < FREEZE_SPEED * passed;
    };
    for (const [from, to] of longRuns(model, (index) => watched(model, item, index) && stopped(index))) {
      // A freeze-shutter's held frame is the point of the move, not a stall.
      if (plannedFreeze(scene, layer.id, model.times[Math.max(0, from - back)], model.times[to])) continue;
      const start = Math.max(0, from - back);
      const onCut = model.times[start] - cutInOf(model, item, from) <= CUE_WINDOW;
      // mediaFreeze "last" (or "both") keeps the last frame from where Play ends to the scene's end,
      // under the shots after it (study b/result.md 5): the ready fix hides the clip where Play ends.
      const playEnd = (layer.mediaStart ?? 0) + effectiveMediaDuration(layer);
      const heldAfter = Number.isFinite(playEnd) && !mediaFrameState(layer, model.times[from]).playing && model.times[from] >= playEnd - 1e-6;
      // The file's own still pose (a drawing it holds, measured on import: holdPattern) under the
      // whole stop: a fact of the material, waivable as a drawn hold. Past the pose, the edit froze it.
      const pose = heldAfter ? null : nativeStill(ctx.mediaHolds?.[layer.src], sourceAt(start), sourceAt(to));
      const finding = frozenFinding(ctx, item, start, to, model, heldAfter ? `the clip's last frame, held after its Play ends at ${sec(playEnd)} s (mediaFreeze ${layer.mediaFreeze ?? "both"} holds it to the scene's end)`
        : pose ? `the file's own held drawing: a still pose of ${sec(pose.end - pose.start)} s in the file (${sec(pose.start)}-${sec(pose.end)} s), stretched by mediaSpeed ${sec(constantSpeed(layer))}` : "the clip stops: no new frames from its file", null, onCut);
      if (heldAfter) finding.fix = { kind: "retime", itemId: item.id, end: sec(playEnd) };
      if (pose) {
        finding.native = { start: pose.start, end: pose.end };
        finding.until = sec(model.times[to] + 1 / model.fps);
        finding.required = `${finding.required}; a drawn hold of the file's own pose under ${DRAWN_HOLD_SECONDS} s on screen is yours to keep: waive_check with a reason naming the drawn hold, on this layer`;
      }
      findings.push(finding);
    }
  }
  // A still in a clip's own place where the clip ends or starts: a freeze frame made of a picture.
  const diagonal = Math.hypot(model.width, model.height);
  for (const change of plateChanges(model)) {
    const from = itemById(model, change.from), to = itemById(model, change.to);
    const pair = from?.kind === "video" && to?.kind === "image" ? [from, to] : from?.kind === "image" && to?.kind === "video" ? [to, from] : null;
    if (!pair) continue;
    const [clip, still] = pair;
    const near = still === to ? change.index : Math.max(0, change.index - 1), far = still === to ? Math.max(0, change.index - 1) : change.index;
    if (!sameFraming(boxAt(clip, far), boxAt(still, near), diagonal, STILL_SIZE, STILL_PLACE)) continue;
    const run = longRuns(model, (index) => watched(model, still, index)).find(([start, end]) => start <= near && near <= end);
    if (run) findings.push(frozenFinding(ctx, still, run[0], run[1], model, `a still in the place of ${ctx.name(clip)}, right where it ${still === to ? "ends" : "starts"}`, clip, still === from));
  }
  return findings;
}

// ---------------------------------------------------------------- source_cut

/**
 * source_cut (a fact, info): a video layer whose shown span of its file holds a cut of that file
 * (the saved shots, ctx.mediaShots), or the edge frames of a shot (a whip, flash frame, black frame
 * or one-frame card the shot finder marks, shot.edge): frames of another picture show. Any layer,
 * on the board or not, at any speed or reversed (spanCuts.js maps the cut through the clip's time).
 * One finding per layer: the cut's scene second, its file second, how many frames show past it,
 * and the trim (mediaOffset, mediaStart, mediaDuration) that keeps the longer side. A cut and the
 * edge frames beside it are one crossing (farthestCut). The frames are counted on the checked
 * frames where the layer is on screen, so a first or last frame held by mediaFreeze from past the
 * cut counts for as long as it is held.
 */
export function sourceCut(model, ctx) {
  const scene = sceneOf(model, ctx);
  if (!scene || !ctx.mediaShots) return [];
  const findings = [];
  for (const layer of scene.layers ?? []) {
    if (layer.type !== "video" || layer.visible === false || !layer.src) continue;
    const cuts = layerSpanCuts(layer, ctx.mediaShots[layer.src], scene.duration);
    const changes = cuts.length ? null : layerSpanChanges(layer, ctx.mediaShots[layer.src], scene.duration);
    if (!cuts.length && !changes) continue;
    const item = directItemOf(model, layer.id);
    const name = item ? ctx.name(item) : layer.name ?? layer.id;
    if (changes) { findings.push(changesFinding(name, layer, item, changes)); continue; }
    const cut = farthestCut(cuts);
    const crossed = cuts.filter((each) => each === cut || (each.side === cut.side && (cut.side === "start" ? each.file < cut.file : each.file > cut.file)));
    // The checked frames that show the file on the leak side of the cut, held frames included.
    const past = (source) => (cut.side === "start" ? source < cut.file - 1e-3 : source >= cut.file - 1e-3);
    let shown = 0, held = 0;
    if (item) {
      model.times.forEach((time, index) => {
        if (!onScreen(model, item, index)) return;
        const state = mediaFrameState(layer, time);
        if (!state.visible || !past(state.sourceTime)) return;
        shown += 1;
        if (!state.playing) held += 1;
      });
    }
    const frames = shown || Math.max(1, Math.round(cut.leak * model.fps));
    const heldText = held ? ` (${held} of them a frame mediaFreeze holds)` : "";
    const what = cut.edge ? `${cut.edge} edge frame${cut.edge === 1 ? "" : "s"} of its shot (a whip, flash, black or card frame)` : "a cut of its file";
    const trim = cut.fields ? Object.entries(cut.fields).map(([key, value]) => `${key}:${value}`).join(", ") : null;
    const more = cuts.length - crossed.length;
    // The leak is before the cut in the scene when it is the file's start side of a forward clip.
    const leakFirst = (cut.side === "start") !== isReversed(layer);
    findings.push({
      rule: "source_cut", severity: "info", ...(item ? { itemId: item.id } : {}), at: sec(cut.at),
      message: `${name} plays across ${what} at ${sec(cut.at)} s (file ${sec(cut.file)} s): ${frames} frame${frames === 1 ? "" : "s"} of the other picture show${heldText}${crossed.length > 1 ? `, past ${crossed.length} cuts` : ""}${more > 0 ? `; ${more} more in its span` : ""}.`,
      measured: `file ${sec(cut.file)} s lands at ${sec(cut.at)} s; ${sec(cut.early)} s before it and ${sec(cut.late)} s after it in the scene; ${frames} frames at ${model.fps} fps on the short side`,
      required: "a shown span inside one shot of its file, unless the source cut is meant",
      fix: trim
        ? { kind: "layer", layerId: layer.id, properties: cut.fields, auto: false, why: `${trim} keeps the longer side of file ${sec(cut.file)} s` }
        : { kind: "hint", text: `Move ${name}'s mediaOffset so file ${sec(cut.file)} s is not in its shown span (look {mode:"source", layer:${name}} shows the cut), or ${leakFirst ? "show" : "hide"} it from ${sec(cut.at)} s (add_animation preset "${leakFirst ? "show" : "hide"}").` },
    });
  }
  return findings;
}

// source_cut for picture changes inside one saved shot (layerSpanChanges): a montage run is named
// once with its count; the fix shows the same length from the nearest clean stretch of the shot.
function changesFinding(name, layer, item, { runs, move }) {
  const total = runs.reduce((sum, run) => sum + run.count, 0);
  const runText = (run) => (run.count === 1
    ? `file ${sec(run.from)} s (scene ${sec(run.at)} s)`
    : `a run of ${run.count} changes file ${sec(run.from)}-${sec(run.to)} s (scene ${sec(run.at)}-${sec(run.until)} s)`);
  const keeps = move.fields.mediaStart === undefined ? "keeps its start and length" : "trims to it";
  const fields = Object.entries(move.fields).map(([key, value]) => `${key}:${value}`).join(", ");
  return {
    rule: "source_cut", severity: "info", ...(item ? { itemId: item.id } : {}), at: sec(runs[0].at),
    message: `${name} shows ${total} picture change${total === 1 ? "" : "s"} of its file inside one saved shot (a montage or short cutaway cut into the source): ${runs.slice(0, 3).map(runText).join("; ")}${runs.length > 3 ? `; ${runs.length - 3} more` : ""}.`,
    measured: `${total} frames unlike the frame before by twice the shot's usual frame step or more (shot.changes), in ${runs.length} run${runs.length === 1 ? "" : "s"}; clean stretch file ${sec(move.from)}-${sec(move.to)} s`,
    required: "a shown span inside one picture of its file, unless the changes are meant",
    fix: { kind: "layer", layerId: layer.id, properties: move.fields, auto: false, why: `${fields} ${keeps} on file ${sec(move.from)}-${sec(move.to)} s, a stretch with no picture change` },
  };
}

// ---------------------------------------------------------------- track_lost

/**
 * track_lost: a pinned layer (pin.js) follows a track whose confidence stays under 0.5 for more
 * than 0.3 s; the layer holds its last good place there, so it may sit off the object.
 */
export function trackLost(model, ctx) {
  const scene = sceneOf(model, ctx);
  if (!scene) return [];
  const findings = [];
  for (const layer of scene.layers ?? []) {
    if (!layer.pin) continue;
    const runs = lowRuns(layer.pin.path, 0.3);
    if (!runs.length) continue;
    const item = directItemOf(model, layer.id);
    const where = runs.map((run) => `${sec(run.start)}-${sec(run.end)} s`).join(", ");
    findings.push({
      rule: "track_lost", severity: "warn", itemId: item?.id ?? layer.id, at: sec(runs[0].start),
      message: `${layer.name} follows track "${layer.pin.track}", which is unsure at ${where}: the layer holds its last good place there and may sit off the object.`,
      measured: `track confidence under ${LOW_CONFIDENCE} at ${where}`,
      required: `confidence ${LOW_CONFIDENCE} or more, or no stretch under it longer than 0.3 s`,
      fix: { kind: "hint", text: `Track again from a clearer moment (track {at}) or a box on more texture, hide ${layer.name} there, or waive_check if holding still is fine.` },
    });
  }
  return findings;
}

// ---------------------------------------------------------------- clip_reuse
// The same moment of a file on screen again and again reads as a short reel stretched: three first
// passes in a row cut back to the same red dancer clip about six times. Different moments of one
// long file are different shots (35 shots from 4 episodes must return to each file about 9 times),
// so a file's share of the video alone never fires; only the same file time shown again does
// (shots whose file ranges overlap by half of the shorter one, or start within SAME_SHOT of each
// other). A moment returning twice or three times is a motif; four times, or a third of the video
// spent on repeats, is a loop. A file over REUSE_DOMINANT of the video while another imported file
// is never played is also a warning (the unused file is the fix). Only once the video shows 4 or
// more files full frame (with fewer there is no other clip to cut to), except for that last case.
const REUSE_USES = 4;
const REUSE_REPEAT_SHARE = 0.35;
const REUSE_DOMINANT = 0.6;
const REUSE_FILES = 4;
const REUSE_SECONDS = 15;
// A gap this short (a flash frame, a glimpse) does not split one shot into two.
const REUSE_GAP = 0.25;

// The file seconds a shot plays, as [lo, hi]; null when the layer is not found or is not a clip.
function shotRange(layer, from, to) {
  if (!layer || layer.type !== "video") return null;
  const a = mediaSoundTime(layer, from), b = mediaSoundTime(layer, to);
  return [Math.min(a, b), Math.max(a, b)];
}

// True when two file ranges show the same moment.
function sameMoment(one, two) {
  const overlap = Math.min(one[1], two[1]) - Math.max(one[0], two[0]);
  return overlap >= 0.5 * Math.min(one[1] - one[0], two[1] - two[0]) || Math.abs(one[0] - two[0]) <= SAME_SHOT;
}

export function clipReuse(model, ctx) {
  const scene = sceneOf(model, ctx);
  if (model.duration < REUSE_SECONDS || !scene) return [];
  const videos = model.items.filter((item) => item.kind === "video" && item.src && !item.isMask);
  // The video that fills the frame at each sample: the topmost playing one covering 90% of it.
  const shown = model.times.map((_, index) => {
    let best = null;
    for (const item of videos) {
      if (!onScreen(model, item, index)) continue;
      if (shareOfFrame(model, visibleBoxAt(model, item, index)) < 0.9) continue;
      if (!best || item.z > best.z) best = item;
    }
    return best;
  });
  // Each file's shots: a run of samples of one layer; the file time it plays comes from its layer.
  const files = new Map();
  const gap = Math.round(REUSE_GAP * model.fps);
  const step = 1 / model.fps;
  for (let index = 0; index < shown.length; index += 1) {
    const item = shown[index];
    if (!item) continue;
    const entry = files.get(item.src) ?? { samples: 0, shots: [] };
    entry.samples += 1;
    const last = entry.shots.at(-1);
    if (last && last.item === item && index - last.last <= gap + 1) { last.last = index; last.samples += 1; }
    else entry.shots.push({ item, first: index, last: index, samples: 1 });
    files.set(item.src, entry);
  }
  const nameOf = (src) => ctx.mediaNames?.[src] ?? src.split("/").pop();
  const unused = (ctx.idleMedia ?? []).filter((name) => typeof name === "string");
  const findings = [];
  for (const [src, entry] of files) {
    const share = entry.samples / shown.length;
    // Group the shots by moment: a shot joins the first group it shows the same moment as.
    const groups = [];
    for (const shot of entry.shots) {
      const layer = layerOf(model, ctx, shot.item);
      shot.range = shotRange(layer, model.times[shot.first], model.times[shot.last] + step);
      if (!shot.range) continue;
      const group = groups.find((other) => other.some((member) => sameMoment(member.range, shot.range)));
      if (group) group.push(shot); else groups.push([shot]);
    }
    const again = groups.filter((group) => group.length > 1);
    const most = again.reduce((top, group) => (group.length > (top?.length ?? 0) ? group : top), null);
    const repeated = again.reduce((sum, group) => sum + group.slice(1).reduce((total, shot) => total + shot.samples, 0), 0) / shown.length;
    const layers = [...new Set(videos.filter((item) => item.src === src).map((item) => item.name))];
    const name = `${nameOf(src)} (${layers.slice(0, 3).join(", ")})`;
    if (files.size >= REUSE_FILES && most && (most.length >= REUSE_USES || repeated > REUSE_REPEAT_SHARE)) {
      const at = most.map((shot) => sec(model.times[shot.first]));
      findings.push({
        rule: "clip_reuse", severity: "warn", itemId: most[0].item.id, at: at[0], media: src,
        measured: `${name} shows the same moment of the file (${sec(most[0].range[0])}-${sec(most[0].range[1])} s) ${most.length} times (${at.slice(0, 6).map((time) => `${time}s`).join(", ")}); repeats are ${Math.round(repeated * 100)}% of the video`,
        required: `the same moment under ${REUSE_USES} times and repeats at most ${Math.round(REUSE_REPEAT_SHARE * 100)}% of the video`,
        message: `${ctx.sceneName} shows the same moment of ${name} ${most.length} times: ${Math.round(repeated * 100)}% of the video is repeats.`,
        fix: { kind: "hint", text: "Keep its strongest return or two; cut the others to other moments of the file or to other clips (look source shows them all)." },
      });
    } else if (share > REUSE_DOMINANT && unused.length) {
      findings.push({
        rule: "clip_reuse", severity: "warn", itemId: entry.shots[0].item.id, at: sec(model.times[entry.shots[0].first]), media: src,
        measured: `${name} is ${Math.round(share * 100)}% of the video; imported and never played: ${unused.slice(0, 4).join(", ")}${unused.length > 4 ? ` (${unused.length - 4} more)` : ""}`,
        required: `no file over ${Math.round(REUSE_DOMINANT * 100)}% of the video while an imported file sits unused`,
        message: `${ctx.sceneName} takes ${Math.round(share * 100)}% of its picture from ${name} while ${unused.slice(0, 3).join(", ")} ${unused.length === 1 ? "is" : "are"} imported and never played.`,
        fix: { kind: "hint", text: `Cut some of its shots to ${unused[0]} (look source shows it).` },
      });
    }
  }
  return findings;
}

// ---------------------------------------------------------------- damaged_clip

/**
 * damaged_clip: a clip on screen never shows a part of its file whose picture is damaged
 * (ctx.mediaDamage {src: damage}, measured when the file was imported: engine/clipDamage.js).
 * One finding a layer: the first stretch of the scene that shows a damaged part.
 */
export function damagedClip(model, ctx) {
  if (!ctx.mediaDamage) return [];
  const findings = [];
  for (const item of model.items) {
    const layer = item.kind === "video" ? layerOf(model, ctx, item) : null;
    const damage = layer ? ctx.mediaDamage[layer.src] : null;
    const spans = damagedSpans(damage);
    if (!spans.length) continue;
    const sourceAt = (index) => mediaFrameState(layer, model.times[index]).sourceTime;
    const shown = (index) => onScreen(model, item, index) && spans.some((span) => sourceAt(index) >= span.start && sourceAt(index) < span.end);
    const from = model.times.findIndex((_, index) => shown(index));
    if (from < 0) continue;
    let to = from;
    while (to + 1 < model.times.length && shown(to + 1)) to += 1;
    const start = model.times[from], end = Math.min(model.duration, model.times[to] + 1 / model.fps);
    findings.push({
      rule: "damaged_clip", severity: "warn", itemId: item.id, at: sec(start), until: sec(end),
      message: `${ctx.name(item)} shows a damaged part of its file from ${sec(start)} to ${sec(end)} s (file ${sec(sourceAt(from))}-${sec(sourceAt(to))} s): the file has ${damageText(damage)}.`,
      measured: `file ${sec(sourceAt(from))}-${sec(sourceAt(to))} s on screen`,
      required: "a clip plays only the clean parts of its file",
      fix: { kind: "hint", text: "Look at those file seconds (look {mode:\"source\", layer}). Play a clean part instead (mediaOffset, mediaDuration), or ask the person for a clean copy of the file and replace it (replace_media)." },
    });
  }
  return findings;
}
