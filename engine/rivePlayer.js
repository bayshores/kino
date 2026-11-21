// The script layer that plays a Rive file (.riv): kino's own module for the bundled Rive player
// (engine/scriptLayer.js RIVE_LIBRARY), so an agent writes no Rive code. A project import of a
// .riv answers with riveLayerOp as its next call. Plain JavaScript shared by the server and the
// dashboard: no Node or DOM APIs (the module text runs only in the script layer's sandbox).

import { RIVE_LIBRARY } from "./scriptLayer.js";

export const RIVE_FITS = Object.freeze(["contain", "cover", "fill"]);

/** The player's inputs: the file, which artboard and animation, how fast, how it fills the layer. */
export const RIVE_PLAYER_INPUTS = Object.freeze([
  { key: "file", type: "rive", label: "Rive file" },
  { key: "artboard", type: "text", label: "Artboard (empty: the file's default)" },
  { key: "animation", type: "text", label: "Animation or state machine (empty: the first)" },
  { key: "speed", type: "number", min: 0, max: 4, step: 0.05, label: "Speed" },
  { key: "fit", type: "select", options: [...RIVE_FITS], label: "Fit" },
]);

// A timeline animation seeks straight to the frame's time. A state machine runs from its start in
// steps of 1/120 s (forward from the last frame, from the start again after a step back), so the
// same time always gives the same picture. A name that is not in the file fails with the names
// it has; a picture or font the file would download fails with the fix.
export const RIVE_PLAYER_SCRIPT = `import RiveCanvas from "${RIVE_LIBRARY}";

const STEP = 1 / 120;

export default async function setup(layer) {
  if (!layer.models.file) throw new Error("the file input is empty: give values.file a .riv src (/api/media/<id>.riv)");
  const rive = await RiveCanvas();
  const outside = [];
  const loader = new rive.CustomFileAssetLoader({ loadContents(asset, bytes) {
    if (!bytes || !bytes.length) outside.push(asset.name);
    return false;
  } });
  const file = await rive.load(new Uint8Array(layer.models.file), loader, false);
  if (outside.length) throw new Error("this .riv loads " + outside.join(", ") + " from outside the file; in Rive, export it again with its pictures and fonts embedded");
  const renderer = rive.makeRenderer(layer.canvas);
  const fits = { contain: rive.Fit.contain, cover: rive.Fit.cover, fill: rive.Fit.fill };
  const names = (count, at) => Array.from({ length: count }, (_, index) => at(index).name);
  const quoted = (list) => list.length ? list.map((name) => JSON.stringify(name)).join(", ") : "none";
  let shown = null;

  function release() {
    if (!shown) return;
    shown.player?.delete();
    shown.artboard.delete();
    shown = null;
  }

  function pick(artboardName, animationName) {
    release();
    let artboard = null;
    try { artboard = artboardName ? file.artboardByName(artboardName) : file.defaultArtboard(); } catch { artboard = null; }
    if (!artboard) {
      const all = [];
      for (let index = 0; index < file.artboardCount(); index += 1) {
        const other = file.artboardByIndex(index);
        all.push(other.name);
        other.delete();
      }
      throw new Error("this .riv has no artboard " + JSON.stringify(artboardName) + "; its artboards: " + quoted(all));
    }
    const animations = names(artboard.animationCount(), (index) => artboard.animationByIndex(index));
    const machines = names(artboard.stateMachineCount(), (index) => artboard.stateMachineByIndex(index));
    let player = null, machine = false;
    if (animationName ? animations.includes(animationName) : animations.length) {
      player = new rive.LinearAnimationInstance(artboard.animationByName(animationName || animations[0]), artboard);
    } else if (animationName ? machines.includes(animationName) : machines.length) {
      player = new rive.StateMachineInstance(artboard.stateMachineByName(animationName || machines[0]), artboard);
      machine = true;
    } else if (animationName) {
      const named = artboard.name;
      artboard.delete();
      throw new Error("artboard " + JSON.stringify(named) + " has no animation or state machine " + JSON.stringify(animationName) + "; its animations: " + quoted(animations) + "; its state machines: " + quoted(machines));
    }
    shown = { key: artboardName + "\\n" + animationName, artboard, player, machine, start: player && !machine ? player.time : 0, steps: 0 };
    if (machine) player.advance(0);
    artboard.advance(0);
  }

  function seek(time) {
    const { artboard, player } = shown;
    if (!player) return;
    if (!shown.machine) {
      player.time = shown.start;
      player.advance(time);
      player.apply(1);
      artboard.advance(0);
      return;
    }
    const steps = Math.round(time / STEP);
    if (steps < shown.steps) pick(...shown.key.split("\\n"));
    while (shown.steps < steps) {
      shown.player.advance(STEP);
      shown.artboard.advance(STEP);
      shown.steps += 1;
    }
  }

  return function draw(frame) {
    const values = frame.values;
    const key = values.artboard + "\\n" + values.animation;
    if (!shown || shown.key !== key) pick(values.artboard, values.animation);
    seek(Math.max(0, frame.time * values.speed));
    renderer.clear();
    renderer.save();
    // In layer pixels: kino has already scaled the canvas by the pixel ratio for this draw.
    renderer.align(fits[values.fit] ?? rive.Fit.contain, rive.Alignment.center,
      { minX: 0, minY: 0, maxX: layer.width, maxY: layer.height }, shown.artboard.bounds);
    shown.artboard.draw(renderer);
    renderer.restore();
    renderer.flush();
    rive.resolveAnimationFrame();
  };
}
`;

/**
 * An add_layer op for a script layer that plays the imported .riv at `src` (/api/media/<id>.riv):
 * the default artboard's first animation at normal speed, contained in the layer.
 */
export function riveLayerOp(src, { name = "rive", width = 1920, height = 1080 } = {}) {
  return {
    op: "add_layer", layerType: "script", name,
    properties: {
      x: 0, y: 0, width, height, script: RIVE_PLAYER_SCRIPT,
      inputs: RIVE_PLAYER_INPUTS.map((input) => ({ ...input, ...(input.options ? { options: [...input.options] } : {}) })),
      values: { file: src, artboard: "", animation: "", speed: 1, fit: "contain" },
    },
  };
}
