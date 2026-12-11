// Footage rules: a picture drawn bigger than its file, and footage cropped with no subject. They
// came from a trailer whose phone recording was zoomed to 3x and went soft, and whose background
// walk was drawn past the frame so the person's head was cut off.
//   soft_upscale     an image or video drawn at more than 1.3 output pixels per file pixel
//                    (warning; over 2, a gate)
//   crop_no_subject  footage drawn past the frame (over 8% of the file cut off on a side) with no
//                    subject marked (warning); with one marked, the subject cut off (gate). A face
//                    the detector found whole in the file and the crop cuts, nothing marked, is a
//                    gate; a found face cut while the mark misses it warns (a 9:16 crop of 16:9
//                    footage cut 12 whole faces with a 20% box marked by hand beside them). Where
//                    no face was found, the largest saliency box is what kino sees: a crop keeping
//                    under 85% of it is a gate, unless a mark stands for it (a part mark, or one
//                    holding 85% of it; a mouth marked inside a face does not). On drawn faces
//                    saliency found 38 of 55 (precision 0.63), so the words say "what kino sees".
//   narrow_window    footage filling the frame through a window under 40% of its file's width
//                    where no face and no saliency box was found (warning: kino has nothing to
//                    tell an eye strip from a cut face there)
//   burned_in_mark   a layer whose window still shows a logo or site name burned into the file
//                    (warning; the marks come from the footage finder's scan)
//   jump_cut         back-to-back full-frame shots from one file, a little later in it and framed
//                    alike, with no transition (warning: the trailer cut one walking take every bar)
//   frozen_footage   a clip on screen whose picture stops: slowed to a stop, held before or after
//                    its play range, or a still put where a clip ends or starts (gate: the trailer
//                    froze one shot twice, and a reviewer called both weird). A
//                    freeze placed on a sound hit or a spoken line is a designed beat (a "Stop."
//                    freeze with a shutter): a warning, so only an accidental stall blocks.
//
// The agent service hands in ctx.mediaSizes {src: {width, height} | null} (the file's own size,
// from its library record) and ctx.scene (the raw scene). Without them the rules do not run
// (jump_cut needs only ctx.scene).
import { boxesAt, cropOnSource, insideShare } from "../../sourceView.js";
import { mediaFrameState, mediaPlaybackRange } from "../../playback.js";
import { sec } from "../analysis.js";
import { isReversed } from "../../mediaTime.js";
import { inPicture, positionAt } from "../../recording.js";
import { looksLikeScreenClip } from "../../imageFacts.js";
import { boxAt } from "../model.js";
import { coveredAt } from "../techniques.js";
import { peopleNear } from "./people.js";
import { markHoldsSalient, sampleBoxes, SUBJECT_KEPT } from "../../footage/layout.js";
import { cleanShift, cropPast, markSpan, markWays, subjectLost, subtitleRanges, subtitlesIn, wordSubtitles, MARK_SECONDS, SHIFT_MOST, MARK_SEEN, MARK_ZOOM_MOST } from "../../footage/burned.js";

export {
  jumpCut, cutInOf, CUE_WINDOW, freezeCue, plannedFreeze,
  DRAWN_HOLD_SECONDS, nativeStill, frozenFootage, sourceCut, trackLost, clipReuse,
} from "./footageTiming.js";

// The most file pixels one output pixel may stretch over before the picture looks soft.
export const UPSCALE_MAX = 1.3;
// Past this it is a gate. Between the two it is a warning: 1080p footage reframed to 9:16 at
// 1080x1920 is drawn 1.78x, which is common and only a little soft.
export const UPSCALE_GATE = 2;
// A blur this strong is meant to be soft (a blurred backdrop): neither rule judges it.
export const SOFT_BLUR = 16;
// The most of the file a side may lose before the crop needs a reason (a marked subject).
export const CROP_MAX = 8;
// A marked box counts for file times this close to it.
const BOX_REACH = 0.5;
const SHOWN = 0.3;

const sizeOf = (ctx, item) => {
  const size = item.src ? ctx.mediaSizes?.[item.src] : null;
  return size?.width > 0 && size?.height > 0 ? size : null;
};
const soft = (item, index) => item.blur >= SOFT_BLUR || item.samples.blur[index] >= SOFT_BLUR;
const onFrame = (model, box) => box.x1 > 0 && box.y1 > 0 && box.x0 < model.width && box.y0 < model.height;

// ---------------------------------------------------------------- soft_upscale

// How fast a drawn size may change (share a second) before the eye cannot see its detail: the
// middle of a zoom-through is a blur of motion, while the shot it lands on and holds is seen.
const FAST_ZOOM = 0.6;

function zoomingFast(model, item, index) {
  const before = Math.max(0, index - 1), after = Math.min(model.times.length - 1, index + 1);
  if (before === after) return false;
  const width = (at) => item.samples.x1[at] - item.samples.x0[at];
  if (!(width(before) > 0 && width(after) > 0)) return false;
  return (Math.abs(Math.log(width(after) / width(before))) * model.fps) / (after - before) > FAST_ZOOM;
}

/** The file pixels across the frame's width where a box drawn `magnified` screen pixels per file pixel covers it. */
export function sourceAcross(model, box, magnified) {
  const seen = Math.min(box.x1, model.width) - Math.max(box.x0, 0);
  return Math.round(Math.max(0, seen) / magnified);
}

/**
 * The samples of `item` (a picture or clip whose file is `size`) drawn bigger than `ratio` times its
 * pixels, shown, not blurred meant, on the frame, not in a fast zoom and not covered:
 * [{index, time, magnified, box}] (magnified: screen pixels per file pixel, the file drawn whole in
 * its box).
 */
export function upscaledSamples(model, item, size, ratio = UPSCALE_MAX) {
  const found = [];
  model.times.forEach((time, index) => {
    if (item.samples.opacity[index] < SHOWN || soft(item, index)) return;
    const box = boxAt(item, index);
    // The file is drawn inside its box at its own shape ("contain").
    const magnified = Math.min((box.x1 - box.x0) / size.width, (box.y1 - box.y0) / size.height);
    if (magnified <= ratio || !onFrame(model, box) || zoomingFast(model, item, index) || coveredAt(model, item, index)) return;
    found.push({ index, time, magnified, box });
  });
  return found;
}

/** soft_upscale: a picture or clip drawn bigger than its file's pixels (it looks soft). */
export function softUpscale(model, ctx) {
  if (!ctx.mediaSizes) return [];
  const findings = [];
  // Layers that draw one file at one magnification are one finding that names them all (nine
  // 960x540 elements on a 1920x1080 scene are one fact, not nine).
  const byDrawing = new Map();
  for (const item of model.items) {
    if (item.kind !== "image" && item.kind !== "video") continue;
    const size = sizeOf(ctx, item);
    if (!size) continue;
    let worst = null;
    const samples = upscaledSamples(model, item, size);
    const over = samples.length;
    for (const sample of samples) if (!worst || sample.magnified > worst.magnified) worst = sample;
    // A single sample can be a rounding at a cut; two or more is seen.
    if (!worst || over < Math.min(2, model.times.length)) continue;
    const key = `${item.src} ${sec(worst.magnified)}`;
    if (!byDrawing.has(key)) byDrawing.set(key, []);
    byDrawing.get(key).push({ item, size, worst, over });
  }
  for (const group of byDrawing.values()) {
    const [{ item, size, worst, over }] = group;
    const items = group.map((entry) => entry.item);
    const names = items.length > 1 ? `${items.slice(0, 4).map((entry) => ctx.name(entry)).join(", ")}${items.length > 4 ? ` and ${items.length - 4} more` : ""}` : ctx.name(item);
    const drawn = [Math.round(size.width * worst.magnified), Math.round(size.height * worst.magnified)];
    const keep = Math.floor((UPSCALE_MAX / worst.magnified) * 100);
    findings.push({
      rule: "soft_upscale", severity: worst.magnified > UPSCALE_GATE ? "error" : "warn", itemId: item.id, ...(items.length > 1 ? { itemIds: items.map((entry) => entry.id) } : {}), at: sec(worst.time),
      message: items.length > 1
        ? `${items.length} layers (${names}) draw one ${size.width}x${size.height} file ${sec(worst.magnified)}x bigger than its pixels: they look soft.`
        : `${names} is drawn ${sec(worst.magnified)}x bigger than its ${size.width}x${size.height} file at ${sec(worst.time)} s: it looks soft.`,
      measured: `${sec(worst.magnified)}x at ${sec(worst.time)} s (the file drawn ${drawn[0]}x${drawn[1]} px; ${sourceAcross(model, worst.box, worst.magnified)} of its ${size.width} px across the ${model.width} px frame), over ${UPSCALE_MAX}x for ${sec(over / model.fps)} s${items.length > 1 ? `, on ${items.length} layers` : ""}`,
      required: `at most ${UPSCALE_MAX} output pixels per file pixel`,
      fix: { kind: "hint", text: `Lower ${names}'s scale or zoom where it peaks to ${keep}% of it (${UPSCALE_MAX}x), or import a sharper file (at least ${Math.ceil(drawn[0] / UPSCALE_MAX)}x${Math.ceil(drawn[1] / UPSCALE_MAX)}). A blur of ${SOFT_BLUR} or more is left alone (a backdrop).` },
    });
  }
  return findings;
}

