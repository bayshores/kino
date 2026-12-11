// A script layer (engine/scriptLayer.js) draws its picture from code, so the model sees it stand
// still even while its picture plays (a Rive animation, a 3D model turning). The checker asks the
// renderer instead: scriptMotionTimes names the times to draw, only where nothing else moves for
// longer than held_static allows and a script layer shows, and markScriptMotion marks the layer
// moving (samples.moving, as particles and typed text are) where its picture changed between two
// of those times. The backend draws and compares the pictures (backend/script-layer-frames.mjs
// scriptPictureChanges). Plain JavaScript: no Node or DOM APIs.
import { inRest } from "./analysis.js";
import { runs } from "./checkView.js";
import { motionAt } from "./rules/polish.js";

/**
 * Seconds between two drawn pictures: under the half second held_static looks back, and never a
 * whole number of a loop's frames at 24 or 30 fps (10.8 and 13.5 frames), so a loop of 0.5 s or
 * 1 s is not drawn at the same moment each time and read as still.
 */
export const SCRIPT_MOTION_STEP = 0.45;
// held_static's bar (rules/polish.js STILL_SECONDS): shorter still stretches need no drawing.
const STILL_SECONDS = 1.5;
// At most this many times a check draws (54 s of still script layer).
const MOST_TIMES = 120;

const round = (time) => Math.round(time * 100) / 100;
const shows = (item, index) => item.kind === "script" && !item.isMask && item.samples.opacity[index] >= 0.05;
const layerIdOf = (item) => item.source?.layerId ?? item.id;

/**
 * What to draw: {layerIds, times}. The times run every SCRIPT_MOTION_STEP s through each stretch
 * over 1.5 s where nothing else moves and a script layer shows, from one step before it; the
 * layers are the script layers shown there. Empty lists when there is nothing to draw.
 */
export function scriptMotionTimes(model) {
  if (!model.items.some((item) => item.kind === "script")) return { layerIds: [], times: [] };
  const still = runs(model.times.length, (index) => model.items.some((item) => shows(item, index)) && !motionAt(model, index) && !inRest(model, model.times[index]))
    .filter((run) => run.length / model.fps > STILL_SECONDS);
  const times = new Set();
  const layerIds = new Set();
  for (const run of still) {
    const from = model.times[run.from], to = model.times[run.to];
    for (let time = Math.max(0, from - SCRIPT_MOTION_STEP); time <= to + 1e-6 && times.size < MOST_TIMES; time += SCRIPT_MOTION_STEP) times.add(round(time));
    for (let index = run.from; index <= run.to; index += 1)
      for (const item of model.items) if (shows(item, index)) layerIds.add(layerIdOf(item));
  }
  return { layerIds: [...layerIds], times: [...times].sort((a, b) => a - b) };
}

/**
 * Marks each script item moving at the samples after a time its picture changed: `changes` is
 * {layerId: [[from, to, changed]]} (two drawn times and whether the picture differed). A pair that
 * did not change, or was not drawn, leaves the samples as they were.
 */
export function markScriptMotion(model, changes) {
  if (!changes) return;
  for (const item of model.items) {
    const pairs = item.kind === "script" ? changes[layerIdOf(item)] : null;
    if (!Array.isArray(pairs) || !pairs.some((pair) => pair[2] === true)) continue;
    item.samples.moving ??= new Uint8Array(model.times.length);
    model.times.forEach((time, index) => {
      if (shows(item, index) && pairs.some(([from, to, changed]) => changed === true && time > from && time <= to)) item.samples.moving[index] = 1;
    });
  }
}
