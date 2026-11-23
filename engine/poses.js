// Pose keys: a path layer drawn as 2 or more poses over time, the way a hand animates a small loop
// (a wiggling arrow, a flickering sparkle, a circle that wobbles). Not cel animation: every pose
// is the same mark, a little different.
//
//   poses: {paths, every?, loop?, start?} on a path layer (add_layer, update_layer), or
//   doodle {kind, poses: n, wiggle?} for n copies of the doodle's own mark, each after the first
//   with its points moved by wiggle (doodle.js).
//     paths  2 to 24 path data strings, the poses in order (a plain list is {paths: list})
//     every  seconds from one pose to the next, rounded to whole drawings          (0.25)
//     loop   true cycles A, B, C, A... until the scene ends; "pingpong" goes A, B, C, B, A...;
//            false plays once and the last pose stays                              (true)
//     start  seconds into the scene when the first pose starts to move, on a drawing  (0)
//   poses: null takes them off.
//
// It writes the layer's path (the first pose) and one custom animation, "Poses" (ID
// "<layer>-poses"), with a key a pose. kino draws the in-betweens point by point: vectorPath.js
// interpolatePath splits curves so two poses with different point counts match, and a stroke one
// pose lacks shrinks to a point. The layer's frameRate holds each drawing for 1/frameRate s
// (render.js steppedTime): 12 when it has none, on twos at 24 fps, so the in-betweens read drawn
// by hand. A pen stroke (pen.js) is outlined from the in-between, so it keeps its taper and boil.
import { interpolatePath, parsePath } from "./vectorPath.js";

export const POSE_RATE = 12;
const MAX_POSES = 24;
const KEYS = ["paths", "every", "loop", "start"];
const isRecord = (value) => !!value && typeof value === "object" && !Array.isArray(value);

/**
 * The fields of a `poses` shorthand, checked: a plain Error names the bad one. `paths: false`
 * skips the paths (a doodle with poses draws them).
 */
export function posesOptions(given, { paths: needPaths = true } = {}) {
  if (Array.isArray(given)) given = { paths: given };
  if (!isRecord(given)) throw new Error(`poses is a list of 2 or more path data strings, or {${KEYS.join(", ")}}.`);
  const extra = Object.keys(given).filter((key) => !KEYS.includes(key));
  if (extra.length) throw new Error(`poses has no ${extra.join(", ")}; it takes ${KEYS.join(", ")}.`);
  const number = (key, min, max, fallback) => {
    if (given[key] === undefined) return fallback;
    if (!(typeof given[key] === "number" && Number.isFinite(given[key]) && given[key] >= min && given[key] <= max)) throw new Error(`poses ${key} is seconds from ${min} to ${max}.`);
    return given[key];
  };
  const loop = given.loop ?? true;
  if (![true, false, "pingpong"].includes(loop)) throw new Error('poses loop is true (A, B, A, B...), "pingpong" (A, B, C, B, A...) or false (once).');
  const options = { every: number("every", 0.01, 10, 0.25), loop, start: number("start", 0, 3600, 0) };
  if (given.paths === undefined && !needPaths) return options;
  const paths = given.paths;
  if (!Array.isArray(paths) || paths.length < 2 || paths.length > MAX_POSES || !paths.every((path) => typeof path === "string" && path.trim()))
    throw new Error(`poses paths is a list of 2 to ${MAX_POSES} path data strings, one a pose.`);
  paths.forEach((path, index) => {
    try { parsePath(path); } catch (error) { throw new Error(`poses paths[${index}]: ${error.message}`); }
    // Every pose must morph into the next: open and closed strokes have to correspond.
    if (index) try { interpolatePath(paths[index - 1], path, 0.5); } catch (error) { throw new Error(`poses paths[${index - 1}] and [${index}] can't morph: ${error.message}`); }
  });
  if (loop === true) try { interpolatePath(paths.at(-1), paths[0], 0.5); } catch (error) { throw new Error(`poses loop goes from the last pose back to the first, which can't morph: ${error.message}`); }
  return { ...options, paths: [...paths] };
}

/** The ID of a layer's poses animation. */
export const posesId = (layer) => `${layer.id}-poses`;

/**
 * Gives `layer` (a path layer, changed in place) the poses `given` (see the top of this file), or
 * takes them off when `given` is null or false. Returns the layer. Throws a plain Error.
 */
export function applyPoses(layer, given) {
  const id = posesId(layer);
  const others = (layer.animations ?? []).filter((animation) => animation.id !== id);
  if (given === null || given === false) {
    layer.animations = others;
    return layer;
  }
  if (layer.type !== "path") throw new Error(`poses draw a path layer; "${layer.name ?? layer.id}" is a ${layer.type}.`);
  // Timing left out keeps the saved poses' own (a doodle sent again, new paths alone).
  const saved = layer.animations?.find((animation) => animation.id === id);
  const kept = saved ? {
    every: saved.duration / (Array.isArray(saved.keys) ? saved.keys.length - 1 : 1), start: saved.start,
    loop: saved.behavior?.loop?.mode === "cycle" ? true : saved.behavior?.loop?.mode === "pingpong" ? "pingpong" : false,
  } : {};
  const fields = Array.isArray(given) ? { ...kept, paths: given } : isRecord(given) ? { ...kept, ...given } : given;
  const { paths, every, loop, start } = posesOptions(fields);
  const rate = layer.frameRate > 0 ? layer.frameRate : POSE_RATE;
  // Whole drawings: a pose lands on a drawing, and a loop repeats the same drawings each pass.
  const step = Math.max(1, Math.round(every * rate)) / rate;
  const begin = Math.round(start * rate) / rate;
  const order = loop === true ? [...paths, paths[0]] : paths;
  const animation = {
    id, name: "Poses", kind: "custom", start: begin, duration: step * (order.length - 1), easing: "linear",
    from: { path: order[0] }, to: { path: order.at(-1) },
    ...(order.length > 2 ? { keys: order.map((path, index) => ({ t: index / (order.length - 1), value: { path } })) } : {}),
    ...(loop ? { behavior: { loop: { mode: loop === "pingpong" ? "pingpong" : "cycle" } } } : {}),
  };
  layer.frameRate = rate;
  layer.path = paths[0];
  layer.animations = [...others, animation];
  return layer;
}