// ---------------------------------------------------------------- crop_no_subject

// The mark ({at, box, part?}) nearest file time `at` (within BOX_REACH), or null.
function markNear(layer, at) {
  // Marks made on another file (before replace_media) are not this file's subject.
  if (layer.subjectBoxes?.src !== layer.src) return null;
  const exact = boxesAt(layer, at);
  if (exact.length) return exact[0];
  let best = null;
  for (const entry of layer.subjectBoxes?.boxes ?? [])
    if (Math.abs(entry.at - at) <= BOX_REACH && (!best || Math.abs(entry.at - at) < Math.abs(best.at - at))) best = entry;
  return best;
}

// The marked box nearest file time `at` (within BOX_REACH), or null.
export function boxNear(layer, at) {
  return markNear(layer, at)?.box ?? null;
}

// A source look reaches a file second this far (seconds), as a measured sample does (footage/layout.js).
export const LOOK_REACH = 0.5;

// The stretch of the file a layer plays, [from, to] in file seconds (as frameShot reads it).
function playedStretch(scene, layer) {
  const range = mediaPlaybackRange(layer, scene.duration);
  const from = mediaFrameState(layer, range?.start ?? 0).sourceTime;
  return [from, Math.max(from, mediaFrameState(layer, range?.end ?? scene.duration).sourceTime)];
}

/**
 * Whether the agent looked at the file stretch [from, to] (file seconds) of `layer`:
 * `sourceLooks` is {layerId: {src, at: [file seconds]}} (look {mode:"source"}); a look counts when
 * it was of this same file and one of its moments lies in the stretch, give or take LOOK_REACH.
 * A look through another layer of the same file counts too (a copy in another scene or shape shows
 * the file the agent already saw). A mark made without that look is a guess from the layer's
 * position, not a seen subject.
 */
export function seenMark(layer, sourceLooks, from, to, shots = null) {
  // A look inside the same shot of the file (no cut between it and the stretch) saw the same
  // picture: a director's mark was refused although a look had shown a nearby second
  //. shots: the file's measured [{start, end}].
  const same = (Array.isArray(shots) ? shots : []).filter((shot) => shot.start <= to + 1e-6 && shot.end >= from - 1e-6);
  // also: files made from the looked-at one with the same picture (isolate_voice on a video).
  return Object.values(sourceLooks ?? {}).some((look) => (look?.src === layer.src || (look?.also ?? []).includes(layer.src))
    && (look.at ?? []).some((at) => (at >= from - LOOK_REACH && at <= to + LOOK_REACH) || same.some((shot) => at >= shot.start - 1e-6 && at <= shot.end + 1e-6)));
}

/**
 * The people samples of a file ({samples}) a layer plays: those in the file stretch [from, to],
 * else the one nearest its middle within half a second plus half the stretch (as frame_shot reads
 * them). Answers the same shape, or the input when it has no samples.
 */
export function playedSamples(found, from, to) {
  const samples = found?.samples;
  if (!Array.isArray(samples) || !samples.length) return found;
  let inside = samples.filter((sample) => Number.isFinite(sample?.t) && sample.t >= from - 1e-6 && sample.t <= to + 1e-6);
  if (!inside.length) {
    const middle = (from + to) / 2;
    const closest = samples.filter((sample) => Number.isFinite(sample?.t)).reduce((best, sample) => (!best || Math.abs(sample.t - middle) < Math.abs(best.t - middle) ? sample : best), null);
    inside = closest && Math.abs(closest.t - middle) <= SALIENT_REACH + (to - from) / 2 ? [closest] : [];
  }
  return { ...found, samples: inside };
}

const hasMarks = (layer) => layer.subjectBoxes?.src === layer.src && (layer.subjectBoxes.boxes?.length ?? 0) > 0;

/**
 * The layer as its marks and source looks are read: a cut_out copy (cutoutOf) plays the same frames
 * as the clip it was cut from, on the same pixels, and keeps that clip's marks (made on the clip's
 * file), so the clip's file stands for it there. Any other layer is itself.
 */
export function markedAs(scene, layer) {
  if (!layer?.cutoutOf || !layer.subjectBoxes || layer.subjectBoxes.src === layer.src) return layer;
  const clip = scene?.layers?.find((entry) => entry.id === layer.cutoutOf);
  return clip?.src && clip.src === layer.subjectBoxes.src ? { ...layer, src: clip.src } : layer;
}

// A face box this close (% of the file) to a file edge reaches that edge.
const FILE_EDGE = 1;
// A found face cut this long (seconds) is seen, not a flicker at a cut.
const FACE_CUT_SECONDS = 0.2;
// A face under this share inside the mark is one the mark misses.
const MARK_MISSES = 0.5;
// A mark with this share inside the face box is on that face (a part of it, as in an eye strip).
const MARK_ON_FACE = 0.9;
const SIDES = ["left", "top", "right", "bottom"];

/**
 * The faces found near file time `at`, as [x, y, w, h] in % of the file. Reads a subjects-v1
 * sample's tagged `subjects` ({box, kind}; a "saliency" box is where the eye goes, never a face)
 * and a people-v1 sample's plain `faces` ([x, y, w, h] fractions).
 */
export function facesAt(found, at) {
  return sampleBoxes(peopleNear(found, at)).filter((entry) => entry.kind === "face").map((entry) => entry.box.map((value) => value * 100));
}

// A sample this close (seconds) to a short shot's middle stands in when none falls in it (as frame_shot reads them).
const SALIENT_REACH = 0.5;

/**
 * What kino sees at file second `second` of a shot with no face found: the largest saliency box
 * (subjects-v1) of the sample nearest it in the stretch [from, to] the layer plays (the samples
 * frame_shot aims at; with none inside, the one nearest the stretch's middle), as [x, y, w, h] in
 * % of the file, or null. A face in any of those samples makes the shot face-led (null), as
 * frame_shot reads it. A box touching three or more file edges is the whole picture, no subject.
 * Saliency is where the eye goes, never a face.
 */
export function salientAt(found, second, from, to) {
  const measured = (found?.samples ?? []).filter((sample) => Number.isFinite(sample?.t));
  let stretch = measured.filter((sample) => sample.t >= from - 1e-6 && sample.t <= to + 1e-6);
  if (!stretch.length) {
    const middle = (from + to) / 2;
    let closest = null;
    for (const entry of measured) if (Math.abs(entry.t - middle) <= SALIENT_REACH + (to - from) / 2 && (!closest || Math.abs(entry.t - middle) < Math.abs(closest.t - middle))) closest = entry;
    stretch = closest ? [closest] : [];
  }
  if (stretch.some((entry) => sampleBoxes(entry).some((box) => box.kind === "face"))) return null;
  const boxes = sampleBoxes(peopleNear({ samples: stretch }, second));
  let largest = null;
  for (const { box, kind } of boxes) {
    const percent = box.map((value) => value * 100);
    if (kind !== "saliency" || !faceKept(percent, [0, 0, 100, 100])) continue;
    if (!largest || percent[2] * percent[3] > largest[2] * largest[3]) largest = percent;
  }
  return largest;
}

/**
 * How much of a face ([x, y, w, h] in %) the crop `bounds` ([x0, y0, x1, y1] in %) keeps, and the
 * side it cuts most: {share, side}. The face box is what the detector saw in the file, so the
 * share is measured against the crop's own bounds: a face the file already cut (touching a file
 * edge) is judged by what the crop keeps of that box. Only a face touching three or more file
 * edges is a filmed strip (an eye or mouth close-up): null, the crop did not make that cut.
 */
