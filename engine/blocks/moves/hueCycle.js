// hue-cycle: one shot recolored to a new hue on every beat (the anime edit's "CC" hue cycle: gold,
// cyan, magenta, purple on the same shot). Each beat is one hue-saturation colorize (the shot's own
// light and shade in one hue) that shows from its beat to the next and snaps on the beat (keep
// still off, no fade), so one op makes what took one effect per beat.
// The beats come from the song's tempo (document.rhythm.bpm) from `at`, so at "cue:beat-<n>" puts
// every change on the grid; `every` gives the seconds between changes without a tempo.
// hues "auto" builds a cycle from the look's two accents (the brand's palette when it has one):
// each accent, then the hue opposite each, then a quarter turn from each, any hue closer than 30
// degrees to one already in the list left out, so each beat reads as a change.
// Reduced motion: the hue changes every 2 beats (half as many changes), the same colors.
import { effect, round } from "./kit.js";
import { hexToHsl, hslToHex } from "./backdrop.js";

const SATURATION = 0.75;

/** The hues "auto" picks for a look's colors: hex colors, 2 to 6, alternating far apart. */
export function autoHues(colors = {}) {
  const anchors = [colors.accent, colors.accent2].filter((color) => typeof color === "string" && /^#[0-9a-f]{6}$/i.test(color))
    .map((color) => hexToHsl(color)).filter((hsl) => hsl.s > 0.1).map((hsl) => hsl.h);
  if (!anchors.length) anchors.push(45);
  const hues = [];
  for (const turn of [0, 180, 90]) for (const anchor of anchors) {
    const hue = (anchor + turn) % 360;
    if (hues.every((other) => Math.min(Math.abs(hue - other), 360 - Math.abs(hue - other)) >= 30)) hues.push(hue);
  }
  return hues.map((h) => hslToHex({ h, s: SATURATION, l: 0.5 }));
}

export const hueCycle = {
  name: "hue-cycle",
  needsAt: true,
  nested: ["layer"],
  about: "recolors a shot to a new hue on each beat (one colorize per beat, snapping on the beat) from the song's tempo; hues \"auto\" fits the project's palette",
  fits: "hype sections, 4 to 16 beats",
  tags: ["hue-cycle"],
  length: 4,
  lasts: "not needed: beats and the tempo (or every) set it",
  fields: {
    layer: { kind: "layer", required: true, about: "the clip or picture that changes color" },
    beats: { kind: "number", low: 2, high: 64, whole: true, about: "how many beats it cycles, one hue each (default 8)" },
    hues: { kind: "colors", auto: true, most: 12, about: "the hex colors in order, repeated as needed, or \"auto\" (default: from the look's accents)" },
    every: { kind: "number", low: 0.05, high: 4, about: "seconds between changes (default one beat of the song's tempo; needed without a tempo)" },
    strength: { kind: "number", low: 0.2, high: 1, about: "how much of the shot takes the hue (default 0.85; 1 is fully one hue)" },
  },
  example: { layer: "shot-a", at: 1, beats: 6, every: 0.5, hues: ["#E8B53A", "#2BC4D9", "#D63FA0"] },
  setup: "shot-a, a full-frame picture",
  // The placement length before the tempo is known (build ends it on the last beat it reaches).
  timing: (input) => ({ length: round((input.beats ?? 8) * (input.every ?? 0.5), 3) }),
  build(ctx, input) {
    const layer = ctx.layer(input.layer, "layer");
    const every = input.every ?? (ctx.bpm ? 60 / ctx.bpm : null);
    if (!every) throw new Error("hue-cycle: this project has no tempo (detect_beats or fit_music sets one); give every (seconds between changes).");
    const hues = input.hues && input.hues !== "auto" ? input.hues : autoHues(ctx.style?.colors);
    const beats = input.beats ?? 8;
    const step = ctx.reduced ? 2 : 1;
    if (ctx.reduced) ctx.note("hue-cycle: one change every 2 beats in reduced motion");
    const t = ctx.start;
    const end = Math.min(ctx.sceneDuration, t + beats * every);
    const mix = round(input.strength ?? 0.85, 3);
    let shown = 0;
    for (let beat = 0; beat < beats; beat += step) {
      const start = t + beat * every;
      if (start >= end - 1e-6) break;
      const color = hues[shown % hues.length];
      const to = { colorize: true, tint: color, mix };
      ctx.animate(layer.id, `hue-${shown + 1}`, effect({ name: `Hue ${shown + 1} ${color}`, effect: "hue-saturation", start, duration: Math.min(end, start + step * every) - start, easing: [0, 0, 1, 1], from: to, to, keepStill: "off" }));
      shown += 1;
    }
    ctx.note(`hue-cycle: ${shown} hues, one every ${round(every * step, 3)} s (${hues.join(", ")})`);
    return { end: round(end), tags: hueCycle.tags };
  },
};
