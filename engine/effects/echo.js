// Echo: earlier moments of a layer drawn over it with falling opacity, the trail an AMV leaves
// behind a fast move or a spin-out. The renderer draws it (render.js renderLayer): echo k is the
// whole layer as it was k x `every` seconds before, so a clip shows its own earlier file frames
// (the pictures an export already decoded for those times: no second decode) and a still that
// moves shows its earlier place, turn and size. Each echo's opacity is decay^k, blended with the
// picture under it by `mode` (add, screen or max: the AE Echo operators that keep a trail
// visible over an opaque shot), and multiplied by `tint` when it is not white.
// This effect's own filter draws nothing: it only carries the settings and the time window.

const number = (label, value, min, max, step, unit = "", extra = {}) =>
  ({ type: "number", label, default: value, min, max, step, unit, ...extra });

export const ECHO_MODES = Object.freeze(["add", "screen", "max"]);
// Most echoes one layer draws: each is the layer drawn again.
export const MAX_ECHOES = 8;

export const ECHO_EFFECT = {
  key: "echo", label: "Echo", group: "Utility", kind: "ranged", render: (frame) => frame.content,
  // Only inside its window (start, duration) unless keepStill says otherwise.
  keepStill: "off",
  parameters: {
    count: number("Count", 4, 1, MAX_ECHOES, 1, "", { integer: true, animatable: false }),
    // Seconds between echoes: 0.0667 is 2 frames at 30 fps. A whole number of the render's frames
    // reuses the pictures already decoded for earlier frames; another step adds a decode pass.
    every: number("Every", 0.0667, 0.01, 1, 0.001, "s", { animatable: false }),
    // Each echo's opacity times this of the one before (the first is decay).
    decay: number("Decay", 0.6, 0.05, 1, 0.01),
    mode: { type: "enum", label: "Mode", default: "screen", options: ECHO_MODES.map((value) => [value, value[0].toUpperCase() + value.slice(1)]) },
    tint: { type: "color", label: "Tint", default: "#FFFFFF", optional: true },
  },
};

/** True when a layer has an echo effect at all (a cheap test before effectsAt). */
export const hasEcho = (layer) => Array.isArray(layer?.animations) && layer.animations.some((animation) => animation?.kind === "effect" && animation.effect === "echo" && animation.enabled !== false);

/** The CSS blend of an echo mode. */
export const echoBlend = (mode) => (mode === "add" ? "plus-lighter" : mode === "max" ? "lighten" : "screen");

/**
 * The extra scene times an export must decode for a layer's echoes: for each of `times` where an
 * echo plays, the times count x every before it. `echoAt(time)` gives the echo's settings then.
 */
export function echoTimes(times, echoAt) {
  const extra = new Set();
  for (const time of times) {
    const echo = echoAt(time);
    if (!echo) continue;
    for (let k = 1; k <= echo.count; k += 1) {
      const earlier = Math.round((time - k * echo.every) * 1e6) / 1e6;
      if (earlier >= 0) extra.add(earlier);
    }
  }
  return [...extra];
}