export function faceKept(whole, bounds) {
  // A detector box can run past the file's own edge (hair above the top): that part is not in the
  // file, so a crop showing the whole file does not cut it. Only the part inside the file counts.
  const [fx0, fy0] = [Math.max(0, whole[0]), Math.max(0, whole[1])];
  const face = [fx0, fy0, Math.min(100, whole[0] + whole[2]) - fx0, Math.min(100, whole[1] + whole[3]) - fy0];
  const [x, y, w, h] = face;
  const touching = [x <= FILE_EDGE, y <= FILE_EDGE, x + w >= 100 - FILE_EDGE, y + h >= 100 - FILE_EDGE].filter(Boolean).length;
  if (touching >= 3 || !(w > 0 && h > 0)) return null;
  const lost = [Math.max(0, bounds[0] - x) / w, Math.max(0, bounds[1] - y) / h, Math.max(0, x + w - bounds[2]) / w, Math.max(0, y + h - bounds[3]) / h];
  return { share: insideShare(face, bounds), side: SIDES[lost.indexOf(Math.max(...lost))] };
}

const boxText = (box) => `[${box.map((value) => Math.round(value)).join(", ")}]`;

// Whether the layer keeps one place and size on screen the whole scene (within a pixel). kino's own
// framing (the agent's frame_shot op) places a still layer; one an animation moves or scales was
// framed by hand on purpose, so the op is offered there but not applied by check {fix:"auto"}.
export function heldStill(model, item) {
  const first = boxAt(item, 0);
  return model.times.every((_, index) => {
    const box = boxAt(item, index);
    return ["x0", "y0", "x1", "y1"].every((key) => Math.abs(box[key] - first[key]) <= 1);
  });
}

// The fix for a face cut or a window kino cannot see into: kino's own framing of the layer
// (frame_shot), with `text` as the words when the op cannot be offered (a layer inside a group).
// `auto` false offers it without applying it: narrow_window found no problem, only a window kino
// cannot see into (scenery, b-roll and a requested vertical edit are fine), so a person's or an
// agent's look decides before a deliberate crop becomes a card.
const frameFix = (model, item, text, auto = true) => {
  const still = heldStill(model, item);
  return { kind: "frame_shot", itemId: item.id, auto: auto && still, still, text };
};

/** crop_no_subject: footage drawn past the frame with no subject marked, or its subject cut off. */
export function cropNoSubject(model, ctx) {
  const scene = ctx.scene ?? ctx.speechScene;
  if (!scene || !ctx.mediaSizes) return [];
  const findings = [];
  const step = Math.max(1, Math.round(model.fps / 10));
  for (const item of model.items) {
    if (item.kind !== "video" || item.source?.componentPath || item.blur >= SOFT_BLUR) continue;
    const layer = scene.layers.find((entry) => entry.id === item.source?.layerId);
    const size = sizeOf(ctx, item);
    if (!layer || !size) continue;
    // A screen recording's subject is its pointer: a 10% box around where it was (recording.js).
    // A pointer outside a window recording's picture is no subject (null skips that moment).
    const pointer = !layer.subjectBoxes && layer.recording?.moves?.length ? (second) => {
      const [x, y] = positionAt(layer.recording, second);
      if (!inPicture(layer.recording, x, y)) return null;
      const [width, height] = layer.recording.frame;
      return [Math.max(0, (x / width) * 100 - 5), Math.max(0, (y / height) * 100 - 5), 10, 10].map((value) => Math.round(value * 10) / 10);
    } : null;
    const [playsFrom, playsTo] = playedStretch(scene, layer);
    // Only the samples of the stretch the layer plays: a face or a crop at a file second the layer
    // never shows is not this shot's (a director's crop was judged at a second before its mediaOffset,
    // local study notes friction 2).
    const found = playedSamples(ctx.people?.[layer.src], playsFrom, playsTo);
    // On a file with no faces found, a mark made without a look at the file is a guess from the
    // layer's position, so it does not count as marked (the crop is judged as if nothing were marked).
    const faceFound = (found?.samples ?? []).some((sample) => sampleBoxes(sample).some((entry) => entry.kind === "face"));
    // A cut-out reads the marks and looks of the clip it was cut from (markedAs).
    const marks = markedAs(scene, layer);
    // A screen recording (kino recorded it, or a frame reads as UI) has no face or saliency box to
    // judge a crop by: its subject is the pointer, or the box mark_subject gave it, looked at or not.
    const screen = Boolean(layer.recording || size.screen || looksLikeScreenClip(size) || (size.named && !Array.isArray(size.busy)));
    const unlooked = !screen && hasMarks(marks) && !faceFound && !seenMark(marks, ctx.sourceLooks, playsFrom, playsTo, ctx.mediaShots?.[marks.src]);
    const marked = (hasMarks(marks) && !unlooked) || Boolean(pointer);
    let cropped = null, croppedCount = 0, lost = null;
    // Faces the detector found whole in the file that the crop cuts: with no mark (faceCut), or
    // while the mark sits somewhere else (missed).
    // What kino sees (a saliency box where no face was found) that the crop cuts.
    const faceCut = { count: 0, worst: null }, missed = { count: 0, worst: null }, salientCut = { count: 0, worst: null, times: [] };
    for (let index = 0; index < model.times.length; index += step) {
      if (item.samples.opacity[index] < SHOWN || soft(item, index) || coveredAt(model, item, index)) continue;
      const time = model.times[index];
      const crop = cropOnSource(scene, layer, time, size);
      // Only footage that fills the frame (a picture in a corner is cut_off_at_rest's).
      if (!crop || crop.covers < 0.9) continue;
      const [x0, y0, x1, y1] = crop.bounds;
      const second = mediaFrameState(layer, time).sourceTime;
      const entry = marked && !pointer ? markNear(marks, second) : null;
      const mark = marked ? (pointer ? pointer(second) : entry?.box ?? null) : null;
      const facesHere = found ? facesAt(found, second) : [];
      let cutHere = null, missedHere = null;
      for (const face of facesHere) {
        const kept = faceKept(face, crop.bounds);
        if (!kept || kept.share >= SUBJECT_KEPT) continue;
        const cut = { ...kept, face, time, second };
        if (!marked) { if (!cutHere || cut.share < cutHere.share) cutHere = cut; continue; }
        // A mark wholly inside the face is the part the agent means (an eye strip), not a miss.
        const onFace = mark && insideShare(mark, [face[0], face[1], face[0] + face[2], face[1] + face[3]]) >= MARK_ON_FACE;
        // A face wholly outside the window is a framing choice; only a face the window slices is a miss.
        const sliced = kept.share > 0;
        if (mark && sliced && !onFace &&insideShare(face, [mark[0], mark[1], mark[0] + mark[2], mark[1] + mark[3]]) < MARK_MISSES && (!missedHere || cut.share < missedHere.share)) missedHere = { ...cut, mark };
      }
      for (const [tally, cut] of [[faceCut, cutHere], [missed, missedHere]]) {
        if (!cut) continue;
        tally.count += 1;
        if (!tally.worst || cut.share < tally.worst.share) tally.worst = cut;
      }
      // A counted mark elsewhere in the shot but none near this moment: the agent chose the subject.
      if (marked && !mark) continue;
      // Where no face was found, what kino sees is the subject unless a mark stands for it: a part
      // mark (a deliberate part crop), or one that holds SUBJECT_KEPT of it or sits elsewhere.
      const salient = !pointer && !screen && !facesHere.length ? salientAt(found, second, playsFrom, playsTo) : null;
      if (mark && (!salient || entry?.part || markHoldsSalient(mark, salient))) {
        const share = insideShare(mark, crop.bounds);
        if (share < SUBJECT_KEPT && (!lost || share < lost.share)) lost = { share, time, box: mark };
        continue;
      }
      if (salient) {
        const kept = faceKept(salient, crop.bounds);
        if (kept.share < SUBJECT_KEPT) {
          salientCut.count += 1;
          salientCut.times.push(time);
          if (!salientCut.worst || kept.share < salientCut.worst.share) salientCut.worst = { ...kept, box: salient, mark, time, second, markAt: entry?.at ?? null, bounds: crop.bounds };
        }
        continue;
      }
      const sides = { left: x0, top: y0, right: 100 - x1, bottom: 100 - y1 };
      const side = Object.keys(sides).reduce((a, b) => (sides[b] > sides[a] ? b : a));
      if (sides[side] <= CROP_MAX) continue;
      croppedCount += 1;
      if (!cropped || sides[side] > cropped.cut) cropped = { cut: sides[side], side, time, bounds: crop.bounds };
    }
    const look = `look {mode:"source", layer:${ctx.name(item)}, t}`;
    // A mark made on another file (before replace_media or a re-encode) is not this file's subject: say so, with the file.
    const staleMark = marks.subjectBoxes?.boxes?.length && marks.subjectBoxes.src !== marks.src
      ? ` Its mark is on another file (${String(marks.subjectBoxes.src).split("/").pop()}) and does not count here: mark_subject again on this file.` : "";
    const seen = (tally) => tally.worst && tally.count * step >= model.fps * FACE_CUT_SECONDS - 1e-6;
    if (seen(faceCut)) {
      const cut = faceCut.worst;
      findings.push({
        rule: "crop_no_subject", severity: "error", itemId: item.id, at: sec(cut.time),
        message: `${ctx.name(item)} cuts a face found whole in its file at the ${cut.side} at ${sec(cut.time)} s (scene; file ${sec(cut.second)} s): only ${Math.round(cut.share * 100)}% of it is in the frame. If the cut is meant (an eye strip), mark_subject the part you mean.`,
        measured: `${Math.round(cut.share * 100)}% of the face box ${boxText(cut.face)} (file ${sec(cut.second)} s) in the frame at ${sec(cut.time)} s, cut at the ${cut.side}, for ${sec((faceCut.count * step) / model.fps)} s, no subject marked`,
        required: `at least ${Math.round(SUBJECT_KEPT * 100)}% of a face found whole in the file in the frame; if the cut is meant (an eye strip), mark_subject the part you mean`,
        // kino's own framing of the layer: automatic when nothing moves it.
        fix: frameFix(model, item, `Move or scale ${ctx.name(item)} so the face is in the frame at ${sec(cut.time)} s (${look} shows the crop), or fit the file to the frame; if the cut is meant (an eye strip), mark_subject the part you mean.`),
      });
      continue;
    }
    if (seen(salientCut)) {
      const cut = salientCut.worst;
      const name = ctx.name(item);
      const call = `edit {"ops":[{"op":"frame_shot","layers":[${JSON.stringify(String(name).replace(/^"(.*)"$/, "$1"))}]}]}`;
      const held = cut.mark ? `; the mark ${boxText(cut.mark)} holds ${Math.round(insideShare(cut.box, [cut.mark[0], cut.mark[1], cut.mark[0] + cut.mark[2], cut.mark[1] + cut.mark[3]]) * 100)}% of it` : "";
      const cutText = `${name} cuts what kino sees in its file at the ${cut.side} at ${sec(cut.time)} s (scene; file ${sec(cut.second)} s): ${Math.round(cut.share * 100)}% of it is in the frame (a saliency box, not a face)`;
      // What clears it: the moments it fails at, the mark in the way (one with no part that misses the box), and the one call.
      const [firstAt, lastAt] = [salientCut.times[0], salientCut.times.at(-1)];
      const failsAt = firstAt === lastAt ? `${sec(firstAt)} s` : `${sec(firstAt)}-${sec(lastAt)} s`;
      const markShare = cut.mark ? Math.round(insideShare(cut.box, [cut.mark[0], cut.mark[1], cut.mark[0] + cut.mark[2], cut.mark[1] + cut.mark[3]]) * 100) : null;
      // The box to send: the mark already there, else the saliency box cut to the part the crop shows (a part mark must itself stay in the frame).
      const [bx0, by0, bx1, by1] = cut.bounds;
      const shown = [Math.max(cut.box[0], bx0), Math.max(cut.box[1], by0)];
      const inFrame = [shown[0], shown[1], Math.min(cut.box[0] + cut.box[2], bx1) - shown[0], Math.min(cut.box[1] + cut.box[3], by1) - shown[1]];
      const sent = cut.mark && insideShare(cut.mark, cut.bounds) >= SUBJECT_KEPT ? cut.mark : inFrame;
      const fixCall = `edit {"ops":[{"op":"mark_subject","layer":${JSON.stringify(String(name).replace(/^"(.*)"$/, "$1"))},"t":${sec(cut.time)},"box":${JSON.stringify(sent.map((value) => Math.round(value * 10) / 10))},"part":"<the part>"}]}`;
      const markNeeds = unlooked ? null : cut.markAt !== null
        ? `fails at ${failsAt}; the mark at file ${sec(cut.markAt)} s has no part and holds ${markShare}% of the saliency box: send it again with a part name (${fixCall})`
        : `fails at ${failsAt}; nothing marked there (${fixCall})`;
      // A mark nobody looked at does not count here, yet frame_shot would crop on it: the look comes first.
      const lookCall = `look {mode:"source", layer:${name}, t:${sec(cut.time)}}`;
      findings.push({
        rule: "crop_no_subject", severity: "error", itemId: item.id, at: sec(cut.time),
        ...(markNeeds ? { markNeeds } : {}),
        message: unlooked
          ? `${cutText}, and its mark was never looked at: ${lookCall} first, then mark what the shot is about.`
          : `${cutText}. ${call} keeps it whole, as a card when it is wider than the frame; a deliberate part: mark_subject with part.${staleMark}`,
        measured: `${Math.round(cut.share * 100)}% of the saliency box ${boxText(cut.box)} (file ${sec(cut.second)} s) in the frame at ${sec(cut.time)} s, cut at the ${cut.side}, for ${sec((salientCut.count * step) / model.fps)} s, no face found${held}${unlooked ? ", marked without a look" : ""}`,
        required: `at least ${Math.round(SUBJECT_KEPT * 100)}% of what kino sees (the largest saliency box where no face is found) in the frame, or a mark that holds it (part:"<name>" for a deliberate part)`,
        fix: unlooked
          ? { kind: "hint", text: `${lookCall}, then mark_subject what the shot is about (part:"<name>" for a deliberate part) and frame_shot crops on it.` }
          : frameFix(model, item, `${call} keeps what kino sees whole (a card when it is wider than the frame); ${look} shows it; a deliberate part: mark_subject with part.`),
      });
      continue;
    }
    if (!lost && seen(missed)) {
      const cut = missed.worst;
      findings.push({
        rule: "crop_no_subject", severity: "warn", itemId: item.id, at: sec(cut.time),
        message: `${ctx.name(item)} cuts a face found whole in its file at the ${cut.side} at ${sec(cut.time)} s while its marked subject is elsewhere: is the mark on the right part?`,
        measured: `${Math.round(cut.share * 100)}% of the face box ${boxText(cut.face)} in the frame at ${sec(cut.time)} s; the marked subject ${boxText(cut.mark)} holds under ${Math.round(MARK_MISSES * 100)}% of it`,
        required: `a face found whole in the file kept ${Math.round(SUBJECT_KEPT * 100)}% in the frame, or the mark on it`,
        fix: { kind: "hint", text: `${look}, then mark_subject the face (or the part you mean) and frame the crop on it.` },
      });
      continue;
    }
    if (lost) {
      findings.push({
        rule: "crop_no_subject", severity: "error", itemId: item.id, at: sec(lost.time),
        message: `${ctx.name(item)} cuts off its marked subject at ${sec(lost.time)} s: only ${Math.round(lost.share * 100)}% of it is in the frame.`,
        measured: `${Math.round(lost.share * 100)}% of the subject box [${lost.box.join(", ")}] in the frame at ${sec(lost.time)} s`,
        required: `at least ${Math.round(SUBJECT_KEPT * 100)}% of the marked subject (a head whole) in the frame`,
        fix: { kind: "hint", text: `Move or scale ${ctx.name(item)} so the subject is in the frame at ${sec(lost.time)} s (${look} shows the crop), or zoom less.` },
      });
    } else if (cropped && croppedCount * step >= model.fps * 0.5) {
      findings.push({
        rule: "crop_no_subject", severity: "warn", itemId: item.id, at: sec(cropped.time),
        message: `${ctx.name(item)} is drawn past the frame with no subject marked${unlooked ? " (marked without a look)" : ""}: ${Math.round(cropped.cut)}% of the file is cut off at the ${cropped.side}, so the crop is arbitrary.${staleMark}`,
        measured: `${Math.round(cropped.cut)}% of the ${size.width}x${size.height} file cut off at the ${cropped.side} at ${sec(cropped.time)} s, no subject marked`,
        required: `at most ${CROP_MAX}% cut off a side, or a subject marked (mark_subject) that stays in the frame`,
        fix: screen
          // A screen recording: the box of what the crop shows is its subject; frame_shot would fit the whole file and undo the crop.
          ? { kind: "hint", text: `${ctx.name(item)} is a screen recording: mark the part it shows as its subject, and the crop stands: edit {"ops":[{"op":"mark_subject","layer":${JSON.stringify(String(ctx.name(item)).replace(/^"(.*)"$/, "$1"))},"t":${sec(cropped.time)},"box":${JSON.stringify([cropped.bounds[0], cropped.bounds[1], cropped.bounds[2] - cropped.bounds[0], cropped.bounds[3] - cropped.bounds[1]].map((value) => Math.round(value * 10) / 10))},"part":"<the part>"}]}` }
          : { kind: "hint", text: `Fit ${ctx.name(item)} to the frame (zoom less), or ${look} and mark_subject the subject, then frame the crop on it (library guide framing).` },
      });
    }
  }
  return findings;
}

// ---------------------------------------------------------------- narrow_window

// The least of the file's width a full-frame window keeps before kino needs to see a face in it
// (the share footage/layout.js asks of a face-led crop).
export const NARROW_WINDOW = 40;

/** narrow_window: footage seen through a window under 40% of its file's width with no face found. */
export function narrowWindow(model, ctx) {
  const scene = ctx.scene ?? ctx.speechScene;
  if (!scene || !ctx.mediaSizes) return [];
  const findings = [];
  const step = Math.max(1, Math.round(model.fps / 10));
  for (const item of model.items) {
    if (item.kind !== "video" || item.source?.componentPath || item.blur >= SOFT_BLUR) continue;
    const layer = scene.layers.find((entry) => entry.id === item.source?.layerId);
    const size = sizeOf(ctx, item);
    // A screen recording's detail crop is read by its pointer (screen_unreadable asks for them).
    if (!layer || !size || layer.recording) continue;
    const found = ctx.people?.[layer.src];
    // A mark the agent made after looking at this stretch of the file clears a window that keeps it.
    const [playsFrom, playsTo] = playedStretch(scene, layer);
    const marks = markedAs(scene, layer);
    const looked = seenMark(marks, ctx.sourceLooks, playsFrom, playsTo, ctx.mediaShots?.[marks.src]);
    let count = 0, narrowest = null, shownFrom = null, shownTo = null;
    for (let index = 0; index < model.times.length; index += step) {
      if (item.samples.opacity[index] < SHOWN || soft(item, index) || coveredAt(model, item, index)) continue;
      const time = model.times[index];
      shownFrom ??= time;
      shownTo = time;
      const crop = cropOnSource(scene, layer, time, size);
      if (!crop || crop.covers < 0.9) continue;
      const width = crop.bounds[2] - crop.bounds[0];
      if (width >= NARROW_WINDOW) continue;
      const second = mediaFrameState(layer, time).sourceTime;
      // A face found here is judged by crop_no_subject; only a window kino cannot see into warns.
      if (found && facesAt(found, second).length) continue;
      // So is what kino sees where no face was found (a saliency box): only a window kino has nothing for warns.
      if (salientAt(found, second, playsFrom, playsTo)) continue;
      // A seen mark (a part such as an eye strip counts the same) that the window keeps is a crop on a subject.
      const mark = looked ? boxNear(marks, second) : null;
      if (mark && insideShare(mark, crop.bounds) >= SUBJECT_KEPT) continue;
      count += 1;
      if (!narrowest || width < narrowest.width) narrowest = { width, time, bounds: crop.bounds };
    }
    if (!narrowest || count * step < model.fps * FACE_CUT_SECONDS - 1e-6) continue;
    const middle = sec((narrowest.bounds[0] + narrowest.bounds[2]) / 2);
    const name = ctx.name(item);
    const lookCall = `look {mode:"source", layer:${name}, t:${sec((shownFrom + shownTo) / 2)}}`;
    const markHow = 'mark what the shot is about (mark_subject; part:"eyes" for a deliberate strip), then frame_shot crops on it';
    findings.push({
      rule: "narrow_window", severity: "warn", itemId: item.id, at: sec(narrowest.time),
      message: hasMarks(marks) && !looked
        ? `${name}'s marked subject was never looked at: ${lookCall} first.`
        : `${name} shows ${Math.round(narrowest.width)}% of its file's width at ${sec(narrowest.time)} s and kino cannot see faces here: ${lookCall}, ${markHow}.`,
      measured: `a window ${Math.round(narrowest.width)}% of the ${size.width}x${size.height} file wide (middle at ${middle}%) at ${sec(narrowest.time)} s, for ${sec((count * step) / model.fps)} s, no face found`,
      required: `a full-frame window at least ${NARROW_WINDOW}% of the file wide, or a mark made after a look that the window keeps`,
      fix: frameFix(model, item, `${lookCall} at the middle of the shot: if a face is cut, move or scale it so the face is whole, or fit the file to the frame; else ${markHow}.`, false),
    });
  }
  return findings;
}

// ---------------------------------------------------------------- burned_in_mark

/**
 * burned_in_mark: a layer whose visible window still holds a mark burned into the file (a logo or a
 * site name the footage finder's scan found in a corner or along an edge, footage.marks on the
 * clip's record, ctx.burnedMarks {src: [{where, box}]}). Warns once the mark is on screen (at least
 * MARK_SEEN of its box in the window) for MARK_SECONDS. Nothing is hidden or banned: a mark that
 * is meant, or one a cover layer or a sticker hides, is waived or covered (covered layers are skipped).
 */
export function burnedInMark(model, ctx) {
  const scene = ctx.scene ?? ctx.speechScene;
  if (!scene || !ctx.burnedMarks) return [];
  const findings = [];
  const step = Math.max(1, Math.round(model.fps / 10));
  for (const item of model.items) {
    if (item.kind !== "video" || item.source?.componentPath) continue;
    const marks = item.src ? ctx.burnedMarks[item.src] : null;
    const layer = scene.layers.find((entry) => entry.id === item.source?.layerId);
    if (!marks?.length || !layer) continue;
    const size = sizeOf(ctx, item);
    const worst = new Map();
    for (let index = 0; index < model.times.length; index += step) {
      if (item.samples.opacity[index] < SHOWN || soft(item, index) || coveredAt(model, item, index)) continue;
      const time = model.times[index];
      const crop = cropOnSource(scene, layer, time, size);
      if (!crop) continue;
      for (const mark of marks) {
        const share = insideShare(mark.box.map((value) => value * 100), crop.bounds);
        if (share < MARK_SEEN) continue;
        const entry = worst.get(mark) ?? { count: 0, share, time };
        entry.count += 1;
        if (share > entry.share) { entry.share = share; entry.time = time; }
        worst.set(mark, entry);
      }
    }
    for (const [mark, found] of worst) {
      if (found.count * step < model.fps * MARK_SECONDS - 1e-6) continue;
      const name = ctx.name(item);
      const plain = JSON.stringify(String(name).replace(/^"(.*)"$/, "$1"));
      const frame = { width: scene.width, height: scene.height };
      const fit = size && heldStill(model, item) ? cropPast(marks, frame, size) : null;
      // A crop past MARK_ZOOM_MOST (a guess) or one that cuts a face found in the file: the other ways first.
      const second = mediaFrameState(layer, found.time).sourceTime;
      const faces = fit && ctx.people?.[layer.src] ? facesAt(ctx.people[layer.src], second) : [];
      const fitBounds = fit ? [-fit.x / fit.width * 100, -fit.y / fit.height * 100, (scene.width - fit.x) / fit.width * 100, (scene.height - fit.y) / fit.height * 100] : null;
      const cutsFace = Boolean(fitBounds && faces.some((face) => (faceKept(face, fitBounds)?.share ?? 1) < SUBJECT_KEPT));
      const ways = size ? markWays(name, marks, frame, size, layer) : "";
      const call = fit && fit.zoom <= MARK_ZOOM_MOST && !cutsFace
        ? `edit {"ops":[{"op":"update_layer","layer":${plain},"properties":{"x":${fit.x},"y":${fit.y},"width":${fit.width},"height":${fit.height}}}]} crops every mark out (${fit.zoom}x zoom; look {mode:"source", layer:${name}} shows what it keeps)`
        : fit ? `${cutsFace ? "a crop past it cuts a face" : `a crop past it needs ${fit.zoom}x`}. ${ways}`
          : `zoom or move ${name} until the mark is outside the frame. ${ways}`;
      findings.push({
        rule: "burned_in_mark", severity: "warn", itemId: item.id, at: sec(found.time),
        message: `${name} still shows the mark burned into its ${mark.where} (${markSpan(mark.box)} of the file) at ${sec(found.time)} s.`,
        measured: `${Math.round(found.share * 100)}% of the mark box ${boxText(mark.box.map((value) => value * 100))} (% of the file) in the frame at ${sec(found.time)} s, for ${sec((found.count * step) / model.fps)} s`,
        required: `the mark outside the visible window (under ${Math.round(MARK_SEEN * 100)}% of its box in the frame), a cover over it, or a clean clip`,
        fix: { kind: "hint", text: `Pick a clean clip (library {topic:"footage"} lists them first), or ${call}.` },
      });
    }
  }
  return findings;
}

// ---------------------------------------------------------------- burned_text

// A kino text this close (share of the scene's height) above or below a burned-in subtitle is near it.
const SUBTITLE_NEAR = 0.08;
// A frame read this close (seconds) to a file second stands for it (half the reader's 0.25 s step).
const READ_REACH = 0.13;

/**
 * The one call that takes a burned-in box ([x, y, w, h] fractions of the file) out of `layer`'s
 * frame and what it costs: {call, zoom, lost (share of the subject cut off, or null with none
 * known), subject (where the subject came from)}, or null when no crop past it fits. Every video
 * layer of the scene drawing the same file in the same box takes it in one update_layers.
 */
function cropOutCall(ctx, scene, layer, size, box, second) {
  const frame = { width: scene.width, height: scene.height };
  const [from, to] = playedStretch(scene, layer);
  const center = [layer.x, layer.y].every(Number.isFinite) && layer.width > 0 && layer.height > 0
    ? [(frame.width / 2 - layer.x) / layer.width, (frame.height / 2 - layer.y) / layer.height] : undefined;
  const fit = cropPast([{ box }], frame, size, { center, scale: layer.width > 0 ? layer.width / size.width : 0 });
  if (!fit) return null;
  const marked = boxNear(layer, second);
  const face = facesAt(ctx.people?.[layer.src], second)[0];
  const salient = face ? null : salientAt(ctx.people?.[layer.src], second, from, to);
  const [subject, how] = marked ? [marked, "the marked subject"] : face ? [face, "the face found"] : salient ? [salient, "the saliency box"] : [null, null];
  const lost = subject ? subjectLost(fit, frame, subject.map((value) => value / 100)) : null;
  const same = scene.layers.filter((other) => other.type === "video" && other.src === layer.src && other.x === layer.x && other.y === layer.y && other.width === layer.width && other.height === layer.height);
  const properties = `{"x":${fit.x},"y":${fit.y},"width":${fit.width},"height":${fit.height}}`;
  const call = same.length > 1
    ? `edit {"ops":[{"op":"update_layers","layerIds":${JSON.stringify(same.map((other) => other.id))},"properties":${properties}}]} (every ${same.length} layers of this file in this box: ${same.map((other) => JSON.stringify(other.name ?? other.id)).join(", ")})`
    : `edit {"ops":[{"op":"update_layer","layer":${JSON.stringify(layer.name ?? layer.id)},"properties":${properties}}]}`;
  return { call, zoom: fit.zoom, lost, subject: how, fit: { x: fit.x, y: fit.y, width: fit.width, height: fit.height } };
}

const costText = (out) => `${out.zoom}x against the frame-filling size${out.lost === null ? ", no subject known to measure what it cuts" : `, cuts ${Math.round(out.lost * 100)}% of ${out.subject}`}`;

// A screen recording's own lettering (menus, labels, its words) is its content, not a burned-in mark
// or subtitle: kino recorded it (the layer keeps its pointer, or its record says so), its name says
// screen, or its frames read as UI (looksLikeScreenClip, as crop_no_subject reads a screen recording).
// word_load counts every line read on such a clip.
export const screenLettering = (layer, size) => Boolean(layer.recording || size.screen || size.named || looksLikeScreenClip(size));

/**
 * burned_text (a fact, info): text burned into a clip that the edit still shows, read on any clip
 * (backend/footage/burned-text.mjs; ctx.burnedText {src: {marks, subtitles}}). (1) A kino text
 * layer shown while a burned-in subtitle of a clip under it shows, its box within SUBTITLE_NEAR of
 * the subtitle's on screen: both words quoted. (2) A mark (the same words in one place) held in a
 * layer's window for MARK_SECONDS, when the finder's scan did not already give it to burned_in_mark.
 * Each names the one crop call that takes the box out, its zoom and the share of the subject it cuts.
 */
export function burnedText(model, ctx) {
  const scene = ctx.scene ?? ctx.speechScene;
  if (!scene || !ctx.burnedText) return [];
  const findings = [];
  const step = Math.max(1, Math.round(model.fps / 10));
  const texts = model.items.filter((item) => item.kind === "text" && String(item.text ?? "").trim());
  for (const item of model.items) {
    if (item.kind !== "video" || item.source?.componentPath || !item.src) continue;
    const burned = ctx.burnedText[item.src];
    const layer = scene.layers.find((entry) => entry.id === item.source?.layerId);
    const size = sizeOf(ctx, item);
    // A screen recording's own lettering (menus, its words) is its content, not a burned-in mark.
    if (!burned || !layer || !size || screenLettering(layer, size)) continue;
    const name = ctx.name(item);
    // Only subtitles that read as words: road dashes read as "11111" low in a night aerial are no subtitle.
    const subs = wordSubtitles(burned);
    const marks = ctx.burnedMarks?.[item.src]?.length ? [] : burned.marks ?? [];
    const near = new Map();
    const seen = new Map();
    for (let index = 0; index < model.times.length; index += step) {
      if (item.samples.opacity[index] < SHOWN || soft(item, index) || coveredAt(model, item, index)) continue;
      const time = model.times[index];
      const second = mediaFrameState(layer, time).sourceTime;
      const video = boxAt(item, index);
      for (const sub of subs) {
        if (second < sub.from - READ_REACH || second > sub.to + READ_REACH) continue;
        const [bx, by, bw, bh] = sub.box;
        const width = video.x1 - video.x0, height = video.y1 - video.y0;
        const onScreen = { x0: video.x0 + bx * width, y0: video.y0 + by * height, x1: video.x0 + (bx + bw) * width, y1: video.y0 + (by + bh) * height };
        if (!onFrame(model, onScreen)) continue;
        for (const text of texts) {
          if (text.samples.opacity[index] < SHOWN) continue;
          const box = boxAt(text, index);
          const across = Math.min(box.x1, onScreen.x1) - Math.max(box.x0, onScreen.x0);
          const gap = Math.max(0, Math.max(box.y0, onScreen.y0) - Math.min(box.y1, onScreen.y1));
          if (across <= 0 || gap > SUBTITLE_NEAR * model.height) continue;
          const key = `${text.id}|${sub.from}`;
          const entry = near.get(key) ?? { text, sub, from: time, to: time, gap, second };
          entry.to = time; entry.gap = Math.min(entry.gap, gap);
          near.set(key, entry);
        }
      }
      const crop = marks.length ? cropOnSource(scene, layer, time, size) : null;
      for (const mark of crop ? marks : []) {
        if (insideShare(mark.box.map((value) => value * 100), crop.bounds) < MARK_SEEN) continue;
        const entry = seen.get(mark) ?? { count: 0, from: time, to: time, second };
        entry.count += 1; entry.to = time;
        seen.set(mark, entry);
      }
    }
    for (const { text, sub, from, to, gap, second } of near.values()) {
      const out = cropOutCall(ctx, scene, layer, size, sub.box, second);
      findings.push({
        rule: "burned_text", severity: "info", itemId: text.id, at: sec(from),
        message: `${ctx.name(text)} ("${String(text.text).trim().slice(0, 60)}") shows with the subtitle burned into ${name} ("${sub.words}", file ${sub.from === sub.to ? sub.from : `${sub.from}-${sub.to}`} s) at ${sec(from)}-${sec(Math.min(scene.duration, to + step / model.fps))} s, ${Math.round(gap)} px apart on screen.`,
        measured: `burned-in subtitle ${markSpan(sub.box)} of the file, read by the text reader at file ${sub.from} s; kino text ${Math.round(gap)} px from it`,
        required: "a fact: one subtitle on screen at a time, or both kept on purpose",
        fix: { kind: "hint", text: out ? `${out.call} crops the subtitle out (${costText(out)}); or play a stretch of ${name} before file ${sub.from} s.` : `play a stretch of ${name} before file ${sub.from} s, or cover the subtitle.` },
      });
    }
    for (const [mark, found] of seen) {
      if (found.count * step < model.fps * MARK_SECONDS - 1e-6) continue;
      const out = cropOutCall(ctx, scene, layer, size, mark.box, found.second);
      findings.push({
        rule: "burned_text", severity: "info", itemId: item.id, at: sec(found.from),
        message: `${name} shows the mark burned into its ${mark.where} ("${mark.words}", ${markSpan(mark.box)} of the file) at ${sec(found.from)}-${sec(Math.min(scene.duration, found.to + step / model.fps))} s.`,
        measured: `the same words in one place on ${mark.frames} frames the text reader read; at least ${Math.round(MARK_SEEN * 100)}% of its box in the frame for ${sec((found.count * step) / model.fps)} s`,
        required: "a fact: the mark outside the frame, covered, or kept on purpose",
        fix: { kind: "hint", text: out ? `${out.call} crops it out (${costText(out)}).` : `${markWays(name, [mark], { width: scene.width, height: scene.height }, size, layer)}` },
      });
    }
  }
  return findings;
}

// A subtitle shown this long (seconds) in a shot is read: a flash of one frame is not (a guess).
const SUBTITLE_SECONDS = 0.2;
// A crop that hides a subtitle may cut this much of the subject kino knows (a face, a mark or a saliency box); with none known
// it is not offered, since crop_no_subject warns on a crop past 8% of the file with no subject to keep.
const SUBTITLE_CUT_MOST = 0.1;
const SUBTITLES_LISTED = 6;

// True when every group above `layer` sits still at the scene origin (a board build wraps its shots in one grade group), so the layer's own x, y, width and height are scene pixels.
function plainParents(scene, layer) {
  for (let parent = layer.parentId ? scene.layers.find((entry) => entry.id === layer.parentId) : null; parent; parent = parent.parentId ? scene.layers.find((entry) => entry.id === parent.parentId) : null) {
    if (parent.x !== 0 || parent.y !== 0 || (parent.scaleX ?? 1) !== 1 || (parent.scaleY ?? 1) !== 1 || parent.rotation || parent.skewX) return false;
  }
  return true;
}

// True when the crop `fit` passes the tests crop_no_subject runs at every moment the shot shows, so the fix does not trade one
// warning for another: a subject marked after a look stays in the frame; else (a face found does not stand for a mark there) a
// saliency box stays whole; else no side is cut over CROP_MAX.
function cropHoldsShot(ctx, scene, layer, fit, size, times) {
  const moved = { ...layer, ...fit };
  const [from, to] = playedStretch(scene, layer);
  const found = playedSamples(ctx.people?.[layer.src], from, to);
  const marks = markedAs(scene, layer);
  const faceFound = (found?.samples ?? []).some((sample) => sampleBoxes(sample).some((entry) => entry.kind === "face"));
  const marked = hasMarks(marks) && (faceFound || seenMark(marks, ctx.sourceLooks, from, to, ctx.mediaShots?.[marks.src]));
  for (const time of times) {
    const crop = cropOnSource(scene, moved, time, size);
    if (!crop) return false;
    const second = mediaFrameState(moved, time).sourceTime;
    const faces = found ? facesAt(found, second) : [];
    if (marked) {
      const entry = markNear(marks, second);
      if (!entry?.box) continue;
      if (insideShare(entry.box, crop.bounds) < SUBJECT_KEPT) return false;
      continue;
    }
    if (faces.some((face) => (faceKept(face, crop.bounds)?.share ?? 1) < SUBJECT_KEPT)) return false;
    const salient = faces.length ? null : salientAt(found, second, from, to);
    if (salient) {
      if (faceKept(salient, crop.bounds).share < SUBJECT_KEPT) return false;
      continue;
    }
    const [x0, y0, x1, y1] = crop.bounds;
    if (Math.max(x0, y0, 100 - x1, 100 - y1) > CROP_MAX) return false;
  }
  return true;
}

// A swap for a shot whose source shot has no clean stretch: up to 2 clean moments of the project's footage (ctx.heroMoments, the hero
// ranking, subtitled moments already discounted), the same file first, then by score; never a stretch another shot of the scene plays
// (no reshown). Each is the layer's new src and in-point (a different file also gets a frame-filling fit).
const SWAP_NEAR = 0.25;
const BLANK_LUMA = [0.06, 0.92];
function swapsFor(ctx, scene, layer, shot, claimed = []) {
  const length = shot.shown[1] - shot.shown[0];
  if (!(length > 0) || !ctx.heroMoments?.length || !plainParents(scene, layer)) return [];
  const taken = scene.layers.filter((entry) => entry.type === "video" && entry.src && entry.enabled !== false)
    .map((entry) => ({ src: entry.src, range: entry.id === layer.id ? [shot.shown[0], shot.shown[1]] : playedStretch(scene, entry) })).concat(claimed);
  const order = [...ctx.heroMoments].sort((a, b) => (b.src === layer.src) - (a.src === layer.src) || b.score - a.score);
  const picks = [];
  for (const hero of order) {
    // A near-white or near-black moment (a flash, a fade, a blank card) is no shot to swap in: its measured mean brightness is outside BLANK_LUMA.
    if (Number.isFinite(hero.luma) && (hero.luma < BLANK_LUMA[0] || hero.luma > BLANK_LUMA[1])) continue;
    const size = ctx.mediaSizes?.[hero.src];
    if (!size || size.screen || size.named || !(size.width > 0 && size.height > 0)) continue;
    // The stretch stays inside the one source shot the moment is in, so no cut of the file shows in it.
    const inside = (ctx.mediaShots?.[hero.src] ?? []).find((entry) => entry.start <= hero.t + 1e-6 && entry.end >= hero.t - 1e-6);
    const [floor, end] = inside ? [inside.start, inside.end] : [0, Infinity];
    const start = Math.round(Math.max(floor, Math.min(hero.t - length / 2, end - length)) * 1000) / 1000;
    if (!(start + length <= end + 1e-6) || subtitlesIn(subtitleRanges(ctx.burnedText?.[hero.src]), start, start + length).length) continue;
    if (taken.some((entry) => entry.src === hero.src && entry.range[0] < start + length + SWAP_NEAR && entry.range[1] > start - SWAP_NEAR)) continue;
    if (picks.some((pick) => pick.src === hero.src && Math.abs(pick.start - start) < length)) continue;
    const same = hero.src === layer.src;
    const scale = Math.max(scene.width / size.width, scene.height / size.height);
    const fit = same ? {} : { x: Math.round((scene.width - size.width * scale) / 2), y: Math.round((scene.height - size.height * scale) / 2), width: Math.round(size.width * scale), height: Math.round(size.height * scale) };
    picks.push({ src: hero.src, start, name: hero.name, t: Math.round(hero.t * 10) / 10, properties: { ...(same ? {} : { src: hero.src }), mediaOffset: start, ...fit } });
    if (picks.length === 2) break;
  }
  return picks;
}

/**
 * burned_subtitles (warning): shots that show a subtitle burned into their footage, the lettering a
 * source episode carries for its own dialogue (backend/footage/burned-text.mjs reads each clip once;
 * ctx.burnedText {src: {step, subtitles}}), in the lower middle of the frame, a line that reads as
 * words (wordSubtitles: footage texture read as "Iill" is none). A hired editor does
 * not leave it in. Names every such shot with the words, and one fix that takes each out: a crop
 * that cuts the band off when a known subject allows (the least zoom, the window kept where it is), else
 * the in-point moved to the nearest clean moment of the same shot of the file (up to SHIFT_MOST
 * s, which moves the action against the beat). A shot with neither stays named. A corner mark is
 * not a subtitle (burned_in_mark, burned_text); the person who wants the dialogue shown waives it.
 */
export function burnedSubtitles(model, ctx) {
  const scene = ctx.scene ?? ctx.speechScene;
  if (!scene || !ctx.burnedText) return [];
  const step = Math.max(1, Math.round(model.fps / 10));
  const shots = [];
  for (const item of model.items) {
    if (item.kind !== "video" || item.source?.componentPath || !item.src) continue;
    const burned = ctx.burnedText[item.src];
    const layer = scene.layers.find((entry) => entry.id === item.source?.layerId);
    const size = sizeOf(ctx, item);
    if (!burned?.subtitles?.length || !layer || !size || screenLettering(layer, size)) continue;
    // Camera footage: only the lines that read as words (subtitleRanges keeps wordSubtitles), as word_load counts them.
    const ranges = subtitleRanges(burned);
    if (!ranges.length) continue;
    const seen = new Map();
    let shownFrom = Infinity, shownTo = -Infinity, count = 0, first = null;
    const times = [];
    for (let index = 0; index < model.times.length; index += step) {
      if (item.samples.opacity[index] < SHOWN || soft(item, index) || coveredAt(model, item, index)) continue;
      const time = model.times[index];
      const second = mediaFrameState(layer, time).sourceTime;
      shownFrom = Math.min(shownFrom, second); shownTo = Math.max(shownTo, second);
      times.push(time);
      const crop = cropOnSource(scene, layer, time, size);
      if (!crop) continue;
      const hit = subtitlesIn(ranges, second - 0.001, second + 0.001).filter((range) => insideShare(range.box.map((value) => value * 100), crop.bounds) >= MARK_SEEN);
      if (!hit.length) continue;
      count += 1; first ??= { time, second };
      for (const range of hit) seen.set(range, range);
    }
    if (!seen.size || (count * step) / model.fps < SUBTITLE_SECONDS - 1e-6) continue;
    shots.push({ item, layer, size, ranges, times, shown: [shownFrom, shownTo + 1 / model.fps], hits: [...seen.values()], at: first.time, second: first.second });
  }
  if (!shots.length) return [];
  const changes = [];
  // The stretches the fixes above already move shots to, so a later swap never shows one again.
  const claimed = [];
  const lines = shots.map((shot) => {
    const { item, layer, size, ranges, hits } = shot;
    const name = ctx.name(item);
    const said = `${name} at ${sec(shot.at)} s ("${hits[0].words}")`;
    if (!plainParents(scene, layer)) return `${said}, no ready fix (inside a moved or scaled group)`;
    const box = hits.map((range) => range.box).reduce((a, b) => {
      const x = Math.min(a[0], b[0]), y = Math.min(a[1], b[1]);
      return [x, y, Math.max(a[0] + a[2], b[0] + b[2]) - x, Math.max(a[1] + a[3], b[1] + b[3]) - y];
    });
    const out = cropOutCall(ctx, scene, layer, size, box, shot.second);
    const cropOk = out && out.lost !== null && out.lost <= SUBTITLE_CUT_MOST && out.zoom <= MARK_ZOOM_MOST
      && cropHoldsShot(ctx, scene, layer, out.fit, size, shot.times);
    if (cropOk) {
      changes.push({ kind: "layer", layerId: layer.id, properties: out.fit });
      return `${said}: crop ${out.zoom}x, cuts ${Math.round(out.lost * 100)}% of ${out.subject}`;
    }
    const sameShot = (ctx.mediaShots?.[item.src] ?? []).find((entry) => entry.start <= shot.second + 1e-6 && entry.end >= shot.second - 1e-6);
    const fileEnd = ctx.mediaShots?.[item.src]?.at(-1)?.end ?? Infinity;
    // The whole source shot is searched for a clean stretch as long as this one (the least move wins); without the scan's shots, only SHIFT_MOST around it.
    const move = isReversed(layer) ? null : cleanShift(ranges, shot.shown[0], shot.shown[1], sameShot ? [sameShot.start, sameShot.end] : [0, fileEnd], sameShot ? Infinity : SHIFT_MOST);
    const offset = Math.max(0, layer.mediaOffset ?? 0) + (move ?? 0);
    if (move !== null && offset >= 0) {
      changes.push({ kind: "layer", layerId: layer.id, properties: { mediaOffset: Math.round(offset * 1000) / 1000 } });
      claimed.push({ src: layer.src, range: [shot.shown[0] + move, shot.shown[1] + move] });
      return `${said}: in-point ${move > 0 ? "later" : "earlier"} by ${Math.abs(move)} s (a clean stretch of the same source shot)`;
    }
    const swaps = isReversed(layer) ? [] : swapsFor(ctx, scene, layer, shot, claimed);
    if (swaps.length) {
      changes.push({ kind: "layer", layerId: layer.id, properties: swaps[0].properties });
      claimed.push({ src: swaps[0].src, range: [swaps[0].start, swaps[0].start + shot.shown[1] - shot.shown[0]] });
      const spoken = swaps.map((swap) => `${swap.name} at ${swap.t} s`).join(" or ");
      const other = swaps[1] ? `; the second as an op: ${JSON.stringify({ op: "update_layer", layerId: ctx.name(item).replace(/^"(.*)"$/, "$1"), properties: swaps[1].properties })}` : "";
      return `${said}, no clean stretch in its source shot: swap in ${spoken} (this changes the shot; the first is in the fix)${other}`;
    }
    return `${said}, no ready fix (no clean stretch in its source shot, no clean moment of the project's other footage; a crop is ready once its subject is marked: look source, then mark_subject)`;
  });
  const listed = lines.slice(0, SUBTITLES_LISTED).join("; ");
  const more = lines.length > SUBTITLES_LISTED ? `; +${lines.length - SUBTITLES_LISTED} more` : "";
  const first = shots[0];
  return [{
    rule: "burned_subtitles", severity: "warn", itemId: first.item.id, at: sec(first.at),
    message: `${shots.length} ${shots.length === 1 ? "shot shows" : "shots show"} subtitles burned into the footage: ${listed}${more}.`,
    measured: `${shots.length} of ${model.items.filter((entry) => entry.kind === "video").length} video shots hold a low middle line the text reader found in their file, in the frame for at least ${SUBTITLE_SECONDS} s`,
    required: "no burned-in subtitle in the frame: a crop past it, a clean moment of the same action, a clean clip, or a reason (waive_check) when the dialogue is the point",
    fix: changes.length
      ? { kind: "group", changes, auto: false }
      : { kind: "hint", text: "Pick other footage or another moment (look {mode:\"heroes\"} ranks moments without subtitles higher), or waive_check with the reason when the dialogue is meant." },
  }];
}

/**
 * How a scene's footage is cropped, for the stop asks: {shots, narrow, seen, parts, unseen, partNames}.
 * shots: enabled video layers that fill the frame (not recordings); narrow: of those, ones whose
 * window at the middle of their shown time is under NARROW_WINDOW % of the file's width with no
 * face and no saliency box found there (as narrow_window judges it). Each narrow one is `seen` (a mark made after a
 * look, which the window keeps), `parts` (the same, marked as a part such as "eyes"; partNames
 * lists the distinct names) or `unseen` (anything else).
 */
export function cropCounts(scene, { mediaSizes, sourceLooks, people } = {}) {
  const counts = { shots: 0, narrow: 0, seen: 0, parts: 0, unseen: 0, partNames: [] };
  for (const layer of scene?.layers ?? []) {
    const size = layer.src ? mediaSizes?.[layer.src] : null;
    if (layer.type !== "video" || layer.visible === false || layer.recording || layer.blur >= SOFT_BLUR || !(size?.width > 0 && size?.height > 0)) continue;
    const range = mediaPlaybackRange(layer, scene.duration);
    if (!range) continue;
    const time = (range.start + range.end) / 2;
    const crop = cropOnSource(scene, layer, time, size);
    if (!crop || crop.covers < 0.9) continue;
    counts.shots += 1;
    const second = mediaFrameState(layer, time).sourceTime;
    const [from, to] = playedStretch(scene, layer);
    if (crop.bounds[2] - crop.bounds[0] >= NARROW_WINDOW || facesAt(people?.[layer.src], second).length || salientAt(people?.[layer.src], second, from, to)) continue;
    counts.narrow += 1;
    const mark = seenMark(layer, sourceLooks, from, to) ? markNear(layer, second) : null;
    if (!mark || insideShare(mark.box, crop.bounds) < SUBJECT_KEPT) counts.unseen += 1;
    else if (mark.part) {
      counts.parts += 1;
      if (!counts.partNames.includes(mark.part)) counts.partNames.push(mark.part);
    } else counts.seen += 1;
  }
  return counts;
}

/** cropCounts as one line for a stop ask, or "" when no shot is narrow. */
export function cropLine(counts) {
  if (!counts?.narrow) return "";
  const parts = [
    counts.seen && `${counts.seen} marked after a look`,
    counts.parts && `${counts.parts} part ${counts.parts === 1 ? "crop" : "crops"} (${counts.partNames.slice(0, 3).join(", ")})`,
    counts.unseen && `${counts.unseen} not looked at`,
  ].filter(Boolean);
  return `Crops: ${counts.narrow} of ${counts.shots} shots show under ${NARROW_WINDOW}% of their file's width: ${parts.join(", ")}.`;
}
