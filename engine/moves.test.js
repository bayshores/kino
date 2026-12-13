// Unit tests for the moves library (engine/blocks/move.js and engine/blocks/moves/): every move is
// described for the library with technique tags and a runnable example; readMoveInput refuses
// bad fields with a plain answer; runMove is deterministic for a seed, works at 16:9 and 9:16
// and in reduced motion; placeMove and removeMove put a move in and take it out again exactly;
// caption-words groups fast words so every group can be read. The gates on rendered pixels are
// in backend/agent-moves.test.mjs (a sample) and tests/moves-gate.mjs (by hand).
import assert from "node:assert/strict";
import test from "node:test";
import { createLayer, createScene } from "./model.js";
import { defaultFonts } from "./fonts.js";
import { styleFor } from "./blocks/looks.js";
import { placeMove, readMoveInput, removeMove, runMove } from "./blocks/move.js";
import { applyOperations } from "./operations.js";
import { evaluateLayer, presetAnimation, volumeAt } from "./animation.js";
import { layoutText } from "./textLayout.js";
import { MOVES, MOVE_NAMES, moveOf } from "./blocks/moves/index.js";
import { captionGroups, wordKeys } from "./blocks/moves/type.js";
import { textAnimationPlan, textAnimationUnitState } from "./textAnimation.js";
import { DETECTABLE_TAGS, TECHNIQUE_TAGS } from "./techniques.js";
import { kinoTimeline } from "./quality/kinoTimeline.js";
import { techniquesUsed } from "./quality/techniques.js";
import { sameMotion } from "./quality/rules/motion.js";
import { flashCandidates } from "./quality/pixels.js";
import { runQuality } from "./quality/index.js";
import { createDocument, parseDocument } from "./model.js";
import { rampTimes } from "./blocks/moves/roll.js";
import { recolorSplit } from "./blocks/moves/impact.js";
import { hide as hideAt } from "./blocks/moves/kit.js";
import { frameTransform } from "./camera.js";
import { homeCamera } from "./blocks/moves/plane.js";
import { groupLayers } from "./grouping.js";
import { compactRecording } from "./recording.js";
import { worldMatrix, point } from "./geometry.js";
import { mediaFrameState } from "./playback.js";
import { exposureTable } from "./effects/colorUtility.js";
import { visibleByOperations } from "./visibilityOps.js";
import { animationPartners } from "./animationPartners.js";
import { faceCover } from "./blocks/moves/wordPanel.js";
import { effectsAt } from "./effects/animation.js";

const round3 = (value) => Math.round(value * 1000) / 1000;

const VOCABULARY = new Set(TECHNIQUE_TAGS);
// The moves whose library example runs as is (impact-accent needs a measured cue: its own test below).
const SWEPT = MOVE_NAMES.filter((name) => !MOVES[name].needsCue);

const PICTURES = {
  "screen-a": { id: "screen-a.png", src: "/api/media/screen-a.png", width: 720, height: 1564, name: "screen-a" },
  "screen-b": { id: "screen-b.png", src: "/api/media/screen-b.png", width: 720, height: 1564, name: "screen-b" },
  "screen-c": { id: "screen-c.png", src: "/api/media/screen-c.png", width: 720, height: 1564, name: "screen-c" },
  logo: { id: "logo.png", src: "/api/media/logo.png", width: 512, height: 512, name: "logo" },
};
const media = (ref) => {
  if (!PICTURES[ref]) throw new Error(`No picture ${ref}.`);
  return PICTURES[ref];
};

// The clip is a screen recording too (screen-recording's example): a pointer slide and one click.
const CLIP_RECORDING = compactRecording({ frame: { width: 1600, height: 900 }, scale: 1, duration: 8, cursors: { c1: { shape: "arrow" } } }, [
  { t: 0, type: "move", x: 300, y: 300, cursor: "c1" }, { t: 0.8, type: "move", x: 900, y: 500, cursor: "c1" },
  { t: 1, type: "down", x: 900, y: 500, button: "left", clicks: 1, source: "agent" }, { t: 1.08, type: "up", x: 900, y: 500, button: "left", source: "agent" },
]);

/** A scene with the layers the library examples name: a clip under two full-frame shots, and a phone. */
function sceneFor(width, height, duration = 5) {
  const phoneHeight = Math.round(height * 0.62);
  const phoneWidth = Math.round(phoneHeight * 720 / 1564);
  return createScene({ id: "s", name: "Scene", width, height, duration, layers: [
    createLayer("video", { id: "clip", name: "clip", src: "/api/media/clip.mp4", x: 0, y: 0, width, height, mediaSourceDuration: 8, mediaFreeze: "none", recording: CLIP_RECORDING }),
    createLayer("image", { id: "shot-b", name: "shot-b", src: "/api/media/wall.png", x: 0, y: 0, width, height }),
    createLayer("image", { id: "shot-a", name: "shot-a", src: "/api/media/street.png", x: 0, y: 0, width, height }),
    createLayer("image", { id: "phone", name: "phone", src: "/api/media/phone.png", x: Math.round((width - phoneWidth) / 2), y: Math.round((height - phoneHeight) / 2), width: phoneWidth, height: phoneHeight }),
    createLayer("path", { id: "underline", name: "underline", x: width * 0.3, y: height * 0.6, width: width * 0.4, height: 40, path: "M0 20 C200 0 400 40 600 20", fillEnabled: false, stroke: "#ffffff", strokeWidth: 8 }),
    // carry's example carries this card into the phone's screen.
    createLayer("rectangle", { id: "app-card", name: "app-card", x: width * 0.08, y: height * 0.1, width: width * 0.3, height: width * 0.18, radius: 32, fill: "#2A2D33" }),
    // type-on's example types this prompt into its box.
    createLayer("rectangle", { id: "prompt-field", name: "prompt-field", x: width * 0.1, y: height * 0.45, width: width * 0.25, height: 110, radius: 26, fill: "#1A1D22" }),
    createLayer("text", { id: "prompt", name: "prompt", x: width * 0.1 + 40, y: height * 0.45 + 28, width: 400, height: 56, text: "Find issues with loading", fontSize: 44, textResize: "width-height", textAlign: "left", fill: "#EDEEF0", role: "ui" }),
  ] });
}

/** Runs a move's library example on a scene, like the move op does (at defaults to 0.3). */
function runExample(name, scene, { reduced = false, seed = 1 } = {}) {
  const definition = MOVES[name];
  const { at = 0.3, dur = null, ...fields } = definition.example;
  const frame = { width: scene.width, height: scene.height };
  return runMove(definition, {
    id: name, input: readMoveInput(definition, fields), scene, style: styleFor({ look: "crisp", frame }), fonts: defaultFonts,
    start: at, dur, media, logo: { media: PICTURES.logo }, reduced, seed,
  });
}

test("every move is described for the library with tags from the vocabulary and an example", () => {
  assert.equal(MOVE_NAMES.length, 63);
  for (const name of MOVE_NAMES) {
    const move = MOVES[name];
    assert.equal(move.name, name);
    for (const key of ["about", "fits", "setup"]) assert.ok(typeof move[key] === "string" && move[key].length > 3, `${name} has ${key}`);
    assert.ok(move.tags.length >= 1);
    for (const tag of move.tags) assert.ok(VOCABULARY.has(tag), `${name}: ${tag} is in the technique vocabulary`);
    for (const [key, field] of Object.entries(move.fields)) assert.ok(field.about, `${name}.${key} says what it is`);
    assert.ok(move.example && typeof move.example === "object");
    if (move.needsAt) assert.equal(typeof move.example.at, move.needsCue ? "string" : "number", `${name}'s example gives at`);
  }
  assert.throws(() => moveOf("zoom-thru"), /zoom-through/);
});

test("backdrop-flash puts a color field between the clip and its cut-out on the on frames, rims the subject and punches both", () => {
  const scene = sceneFor(1920, 1080);
  const clip = scene.layers.find((layer) => layer.id === "clip");
  clip.animations = [{ id: "grade", kind: "effect", effect: "tritone", start: 0, duration: 5, to: { midtoneColor: "#2FA866" } }];
  scene.layers.splice(1, 0, createLayer("video", { ...clip, id: "clip-subject", name: "clip-subject", cutoutOf: "clip", animations: [] }));
  const definition = MOVES["backdrop-flash"];
  const made = runMove(definition, { id: "flash", input: readMoveInput(definition, { layer: "clip", subject: "clip-subject" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media });
  const field = made.added[0];
  assert.deepEqual(field.place, { below: "clip-subject" });
  // The grade's hue (147°) turned -35°: the study's green field.
  assert.equal(field.layer.fill.stops[1].color, "#35DE1B");
  const at = (time) => visibleByOperations(field.layer.animations, time);
  assert.deepEqual([0.99, 1.01, 1.05, 1.08, 1.12, 1.14].map(at), [false, true, true, false, true, false]);
  assert.ok(field.layer.animations.some((animation) => animation.effect === "streaks"));
  assert.equal(made.animations.filter((entry) => entry.animation.effect === "rim-light").length, 2);
  // tone "field": the subject's tritone on each run of on frames, its colors turned from the field's hue.
  assert.deepEqual(made.animations.filter((entry) => entry.animation.effect === "tritone").map((entry) => [entry.layerId, entry.animation.to.highlightColor]), [["clip-subject", "#F5FFB8"], ["clip-subject", "#F5FFB8"]]);
  assert.deepEqual(made.animations.filter((entry) => entry.animation.name.startsWith("Flash punch x")).map((entry) => [entry.layerId, entry.animation.to.scaleX]), [["clip", 1.06], ["clip-subject", 1.06]]);
  assert.equal(made.end, 1.133);
  // A cut-out the agent made stays on screen; one kino made for the flash shows on its frames only.
  const subjectAt = (result) => (time) => visibleByOperations(result.animations.filter((entry) => entry.layerId === "clip-subject").map((entry) => entry.animation), time);
  assert.deepEqual([0.99, 1.08, 1.5].map(subjectAt(made)), [true, true, true]);
  scene.layers[1].cutoutFor = "backdrop-flash";
  const own = runMove(definition, { id: "flash", input: readMoveInput(definition, { layer: "clip", subject: "clip-subject" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media });
  assert.deepEqual([0.99, 1.01, 1.05, 1.08, 1.12, 1.14].map(subjectAt(own)), [false, true, true, false, true, false]);
  // tone "own" on kino's cut-out (made without the clip's one-hue grade) puts the clip's grade back on the flash frames.
  const kept = runMove(definition, { id: "flash", input: readMoveInput(definition, { layer: "clip", subject: "clip-subject", tone: "own" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media });
  assert.deepEqual(kept.animations.filter((entry) => entry.animation.effect === "tritone").map((entry) => [entry.animation.to.midtoneColor, entry.animation.start]), [["#2FA866", 1], ["#2FA866", 1.1]]);
  assert.throws(() => readMoveInput(definition, { layer: "clip", frames: [1, 2] }), /1 \(on\) and 0 \(off\)/);
  assert.equal(readMoveInput(definition, { layer: "clip", color: "auto" }).color, "auto");
});

test("energy-aura puts rising rim-light copies of the cut-out in an add group on twos behind the subject", () => {
  const scene = sceneFor(1920, 1080);
  const clip = scene.layers.find((layer) => layer.id === "clip");
  clip.animations = [{ id: "grade", kind: "effect", effect: "tritone", start: 0, duration: 5, to: { midtoneColor: "#2FA866" } }];
  scene.layers.splice(1, 0, createLayer("video", { ...clip, id: "clip-subject", name: "clip-subject", cutoutOf: "clip", cutoutFor: "energy-aura", animations: [] }));
  const definition = MOVES["energy-aura"];
  const made = runMove(definition, { id: "aura", input: readMoveInput(definition, { layer: "clip", subject: "clip-subject" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media });
  const group = made.added.find((entry) => entry.layer.type === "group");
  assert.deepEqual(group.place, { below: "clip-subject" });
  assert.equal(group.layer.blendMode, "add");
  assert.equal(group.layer.frameRate, 12);
  const tongues = made.added.filter((entry) => entry.layer.parentId === group.layer.id).map((entry) => entry.layer);
  assert.equal(tongues.length, 4);
  for (const tongue of tongues) {
    assert.equal(tongue.volume, 0);
    const ring = tongue.animations.find((animation) => animation.effect === "rim-light");
    // color auto: the grade's hue (147°), bright; the ring alone, outside the outline.
    assert.deepEqual([ring.to.color, ring.to.lightOnly, ring.to.edge, ring.to.style], ["#25F483", true, "outside", "lobes"]);
  }
  // The first copy stays on the outline; the others climb and fade.
  assert.equal(tongues[0].animations.some((animation) => animation.name === "Energy rise"), false);
  const rise = tongues[1].animations.find((animation) => animation.name === "Energy rise");
  assert.ok(rise.to.y < rise.from.y && rise.to.opacity < rise.from.opacity);
  // kino's own cut-out shows only during the aura, with spill and the clip's grade.
  const subjectAt = (time) => visibleByOperations(made.animations.filter((entry) => entry.layerId === "clip-subject").map((entry) => entry.animation), time);
  assert.deepEqual([0.9, 1.5, 3.1].map(subjectAt), [false, true, false]);
  assert.deepEqual(made.animations.filter((entry) => entry.layerId === "clip-subject" && entry.animation.kind === "effect").map((entry) => entry.animation.effect), ["rim-light", "tritone"]);
  assert.ok(made.added.some((entry) => entry.layer.animations.some((animation) => animation.effect === "embers")));
  assert.equal(made.end, 3);
  // smoke: slower, no embers, on threes; reduced motion: one copy on the outline only.
  const smoke = runMove(definition, { id: "aura", input: readMoveInput(definition, { layer: "clip", subject: "clip-subject", style: "smoke" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media });
  assert.equal(smoke.added.find((entry) => entry.layer.type === "group").layer.frameRate, 8);
  assert.equal(smoke.added.some((entry) => entry.layer.animations.some((animation) => animation.effect === "embers")), false);
  const calm = runMove(definition, { id: "aura", input: readMoveInput(definition, { layer: "clip", subject: "clip-subject" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media, reduced: true });
  assert.equal(calm.added.filter((entry) => entry.layer.parentId).length, 1);
  // The clip and its cut-out inside a camera group (frame's <layer>-camera, dm3 run b): the aura
  // works on them as themselves, its group and embers go in that camera group.
  const camera = createLayer("group", { id: "clip-camera", name: "clip-camera", x: 0, y: 0, width: 1920, height: 1080 });
  scene.layers.splice(0, 0, camera);
  for (const layer of scene.layers) if (layer.id === "clip" || layer.id === "clip-subject") layer.parentId = "clip-camera";
  const grouped = runMove(definition, { id: "aura", input: readMoveInput(definition, { layer: "clip-subject" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media });
  assert.deepEqual(grouped.added.filter((entry) => !entry.layer.parentId?.startsWith("aura")).map((entry) => [entry.layer.type, entry.layer.parentId]), [["group", "clip-camera"], ["rectangle", "clip-camera"]]);
  assert.ok(grouped.animations.some((entry) => entry.layerId === "clip-subject" && entry.animation.effect === "rim-light"));
  // The clip and its cut-out given as layer and subject, in reduced motion: the group and embers go in the camera group too.
  const both = runMove(definition, { id: "aura", input: readMoveInput(definition, { layer: "clip", subject: "clip-subject" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media, reduced: true });
  assert.deepEqual(both.added.filter((entry) => !entry.layer.parentId?.startsWith("aura")).map((entry) => [entry.layer.type, entry.layer.parentId]), [["group", "clip-camera"], ["rectangle", "clip-camera"]]);
});

test("impact-silhouette draws plate, rays, ticks, lines and the inked cut-out for its frames, prints the matte's facts and offers a figure frame; flashing passes", async () => {
  const scene = sceneFor(1920, 1080);
  const clip = scene.layers.find((layer) => layer.id === "clip");
  Object.assign(clip, { mediaStart: 0, mediaDuration: 3 });
  // A stubbed matte: at 1 s a slab (60% straight outline, no face inside), at 1.5 s a figure with the face in its box.
  scene.layers.splice(1, 0, createLayer("video", { ...clip, id: "clip-subject", name: "clip-subject", cutoutOf: "clip", cutoutFor: "impact-silhouette", animations: [],
    subjectBox: [0.3, 0.1, 0.7, 1], subjectPath: [[1, 0.1, 0.5, 0.9, 1], [1.2, 0.1, 0.3, 0.9, 0.8], [1.5, 0.4, 0.1, 0.6, 0.9]], subjectShapes: [[1, 0.4, 0.6], [1.5, 0.12, 0.08]] }));
  // At 1 s the face is above the slab's box; at 1.5 s inside the figure's box.
  const samples = () => [{ t: 1.5, faces: [[0.45, 0.15, 0.1, 0.12]] }, { t: 1, faces: [[0.45, 0.15, 0.1, 0.12]] }];
  const definition = MOVES["impact-silhouette"];
  const style = styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } });
  const run = (fields, start, extra = {}) => runMove(definition, { id: "imp", input: readMoveInput(definition, { layer: "clip", subject: "clip-subject", ...fields }), scene, style, fonts: defaultFonts, start, media, samples, seed: 4, ...extra });
  const made = run({ ticks: 24, lines: 10, ink: "#FFFFFF", plate: "#000000" }, 1);
  assert.deepEqual(made.added.map((entry) => [entry.layer.type, entry.layer.name]), [["rectangle", "imp-plate"], ["path", "imp-rays"], ["path", "imp-ticks"], ["path", "imp-lines"], ["video", "imp-silhouette"]]);
  assert.deepEqual(made.added[0].place, { above: "clip-subject" });
  assert.equal(made.end, 1.067);
  for (const entry of made.added) assert.deepEqual([0.99, 1, 1.05, 1.07].map((time) => visibleByOperations(entry.layer.animations, time)), [false, true, true, false]);
  assert.equal((made.added[1].layer.path.match(/M/g) ?? []).length, 12);
  assert.equal((made.added[2].layer.path.match(/M/g) ?? []).length, 24);
  const ink = made.added[4].layer.animations.find((animation) => animation.effect === "duotone");
  assert.deepEqual([ink.to.shadowColor, ink.to.highlightColor, made.added[4].layer.volume], ["#FFFFFF", "#FFFFFF", 0]);
  const notes = made.notes.join("; ");
  assert.match(notes, /matte at 1 s: covers 40% of the frame, head box inside: no \(face scan\), outline on the frame edge or a straight line: 60%: does not read as a figure \(a straight edge/);
  assert.match(notes, /nearest time in this shot that reads as a figure: 1\.5 s .*head box inside: yes \(face scan\).*: at:1\.5/);
  assert.match(notes, /12 rays to 0\.45 of the shorter side \(default count and length: starting guesses\)/);
  assert.match(notes, /silhouette in the ink on 2 of 2 frames at 30 fps, 2 of 2 frames at 25 fps, 2 of 2 frames at 24 fps \(render frame times\)/);
  // Drawn footage: no face found is not "no head" (the shape decides), and a pose head counts.
  const drawn = (rows) => run({}, 1.5, { samples: () => rows }).notes.join("; ");
  assert.match(drawn([{ t: 1.5, faces: [] }]), /head box inside: none marked or found near .*: reads as a figure/);
  assert.match(drawn([{ t: 1.5, faces: [], people: [{ headBox: [0.45, 0.15, 0.1, 0.12] }] }]), /head box inside: yes \(pose scan\)/);
  assert.match(notes, /speed lines at -90°: the subject's box moved/);
  // The same seed draws the same rays; at 1.5 s the matte reads as a figure; near the shot's cut the frames end on it.
  assert.equal(run({}, 1, {}).added[1].layer.path, run({}, 1, {}).added[1].layer.path);
  assert.match(run({}, 1.5).notes.join("; "), /matte at 1\.5 s: .*: reads as a figure/);
  const late = run({ frames: 4 }, 2.94);
  assert.equal(late.end, 2.973);
  assert.match(late.notes.join("; "), /frames 1 \(asked 4\): clip cuts at 3 s/);
  // Reduced motion: the shot holds its frame, nothing is added.
  const calm = run({}, 1, { reduced: true });
  assert.equal(calm.added.length, 0);
  assert.deepEqual(calm.animations.filter((entry) => entry.layerId === "clip").map((entry) => entry.animation.to.speed), [0, 1]);
  // A shown cut-out the agent made holds with the clip, so the two stay in step.
  const shown = structuredClone(scene);
  delete shown.layers[1].cutoutFor;
  const both = runMove(definition, { id: "imp", input: readMoveInput(definition, { layer: "clip", subject: "clip-subject" }), scene: shown, style, fonts: defaultFonts, start: 1, media, samples, seed: 4, reduced: true });
  assert.deepEqual(both.animations.filter((entry) => entry.animation.to?.speed !== undefined).map((entry) => [entry.layerId, entry.animation.to.speed]), [["clip", 0], ["clip", 1], ["clip-subject", 0], ["clip-subject", 1]]);
  // The built scene passes the flashing check (plate and parts on for 2 frames: one flash).
  const placed = sceneFor(1920, 1080);
  placed.layers.splice(1, 0, structuredClone(scene.layers[1]));
  placeMove(placed, { id: "imp", name: "impact-silhouette", settings: {} }, made);
  const model = kinoTimeline(parseDocument(createDocument({ id: "d", name: "impact", scenes: [placed] })), "s", { fonts: defaultFonts });
  assert.deepEqual(flashCandidates(model), []);
  const { findings } = await runQuality(model, { codes: ["flashing"], pixels: false });
  assert.deepEqual(findings, []);
});

test("matteShape measures cover and the straight share of the outline: a slab on the frame's bottom is straight, a figure is not", async () => {
  const { matteShape } = await import("./blocks/moves/silhouette.js");
  const width = 40, height = 40;
  const draw = (inside) => Uint8Array.from({ length: width * height }, (_, index) => (inside(index % width, Math.floor(index / width)) ? 255 : 0));
  const slab = matteShape(draw((x, y) => y >= 24), width, height);
  assert.equal(slab.cover, 0.4);
  assert.equal(slab.straight, 1);
  const figure = matteShape(draw((x, y) => (x - 20) ** 2 / 36 + (y - 20) ** 2 / 196 <= 1 || (x - 20) ** 2 + (y - 5) ** 2 <= 9), width, height);
  assert.ok(figure.straight < 0.2, `figure straight ${figure.straight}`);
  assert.equal(matteShape(new Uint8Array(width * height), width, height), null);
});

test("impact-silhouette renders: the cut-out flat white on a black plate for its frames, the shot's own picture before and after", async () => {
  const { Resvg } = await import("@resvg/resvg-js");
  const { renderSceneSvg } = await import("./render.js");
  const W = 160, H = 90;
  const png = (svg) => `data:image/png;base64,${Buffer.from(new Resvg(svg).render().asPng()).toString("base64")}`;
  const figure = '<ellipse cx="80" cy="55" rx="14" ry="30" fill="#3A2A20"/><circle cx="80" cy="20" r="9" fill="#C89A80"/>';
  const shot = png(`<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}"><rect width="${W}" height="${H}" fill="#4F7A9C"/><rect y="60" width="${W}" height="30" fill="#8A8F80"/>${figure}</svg>`);
  const cut = png(`<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}">${figure}</svg>`);
  // A picture's cut-out keeps one shape row (time 0), read at any time.
  const scene = createScene({ id: "s", width: W, height: H, duration: 2, layers: [
    createLayer("image", { id: "shot", name: "shot", src: shot, x: 0, y: 0, width: W, height: H }),
    createLayer("image", { id: "fig", name: "fig", src: cut, x: 0, y: 0, width: W, height: H, cutoutOf: "shot", subjectBox: [0.41, 0.12, 0.59, 0.95], subjectShapes: [[0, 0.09, 0.02]] }),
  ] });
  const definition = MOVES["impact-silhouette"];
  const made = runMove(definition, { id: "imp", input: readMoveInput(definition, { layer: "shot", subject: "fig", rays: 0, ink: "#FFFFFF", plate: "#000000" }), scene, style: styleFor({ look: "crisp", frame: { width: W, height: H } }), fonts: defaultFonts, start: 1, media, seed: 4 });
  assert.match(made.notes.join("; "), /matte at 1 s: covers 9% .*: reads as a figure/);
  const before = new Resvg(renderSceneSvg(scene, 1.02)).render().pixels;
  placeMove(scene, { id: "imp", name: "impact-silhouette", settings: {} }, made);
  const at = (data, x, y) => [...data.subarray((y * W + x) * 4, (y * W + x) * 4 + 3)];
  const hit = new Resvg(renderSceneSvg(scene, 1.02)).render().pixels;
  for (const [x, y] of [[80, 55], [80, 20]]) assert.deepEqual(at(hit, x, y), [255, 255, 255], `figure ${x},${y} is the ink`);
  // The first frame of a 30 fps render is sampled just below 1 s: the figure is the ink there too.
  const { exportFrameTime } = await import("./exportOptions.js");
  assert.ok(exportFrameTime(30, 30) < 1);
  const first = new Resvg(renderSceneSvg(scene, exportFrameTime(30, 30))).render().pixels;
  for (const [x, y] of [[80, 55], [80, 20]]) assert.deepEqual(at(first, x, y), [255, 255, 255], `first frame: figure ${x},${y} is the ink`);
  for (const [x, y] of [[2, 2], [10, 80], [150, 40]]) assert.deepEqual(at(hit, x, y), [0, 0, 0], `${x},${y} off the figure is the plate`);
  // Every pixel is ink or plate (edges blend the two): no picture shows through.
  let mixed = 0;
  for (let index = 0; index < W * H; index += 1) { const [r, g, b] = at(hit, index % W, Math.floor(index / W)); if (Math.max(r, g, b) - Math.min(r, g, b) > 6) mixed += 1; }
  assert.equal(mixed, 0);
  assert.deepEqual(new Resvg(renderSceneSvg(scene, 1.1)).render().pixels, new Resvg(renderSceneSvg(createScene({ ...scene, layers: scene.layers.slice(0, 2).map((layer) => ({ ...layer, animations: [] })) }), 1.1)).render().pixels);
  assert.notDeepEqual(at(before, 80, 55), [255, 255, 255]);
});

test("align puts a move's span starting at, centered on or ending at its at (FilmCraft start_for)", () => {
  const scene = sceneFor(1920, 1080);
  const run = (align) => runMove(MOVES.flash, { id: "flash", input: readMoveInput(MOVES.flash, { from: "shot-a", to: "shot-b" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 2, dur: 0.4, align, media });
  assert.deepEqual(["start", "center", "end"].map((align) => run(align).start), [2, 1.8, 1.6]);
  assert.throws(() => runMove(MOVES.flash, { id: "flash", input: readMoveInput(MOVES.flash, { from: "shot-a", to: "shot-b" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 0.1, dur: 0.4, align: "end", media }), /would start at -0.3 s/);
});

test("align land puts a move's landing point on its hit: a punch-in's snap ends there, a flash peaks there; start starts on it", () => {
  const style = styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } });
  const placed = (name, fields, align, at = 2) => {
    const scene = sceneFor(1920, 1080);
    const made = runMove(MOVES[name], { id: name, input: readMoveInput(MOVES[name], fields), scene, style, fonts: defaultFonts, start: at, align, media });
    placeMove(scene, { id: name, name, settings: {} }, made);
    return { made, layer: (id) => scene.layers.find((layer) => layer.id === id) };
  };
  const land = placed("punch-in", { layer: "shot-a", scale: 1.2 }, "land");
  assert.deepEqual([land.made.start, land.made.landing.offset], [1.9, 0.1]);
  assert.equal(evaluateLayer(land.layer("shot-a"), 2).scaleX, 1.2);
  const start = placed("punch-in", { layer: "shot-a", scale: 1.2 }, "start");
  assert.equal(start.made.start, 2);
  assert.equal(evaluateLayer(start.layer("shot-a"), 2).scaleX, 1);
  const flash = placed("flash", { from: "shot-a", to: "shot-b" }, "land");
  assert.equal(flash.made.start, 1.895);
  assert.equal(evaluateLayer(flash.layer("flash-flash"), 2).opacity, 1);
  // No room before the scene's start: the flash is shortened so it still peaks on the hit.
  const early = placed("flash", { from: "shot-a", to: "shot-b" }, "land", 0.07);
  assert.deepEqual([early.made.start, early.made.landing.shortened], [0, true]);
  assert.match(early.made.notes.join("; "), /shortened from 0.3 s to 0.2 s/);
});

test("flash frames:1 is one flat frame with the cut under it; four of them close together are one run for the flashing check", () => {
  const scene = sceneFor(1920, 1080);
  const style = styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } });
  const flat = (id, at, fields = {}, into = scene) => runMove(MOVES.flash, { id, input: readMoveInput(MOVES.flash, { from: "shot-a", to: "shot-b", frames: 1, ...fields }), scene: into, style, fonts: defaultFonts, start: at, media });
  const one = flat("flash1", 2);
  assert.equal(one.end, 2.033);
  const placed = sceneFor(1920, 1080);
  placeMove(placed, { id: "flash1", name: "flash", settings: {} }, one);
  const seen = (id, time) => {
    const layer = placed.layers.find((entry) => entry.id === id);
    return visibleByOperations(layer.animations, time) ? evaluateLayer(layer, time).opacity : 0;
  };
  assert.deepEqual([1.967, 2, 2.033].map((time) => seen("flash1-flash", time)), [0, 1, 0]);
  assert.deepEqual([1.967, 2].map((time) => seen("shot-b", time)), [0, 1]);
  assert.deepEqual([2, 2.033].map((time) => seen("shot-a", time)), [1, 0]);
  assert.match(one.notes.join("; "), /1 flat frame at 2 s \(#FFFFFF\), the cut under it; flash frames within 1 s: 1 \(the flashing check allows 3 a second\)/);
  // A full-frame plate that comes on 0.5 s before and stays (a backdrop) is not a flash frame.
  const backed = sceneFor(1920, 1080);
  backed.layers.unshift(createLayer("rectangle", { id: "backdrop", name: "backdrop", x: 0, y: 0, width: 1920, height: 1080, fill: "#202020", animations: [{ id: "backdrop.show", name: "Show", kind: "show", start: 1.5 }] }));
  assert.match(flat("flash0", 2, {}, backed).notes.join("; "), /flash frames within 1 s: 1 \(/);
  // Four, 0.2 s apart: the receipt counts them, and each layer alone is under the rate but together they are a candidate.
  const four = sceneFor(1920, 1080);
  const last = [1.4, 1.6, 1.8, 2].map((at, index) => {
    const made = flat(`flash${index + 1}`, at);
    placeMove(four, { id: `flash${index + 1}`, name: "flash", settings: {} }, made);
    return made;
  });
  const alone = flat("flash5", 2.2, {}, four);
  assert.match(alone.notes.join("; "), /flash frames within 1 s: 5 \(1\.4, 1\.6, 1\.8, 2, 2\.2\), more than the 3 a second/);
  assert.equal(last.length, 4);
  const model = kinoTimeline(parseDocument(createDocument({ id: "d", name: "flat", scenes: [four] })), "s", { fonts: defaultFonts });
  assert.equal(flashCandidates(model).length, 1);
  // Reduced motion is a plain cut; "auto" with no measured hue is white and says so.
  assert.match(flat("flash6", 3, { color: "auto" }).notes.join("; "), /color #FFFFFF: no hue measured on shot-b/);
  assert.match(runMove(MOVES.flash, { id: "flash7", input: readMoveInput(MOVES.flash, { from: "shot-a", to: "shot-b", frames: 1 }), scene, style, fonts: defaultFonts, start: 3, media, reduced: true }).notes.join("; "), /reduced motion, a plain cut/);
});

test("zoom-through runs from 0.3 s and parallax-stack from 0.5 s, the drift shrinking with the time; under that they say the shortest", () => {
  const scene = sceneFor(1920, 1080);
  const run = (name, fields, dur) => runMove(MOVES[name], { id: name, input: readMoveInput(MOVES[name], fields), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, dur, media, seed: 1 });
  const push = run("zoom-through", { from: "shot-a", to: "shot-b" }, 0.3).animations.find((entry) => entry.animation.id === "zoom-through.from-push").animation;
  assert.deepEqual([push.start, push.to.scaleX > 1, push.duration > 0.1], [1, true, true]);
  assert.throws(() => run("zoom-through", { from: "shot-a", to: "shot-b" }, 0.25), /zoom-through needs dur of at least 0.3 s/);
  // The near layer drifts 7% of the frame at 1.5 s or more, half of that at 0.75 s (the same speed),. Under the shortest, the refusal names it.
  const drift = (dur) => run("parallax-stack", { layers: ["shot-a", "phone"], direction: "left" }, dur).animations.find((entry) => entry.animation.id === "parallax-stack.layer2-drift").animation;
  const [full, half] = [drift(1.5), drift(0.75)].map((animation) => animation.from.x - animation.to.x);
  assert.ok(Math.abs(full - 134) <= 1 && Math.abs(half - 67) <= 1, `${full} and ${half} px`);
  assert.throws(() => run("parallax-stack", { layers: ["shot-a", "phone"] }, 0.4), /parallax-stack needs dur of at least 0.5 s/);
});

test("readMoveInput refuses missing, unknown-shaped and out-of-range fields", () => {
  const zoom = MOVES["zoom-through"];
  assert.throws(() => readMoveInput(zoom, { from: "shot-a" }), /to/);
  assert.throws(() => readMoveInput(zoom, { from: "shot-a", to: "shot-b", point: [10] }), /point/);
  assert.throws(() => readMoveInput(MOVES["caption-words"], { words: [{ text: "a", at: 0 }], text: "a b" }), /exactly one of words or text/);
  assert.throws(() => readMoveInput(MOVES["caption-words"], {}), /words or text/);
  assert.equal(readMoveInput(MOVES["caption-words"], { text: "a b", position: "center" }).position, "middle");
  assert.throws(() => readMoveInput(MOVES["rgb-split-hit"], { layer: "shot-a", strength: 3 }), /strength/);
  assert.throws(() => readMoveInput(MOVES["whip-pan"], { from: "shot-a", to: "shot-b", direction: "sideways" }), /direction/);
  assert.deepEqual(readMoveInput(zoom, { from: "shot-a", to: "shot-b" }).from, "shot-a");
});

test("a text card held to 6 s that a transition leaves at 1 s is untouched until the move starts, and its own hold is kept", () => {
  const card = createLayer("text", { id: "card", name: "card", x: 200, y: 400, width: 1200, height: 200, text: "Held words", fontSize: 120, animations: [{ id: "card.hide", kind: "hide", start: 6 }] });
  const scene = createScene({ id: "s", name: "Scene", width: 1920, height: 1080, duration: 8, layers: [
    createLayer("image", { id: "shot-b", name: "shot-b", src: "/api/media/wall.png", x: 0, y: 0, width: 1920, height: 1080 }), card] });
  let checked = 0;
  for (const name of SWEPT) {
    const definition = MOVES[name];
    if (!definition.fields.from || !definition.fields.to || ["smear", "shatter"].includes(name)) continue;
    const { at: _at, dur = null, ...fields } = definition.example;
    const made = runMove(definition, { id: name, input: readMoveInput(definition, { ...fields, from: "card", to: "shot-b" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, dur, media });
    const own = made.animations.filter((entry) => entry.layerId === "card").map((entry) => entry.animation);
    assert.ok(own.every((animation) => animation.start >= 1 - 1e-6), `${name}: nothing on the card starts before the move`);
    const drawn = { ...card, animations: [...card.animations, ...own] };
    const before = evaluateLayer(drawn, 0.95);
    assert.ok(before.visible && before.opacity === 1, `${name}: the card shows in full until the move starts`);
    assert.ok(!made.removed?.length, `${name}: the move removes none of the card's animations`);
    checked += 1;
  }
  assert.ok(checked >= 10, `${checked} transitions checked`);
  // The move starts at 5.5 s, before the card's own 6 s hold ends: the card stays until the move hides it.
  let late = 0;
  for (const name of SWEPT) {
    const definition = MOVES[name];
    if (!definition.fields.from || !definition.fields.to || ["smear", "shatter", "cursor"].includes(name)) continue;
    const { at: _at, dur = null, ...fields } = definition.example;
    const made = runMove(definition, { id: name, input: readMoveInput(definition, { ...fields, from: "card", to: "shot-b" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 5.5, dur, media });
    const own = made.animations.filter((entry) => entry.layerId === "card").map((entry) => entry.animation);
    const hides = own.filter((animation) => animation.kind === "hide").map((animation) => animation.start);
    if (!hides.length) continue;
    const drawn = [...card.animations, ...own];
    assert.ok(visibleByOperations(drawn, Math.max(...hides) - 0.02),`${name}: the card shows until the move hides it at ${Math.max(...hides)} s`);
    assert.ok(!visibleByOperations(drawn, Math.max(...hides) + 0.02), `${name}: and is gone after`);
    late += 1;
  }
  assert.ok(late >= 10, `${late} late transitions checked`);
});

test("a held card's keep follows its hold when it is edited later, its fade-out ends where the move hides it, and carry with toRect keeps the card to the carry's end", () => {
  const style = styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } });
  const fadeOut = { id: "card.out", name: "Fade out", kind: "out", start: 5.7, duration: 0.3, easing: [0.33, 0, 0.67, 1], unit: "layer", stagger: 0, order: "forward", from: { opacity: 1 }, to: { opacity: 0 } };
  const card = createLayer("text", { id: "card", name: "card", x: 200, y: 400, width: 1200, height: 200, text: "Held words", fontSize: 120, animations: [fadeOut, { id: "card.hide", kind: "hide", start: 6 }] });
  const scene = createScene({ id: "s", name: "Scene", width: 1920, height: 1080, duration: 8, layers: [
    createLayer("image", { id: "shot-b", name: "shot-b", src: "/api/media/wall.png", x: 0, y: 0, width: 1920, height: 1080 }), card] });
  const definition = MOVES["zoom-through"];
  const { at: _at, dur = null, ...fields } = definition.example;
  const made = runMove(definition, { id: "zt", input: readMoveInput(definition, { ...fields, from: "card", to: "shot-b" }), scene, style, fonts: defaultFonts, start: 5.5, dur, media });
  const own = made.animations.filter((entry) => entry.layerId === "card").map((entry) => entry.animation);
  const hideAt = own.find((animation) => animation.id === "zt.from-hide").start;
  const withHold = (start) => [...card.animations.map((animation) => (animation.id === "card.hide" ? { ...animation, start } : animation)), ...own];
  // The hold moves from 6 s to 5.8 s (still inside the move): the card shows until the move hides it.
  assert.ok(visibleByOperations(withHold(5.8), hideAt - 0.02) && !visibleByOperations(withHold(5.8), hideAt + 0.02), "an edited hold inside the move still keeps the card");
  // Shortened to 5 s, before the move: the card goes at 5 s and the old keep does not show it again.
  assert.ok(visibleByOperations(withHold(5), 4.95) && !visibleByOperations(withHold(5), 5.05) && !visibleByOperations(withHold(5), 5.9), "a hold shortened to before the move hides the card at its new second");
  // Lengthened past the move's hide: no show comes back after the move hides it.
  assert.ok(!visibleByOperations(withHold(hideAt + 1), hideAt + 0.5), "a hold past the move does not bring the card back");
  // A retime that moves the hold and the move 2 s earlier together keeps the card to the move's hide.
  const earlier = withHold(5.8).map((animation) => ({ ...animation, start: animation.start - 2 }));
  assert.ok(visibleByOperations(earlier, hideAt - 2.02) && !visibleByOperations(earlier, hideAt - 1.98), "a retimed move still keeps the card");
  // A copy with fresh animation IDs (duplicate_scene) keeps the card to the move's hide too.
  const copied = withHold(5.8).map((animation, index) => ({ ...animation, id: `copy-${index}` }));
  assert.ok(visibleByOperations(copied, hideAt - 0.02) && !visibleByOperations(copied, hideAt + 0.02), "a duplicated scene still keeps the card");
  // Its own fade-out (5.7 to 6 s) is held at full opacity until the move takes the card off: by the
  // move's own fade, or, for a move with none on the card, by the same fade played again ending at its hide.
  let waits = 0;
  let replays = 0;
  for (const name of SWEPT) {
    const other = MOVES[name];
    if (!other.fields.from || !other.fields.to || ["smear", "shatter", "cursor"].includes(name)) continue;
    const { at: _start, dur: length = null, ...rest } = other.example;
    const run = runMove(other, { id: name, input: readMoveInput(other, { ...rest, from: "card", to: "shot-b" }), scene, style, fonts: defaultFonts, start: 5.5, dur: length, media });
    const ends = run.animations.filter((entry) => entry.layerId === "card" && entry.animation.kind === "hide").map((entry) => entry.animation.start);
    const notes = run.notes.join(" ");
    if (!/own fade-out/.test(notes) || !ends.length) continue;
    const shown = { ...card, animations: [...card.animations, ...run.animations.filter((entry) => entry.layerId === "card").map((entry) => entry.animation)] };
    assert.equal(evaluateLayer(shown, 5.75).opacity, 1, `${name}: the card's own fade does not run inside the move`);
    if (/plays at/.test(notes)) {
      assert.ok(evaluateLayer(shown, Math.max(...ends) - 0.01).opacity < 0.1, `${name}: the fade ends at the move's hide`);
      replays += 1;
    } else waits += 1;
  }
  assert.ok(waits >= 1 && replays >= 1, `${waits} moves wait for their own fade, ${replays} replay the card's`);
  // carry with toRect: the card shows until the carry ends (it ran only to 5.99 of a carry to 6.2).
  const phone = sceneFor(1920, 1080, 8);
  const heldCard = phone.layers.find((layer) => layer.id === "app-card");
  heldCard.animations.push({ id: "app-card.hold", kind: "hide", start: 0.8 });
  const carried = runMove(MOVES.carry, { id: "carry", input: readMoveInput(MOVES.carry, { from: "app-card", to: "phone", toRect: [6, 12, 88, 40] }), scene: phone, style, fonts: defaultFonts, start: 0.5, dur: 0.5, media });
  const states = [...heldCard.animations, ...carried.animations.filter((entry) => entry.layerId === "app-card").map((entry) => entry.animation)];
  assert.ok(visibleByOperations(states, 0.95) && !visibleByOperations(states, 1.05), "the card stays to the end of the carry at 1 s");
  heldCard.animations[0].start = 2;
  const later = runMove(MOVES.carry, { id: "carry", input: readMoveInput(MOVES.carry, { from: "app-card", to: "phone", toRect: [6, 12, 88, 40] }), scene: phone, style, fonts: defaultFonts, start: 0.5, dur: 0.5, media });
  assert.ok(!later.animations.some((entry) => entry.layerId === "app-card" && entry.animation.kind === "hide"), "a hold after the carry adds nothing");
});

test("every example builds at 16:9 and 9:16 and in reduced motion, the same way for the same seed", () => {
  for (const [width, height] of [[1920, 1080], [1080, 1920]]) {
    for (const name of SWEPT) {
      const made = runExample(name, sceneFor(width, height));
      assert.ok(made.added.length + made.animations.length > 0, `${name} makes something`);
      assert.ok(made.end > made.start && made.end <= 5, `${name} ends inside the scene`);
      for (const { layer } of made.added) assert.ok(layer.id.startsWith(`${name}-`) && layer.move.instance === name, `${layer.id} is named after the move`);
      // The name an agent reads is the layer's ID: unique, and it works in an edit.
      for (const { layer } of made.added) assert.equal(layer.name, layer.id, `${name}: ${layer.id} is called by its ID`);
      for (const { animation } of made.animations) assert.ok(animation.id.startsWith(`${name}.`), `${animation.id} is named after the move`);
      assert.deepEqual(runExample(name, sceneFor(width, height)), made, `${name} is the same for the same seed`);
      const reduced = runExample(name, sceneFor(width, height), { reduced: true });
      // Reduced motion has no blur sweeps: no animated blur effect and no streaks.
      const effects = [...reduced.animations.map((entry) => entry.animation), ...reduced.added.flatMap((entry) => entry.layer.animations)]
        .filter((animation) => animation.kind === "effect");
      assert.ok(effects.every((animation) => !["zoom-blur", "directional-blur", "spin-blur", "sparks"].includes(animation.effect)), `${name} reduced has no blur sweeps`);
    }
  }
  // Another seed changes the seeded choices of a move that has them.
  assert.notDeepEqual(runExample("rgb-split-hit", sceneFor(1920, 1080), { seed: 2 }), runExample("rgb-split-hit", sceneFor(1920, 1080)));
});

test("split-fields draws two normalized duotone copies split by a rough, drifting mask edge that a document keeps", () => {
  const scene = sceneFor(1920, 1080);
  const run = (fields) => runMove(MOVES["split-fields"], { id: "split-fields", input: readMoveInput(MOVES["split-fields"], fields), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, dur: null, media });
  const made = run({ layer: "shot-a" });
  const layers = Object.fromEntries(made.added.map(({ layer, place }) => [layer.move.part, { layer, place }]));
  const tone = (part) => layers[part].layer.animations.find((animation) => animation.effect === "duotone").to;
  assert.deepEqual([tone("dark").highlightColor, tone("dark").shadowColor, tone("light").shadowColor, tone("light").highlightColor], ["#3BEA7A", "#0D331B", "#E0308F", "#FBE6F2"]);
  assert.ok(tone("dark").normalize && tone("light").normalize, "both stretch the shot's own light range first");
  // The mask sits just under the light field, with a boiling brush edge that drifts 0.15 of the width.
  const { layer: mask, place } = layers.mask;
  assert.deepEqual([mask.isMask, place.below, mask.roughenSize, mask.roughenBoil], [true, layers.light.layer.id, 72, 12]);
  const drift = mask.animations.find((animation) => animation.name === "Edge drift");
  assert.equal(Math.round(drift.from.x - drift.to.x), 288);
  assert.equal(made.end, 1.5);
  assert.equal(run({ layer: "shot-a", edge: "straight" }).added.find(({ layer }) => layer.move.part === "mask").layer.roughenSize, undefined);
  assert.throws(() => readMoveInput(MOVES["split-fields"], { layer: "shot-a", colors: ["green", "#E0308F"] }), /hex colors/);
  // Placed in a document it is a valid edit (the roughen fields pass the model's checks).
  const placed = sceneFor(1920, 1080);
  placeMove(placed, { id: "split-fields", name: "split-fields", settings: {} }, made);
  assert.ok(parseDocument(createDocument({ id: "d", name: "split", scenes: [{ ...placed, id: "scene" }] })));
});

test("punch-in snaps closer about its point and is refused over the layer's own push; shake needs no cue, dies down, covers its edges and passes check on its cue", async () => {
  const scene = sceneFor(1920, 1080);
  const run = (name, fields, at, dur = null) => runMove(MOVES[name], { id: name, input: readMoveInput(MOVES[name], fields), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: at, dur, media });
  const shot = scene.layers.find((layer) => layer.id === "shot-a");
  const stateOf = (made, own = []) => (time) => evaluateLayer({ ...shot, animations: [...own, ...made.animations.map(({ animation }) => animation)] }, time);
  const punch = run("punch-in", { layer: "shot-a", scale: 1.5, point: [0, 0], hold: 0.4 }, 1);
  const closer = stateOf(punch);
  assert.deepEqual([1.3, 2].map((t) => round3(closer(t).scaleX)), [1.5, 1], "closer while it holds, back after");
  assert.deepEqual([closer(1.3).x, closer(1.3).y], [480, 270], "the box moves so its scaled top-left corner stays at 0, 0");
  assert.equal(punch.end, 1.75);
  // A layer pushing on its own scale meanwhile is refused (the punch would pin it), with the window to use.
  const pushed = sceneFor(1920, 1080);
  pushed.layers.find((layer) => layer.id === "shot-a").animations.push({ id: "push", name: "push", kind: "custom", start: 0, duration: 2.5, easing: "linear", from: { scaleX: 1, scaleY: 1 }, to: { scaleX: 1.5, scaleY: 1.5 } });
  const runPushed = (name, at) => runMove(MOVES[name], { id: name, input: readMoveInput(MOVES[name], { layer: "shot-a" }), scene: pushed, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: at, dur: null, media });
  assert.throws(() => runPushed("punch-in", 1), /already moves its place or size from 0 to 2.5 s/);
  assert.throws(() => runPushed("shake", 2), /already moves its place or size from 0 to 2.5 s/);
  assert.doesNotThrow(() => runPushed("punch-in", 2.6), "after the push it is fine");
  // Placed in a document it is a valid edit, and check reads it as a punch-in.
  const placed = sceneFor(1920, 1080);
  placeMove(placed, { id: "punch-in", name: "punch-in", settings: {} }, run("punch-in", { layer: "shot-a" }, 1));
  const parsed = parseDocument(createDocument({ id: "d", name: "punch", scenes: [{ ...placed, id: "scene" }] }));
  assert.ok(techniquesUsed(kinoTimeline(parsed, "scene", { fonts: defaultFonts }))["punch-in"], "check finds the punch-in");

  // Shake: one decaying wiggle, plus a scale that keeps the frame covered meanwhile.
  const shook = run("shake", { layer: "shot-a", strength: 20 }, 2, 0.6);
  const wiggle = shook.animations.find(({ animation }) => animation.behavior?.wiggle).animation;
  assert.deepEqual([wiggle.start, wiggle.duration, wiggle.behavior.wiggle.amount.x, wiggle.behavior.wiggle.rate], [2, 0.6, 20, 8]);
  assert.ok(wiggle.behavior.wiggle.decay > 0, "it dies down");
  assert.equal(shook.end, 2.6);
  const shaking = stateOf(run("shake", { layer: "shot-a" }, 2));
  let bare = 0;
  for (let t = 2; t <= 2.5; t += 1 / 60) {
    const s = shaking(t), turn = (s.rotation ?? 0) * Math.PI / 180;
    const [cx, cy] = [s.x + s.width / 2, s.y + s.height / 2];
    for (const [px, py] of [[0, 0], [1920, 0], [1920, 1080], [0, 1080]]) {
      const [dx, dy] = [px - cx, py - cy];
      const u = (dx * Math.cos(turn) + dy * Math.sin(turn)), v = (-dx * Math.sin(turn) + dy * Math.cos(turn));
      bare = Math.max(bare, Math.abs(u) - (s.width * s.scaleX) / 2, Math.abs(v) - (s.height * s.scaleY) / 2);
    }
  }
  assert.ok(bare <= 0.5, `no edge shows while it shakes (${round3(bare)} px bare)`);
  assert.equal(round3(shaking(2.6).scaleX), 1, "the layer is its own size again after it");
  // In a music edit a default shake on its cue passes check: one shake, not 14 cycles a second, no speed jump.
  const reasons = async (at) => {
    const edit = sceneFor(1920, 1080);
    placeMove(edit, { id: "shake", name: "shake", settings: {} }, run("shake", { layer: "shot-a" }, at));
    const document = parseDocument(createDocument({ id: "d", name: "shake", scenes: [{ ...edit, id: "scene" }] }));
    const { findings } = await runQuality(kinoTimeline(document, "scene", { fonts: defaultFonts }), { codes: ["effect_fit", "speed_jump"], pixels: false, context: { triggerCues: [{ name: "hit", kind: "accent", time: 2, weight: 0.9, rank: 1 }], scene: document.scenes[0] } });
    return findings.map((finding) => finding.reason ?? finding.rule);
  };
  assert.deepEqual(await reasons(2), [], "no effect_fit or speed_jump finding on the cue");
  const off = await reasons(3.5);
  assert.ok(off.length > 0 && off.every((reason) => reason === "untriggered"), `off the cue, check still asks for one (${off})`);
});

test("shake impact jolts along its direction from the next frame and settles with a scale kick; handheld drifts slowly and keeps a quarter in reduced motion", () => {
  const scene = sceneFor(1920, 1080);
  const run = (fields, reduced = false) => runMove(MOVES.shake, { id: "shake", input: readMoveInput(MOVES.shake, fields), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 2, dur: null, media, reduced });
  const shot = scene.layers.find((layer) => layer.id === "shot-a");
  const stateOf = (made) => (time) => evaluateLayer({ ...shot, animations: made.animations.map(({ animation }) => animation) }, time);
  const impact = run({ layer: "shot-a", style: "impact", direction: 0 });
  assert.equal(impact.end, 2.4, "0.4 s by default");
  const hit = stateOf(impact);
  const dx = [0, 1, 2, 4, 8, 11].map((frame) => round3(hit(2 + frame / 30).x - shot.x));
  assert.equal(dx[0], 0, "the hit's frame is at rest");
  assert.ok(dx[1] > 20, `the next frame jolts right (${dx[1]} px)`);
  assert.ok(Math.abs(dx[4]) < Math.abs(dx[1]) * 0.35 && Math.abs(dx[5]) < 4, `it decays (${dx})`);
  assert.ok(hit(2 + 1 / 30).scaleX > 1.03 && round3(hit(2.5).scaleX) === 1, "a scale kick that springs back");
  assert.ok(Math.abs(hit(2.5).x - shot.x) < 0.01, "nothing is held after it");
  // The frame stays covered through the jolt, a little zoom (the kick plus cover), not a punch-in.
  let bare = 0;
  for (let t = 2; t <= 2.4; t += 1 / 120) {
    const s = hit(t), turn = (s.rotation ?? 0) * Math.PI / 180, [cx, cy] = [s.x + s.width / 2, s.y + s.height / 2];
    for (const [px, py] of [[0, 0], [1920, 0], [1920, 1080], [0, 1080]]) {
      const [ex, ey] = [px - cx, py - cy];
      bare = Math.max(bare, Math.abs(ex * Math.cos(turn) + ey * Math.sin(turn)) - (s.width * s.scaleX) / 2, Math.abs(-ex * Math.sin(turn) + ey * Math.cos(turn)) - (s.height * s.scaleY) / 2);
    }
  }
  assert.ok(bare <= 0.5 && hit(2 + 1 / 30).scaleX < 1.1, `no edge shows (${round3(bare)} px bare), zoom ${round3(hit(2 + 1 / 30).scaleX)}`);
  // Handheld: slow (0.7 a second), 3 s, a breath of scale; reduced motion keeps a quarter of the drift, no turn.
  const hand = run({ layer: "shot-a", style: "handheld" });
  assert.equal(hand.end, 5);
  const drift = hand.animations.find(({ animation }) => animation.behavior?.wiggle).animation.behavior.wiggle;
  assert.deepEqual([drift.rate, drift.amount.x, drift.amount.rotation], [0.7, 10, 0.3]);
  assert.ok(hand.animations.some(({ animation }) => animation.behavior?.oscillate?.amount.scaleX > 0), "it breathes in scale");
  const calm = run({ layer: "shot-a", style: "handheld" }, true);
  const calmDrift = calm.animations.find(({ animation }) => animation.behavior?.wiggle).animation.behavior.wiggle;
  assert.deepEqual([calmDrift.amount.x, calmDrift.amount.rotation], [2.5, undefined]);
  assert.match(run({ layer: "shot-a", style: "impact" }, true).notes.join(" "), /none in reduced motion/);
});

test("hue-cycle colorizes a shot to the next hue on each beat of the tempo, snapping on the beat; auto hues come from the look's accents", () => {
  const scene = sceneFor(1920, 1080);
  const run = (fields, { bpm = 120, reduced = false } = {}) => runMove(MOVES["hue-cycle"], { id: "hue-cycle", input: readMoveInput(MOVES["hue-cycle"], fields), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, dur: null, media, bpm, reduced });
  const made = run({ layer: "shot-a", beats: 4, hues: ["#E8B53A", "#2BC4D9", "#D63FA0"] });
  assert.equal(made.end, 3, "4 beats at 120 bpm");
  const shot = { ...scene.layers.find((layer) => layer.id === "shot-a"), animations: made.animations.map(({ animation }) => animation) };
  const tintAt = (time) => effectsAt(shot, time).map((frame) => frame.parameters.tint);
  assert.deepEqual([0.9, 1, 1.49, 1.5, 2.5, 3.1].map(tintAt), [[], ["#E8B53A"], ["#E8B53A"], ["#2BC4D9"], ["#E8B53A"], []], "one hue a beat, the list repeated, none outside it");
  const auto = run({ layer: "shot-a", beats: 4, hues: "auto" }).animations.map(({ animation }) => animation.to.tint);
  assert.equal(new Set(auto).size, 4, `four different hues (${auto})`);
  assert.equal(run({ layer: "shot-a", beats: 4 }, { reduced: true }).animations.length, 2, "reduced motion changes every 2 beats");
  assert.throws(() => run({ layer: "shot-a" }, { bpm: null }), /no tempo.*give every/);
});

test("overexpose burns the shot out with a roll-off, cuts to into on the peak and settles it; the shoulder keeps light tones apart", () => {
  const scene = sceneFor(1920, 1080);
  const run = (fields, reduced = false) => runMove(MOVES.overexpose, { id: "overexpose", input: readMoveInput(MOVES.overexpose, fields), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, dur: null, media, reduced });
  const pick = (made, layerId) => made.animations.filter((entry) => entry.layerId === layerId).map(({ animation }) => animation);
  const hand = run({ layer: "shot-a", into: "shot-b" });
  const [up] = pick(hand, "shot-a").filter((animation) => animation.effect === "color-grade");
  const [down] = pick(hand, "shot-b").filter((animation) => animation.effect === "color-grade");
  assert.deepEqual([up.start, up.duration, up.to.stops, up.to.shoulder], [1, 0.2, 2, 1], "rises 2 stops with a shoulder to the peak in the middle of 0.4 s");
  assert.deepEqual([up.from.saturation, up.to.saturation, down.from.saturation, down.to.saturation], [1, 1.4, 1.4, 1], "keeps its colors at the peak instead of going milky");
  assert.equal(pick(run({ layer: "shot-a", saturation: 1 }), "shot-a").find((animation) => animation.effect === "color-grade").to.saturation, 1, "saturation 1: the old wash");
  assert.deepEqual([down.start, down.from.stops, down.to.stops, round3(down.start + down.duration)], [1.2, 2, 0, 1.4], "the next shot settles from the peak");
  assert.ok(pick(hand, "shot-b").some((animation) => animation.effect === "glow"), "with a bloom");
  assert.ok(!visibleByOperations(pick(hand, "shot-b"), 1.1) && visibleByOperations(pick(hand, "shot-b"), 1.2), "into appears on the peak");
  assert.ok(!visibleByOperations(pick(hand, "shot-a"), 1.25), "the first shot is gone after it");
  const alone = run({ layer: "shot-a" });
  assert.equal(pick(alone, "shot-a").find((animation) => animation.name === "Overexpose settles").start, 1.12, "alone: peak at 30%, then it settles back");
  assert.equal(pick(run({ layer: "shot-a" }, true), "shot-a")[0].to.stops, 1, "reduced motion: half as strong");
  assert.throws(() => run({ layer: "shot-a", into: "shot-a" }), /into is the shot after layer/);
  // At 3 stops a light skin tone (0.7) and a white (0.95) both clip to 255 without a shoulder; with 0.8 they stay apart.
  const at = (table, value) => Number(table.split(" ")[Math.round(value * 255)]);
  assert.deepEqual([at(exposureTable(8), 0.7), at(exposureTable(8), 0.95)], [1, 1]);
  const soft = exposureTable(8, 256, 0.8);
  assert.ok(at(soft, 0.95) - at(soft, 0.7) > 0.015 && at(soft, 0.95) < 0.99, `the shoulder keeps them apart (${at(soft, 0.7)}, ${at(soft, 0.95)})`);
  assert.equal(exposureTable(2, 256, 0), exposureTable(2), "shoulder 0 is the old hard clip");
});

test("light-shape adds a soft streak, plate or ring as light (add group) sized by the frame height", () => {
  const scene = sceneFor(1920, 1080);
  const run = (fields, reduced = false) => runMove(MOVES["light-shape"], { id: "light", input: readMoveInput(MOVES["light-shape"], fields), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, dur: null, media, reduced });
  const parts = (made) => Object.fromEntries(made.added.map(({ layer }) => [layer.move.part, layer]));
  const streak = parts(run({}));
  assert.equal(streak.light.blendMode, "add", "drawn as added light");
  assert.ok(streak.halo.width >= 1920 && Math.abs(streak.halo.height - 1080 * 0.03 * 2.2) < 1 && streak.halo.blur > 0, "full width, thickness from the frame height, soft");
  assert.ok(streak.core.opacity <= 0.5 && streak.core.blur >= streak.core.height * 0.3, "the core is one soft hump, not a hard bright line");
  assert.ok(streak.core.animations.some((animation) => animation.name === "Light sweep"), "sweeps out from its middle");
  const plate = parts(run({ shape: "plate", color: "#E08040" }));
  assert.ok(plate.fill.opacity < 0.5 && plate.edge.fillEnabled === false && plate.edge.strokeWidth >= 1.5 && plate.edge.blur === 0, "see-through fill, crisp edge line");
  const ring = parts(run({ shape: "halo" }, true)); // "halo" is the ring's other name
  assert.equal(ring.ring.width, ring.ring.height, "a round halo");
  assert.ok(Object.values(ring).every((layer) => layer.type === "group" || layer.fillEnabled === false), "only rings: the inside keeps the picture");
  assert.ok(!ring.ring.animations.length, "reduced motion: no pulse, only the fade on the group");
});

test("mosaic-reveal sizes its cells to the frame's short side and keeps a size that is sent", () => {
  const cells = (width, height, fields = {}) => {
    const made = runMove(MOVES["mosaic-reveal"], { id: "m", input: readMoveInput(MOVES["mosaic-reveal"], { layer: "shot-a", ...fields }), scene: sceneFor(width, height), style: styleFor({ look: "crisp", frame: { width, height } }), fonts: defaultFonts, start: 1, media });
    const { to } = made.animations[0].animation;
    return [to.cell, to.gap, to.radius];
  };
  assert.deepEqual(cells(1920, 1080), [30, 9, 2], "the measured 1080p sizes");
  assert.deepEqual(cells(1080, 1920), [30, 9, 2], "a vertical frame keeps them");
  assert.deepEqual(cells(1280, 720), [20, 6, 1.5], "720p scales them");
  assert.deepEqual(cells(1280, 720, { cell: 30, gap: 9 }), [30, 9, 1.5], "sent sizes stay");
});

test("freeze-shutter stops the clip on the beat, blinks once and plays again; masked-type fills a word with the clip or stands it behind the subject", () => {
  const scene = sceneFor(1920, 1080);
  const run = (name, fields, at, dur = null, reduced = false) => runMove(MOVES[name], { id: name, input: readMoveInput(MOVES[name], fields), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: at, dur, media, reduced });
  const freeze = run("freeze-shutter", { layer: "clip", hold: 0.8, release: "cut" }, 1);
  const speed = Object.fromEntries(freeze.animations.filter(({ animation }) => animation.to?.speed !== undefined).map(({ animation }) => [animation.name, [animation.start, animation.to.speed]]));
  assert.deepEqual(speed, { Freeze: [1, 0], "Play again": [1.8, 1] });
  assert.equal(freeze.end, 1.8);
  const blink = freeze.added.find(({ layer }) => layer.id === "freeze-shutter-shutter").layer.animations.find((animation) => animation.name === "Blink");
  assert.ok(blink.start === 1 && blink.duration <= 0.12 && blink.from.opacity <= 0.9, "one short white blink, under the flash limit");
  assert.deepEqual(freeze.tags, ["freeze-frame", "flash"]);
  assert.equal(run("freeze-shutter", { layer: "clip", shutter: "kick" }, 1).added.length, 0, "a kick has no blink");
  assert.throws(() => run("freeze-shutter", { layer: "shot-a" }, 1), /video layer/);
  assert.throws(() => run("freeze-shutter", { layer: "clip", hold: 0.6, label: "the crosswalk is clear now" }, 1), /hold of at least/);
  // Inside the word: plate, then the word as a mask, then a silent copy of the clip it shows.
  const filled = run("masked-type", { layer: "clip", text: "walk" }, 0.5, 2.4);
  assert.deepEqual(filled.added.map(({ layer, place }) => [layer.move.part, place]), [["plate", { above: "clip" }], ["word", { above: "masked-type-plate" }], ["fill", { above: "masked-type-word" }]]);
  const [, word, fill] = filled.added.map(({ layer }) => layer);
  assert.ok(word.isMask && word.type === "text" && word.text === "walk" && word.textCase === "upper");
  assert.ok(fill.type === "video" && fill.src === "/api/media/clip.mp4" && fill.volume === 0);
  // Behind the subject: the word goes under the cut-out, over a soft wash.
  scene.layers.push(createLayer("video", { id: "person", name: "person", src: "/api/media/clip-subject.webm", x: 0, y: 0, width: 1920, height: 1080 }));
  const behind = run("masked-type", { layer: "clip", text: "walk", subject: "person", place: "top" }, 0.5, 2.4);
  assert.deepEqual(behind.added.map(({ layer, place }) => [layer.move.part, place]), [["wash", { below: "person" }], ["word", { below: "person" }]]);
  assert.ok(behind.tags.includes("parallax") && behind.tags.includes("type-behind"));
  // The word comes on without a blur or closing letters: a plain rise, or a cut-on by `reveal`.
  const entrance = (made) => made.added.find(({ layer }) => layer.move.part === "word").layer.animations.find((animation) => animation.kind === "in");
  assert.deepEqual([entrance(behind).name, Object.keys(entrance(behind).from)], ["Rise", ["opacity", "y"]]);
  assert.ok(!behind.tags.includes("type-blur-in"));
  const cutOn = run("masked-type", { layer: "clip", text: "walk", subject: "person", reveal: "cut" }, 0.5, 2.4);
  assert.deepEqual([entrance(cutOn).name, entrance(cutOn).duration <= 0.05], ["Cut on", true]);
  assert.ok(!filled.tags.includes("type-behind"));
  // A light brand's text color is dark: the word over the dark wash takes the light one.
  const light = runMove(MOVES["masked-type"], { id: "masked-type", input: readMoveInput(MOVES["masked-type"], { layer: "clip", text: "walk", subject: "person" }), scene, style: styleFor({ look: "crisp", brand: { colors: { bg: "#F7F5F0", text: "#141414", accent: "#FF4D94" } }, frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 0.5, dur: 2.4, media });
  assert.equal(light.added.find(({ layer }) => layer.move.part === "word").layer.fill, "#F7F5F0");
});

test("word-panel sizes a turned panel from the word's box, colors it from the shot's measured hue and prints each letter's covered share behind the subject", () => {
  const scene = sceneFor(1920, 1080);
  const word = createLayer("text", { id: "kill", name: "kill", x: 700, y: 400, width: 10, height: 10, text: "KILL", fontSize: 120, textResize: "width-height", fill: "#FFFFFF" });
  scene.layers.push(word);
  const run = (fields, options = {}) => runMove(MOVES["word-panel"], { id: "word-panel", input: readMoveInput(MOVES["word-panel"], fields), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 0.5, dur: 1, media, ...options });
  const made = run({ textLayer: "kill", shape: "sign", turn: -12, pad: 0.5, layer: "clip" }, { shotColor: () => ({ h: 200, s: 0.6, l: 0.4 }) });
  const part = (result, name) => result.added.find(({ layer }) => layer.move.part === name).layer;
  const group = part(made, "group"), panel = part(made, "panel"), text = part(made, "word");
  // The panel is the word's drawn box plus 0.5 font sizes across (60 px) and 0.3 up and down (36 px).
  const laid = layoutText(word, defaultFonts);
  assert.deepEqual([group.width, group.height], [Math.round(laid.naturalWidth + 120), Math.round(laid.naturalHeight + 72)]);
  assert.equal(group.rotation, -12);
  assert.ok(panel.parentId === group.id && text.parentId === group.id && panel.strokeWidth > 0, "a sign: panel with a border and the word in one turned group");
  assert.equal(text.textAlign, "center");
  assert.ok(Math.abs(text.x + text.width / 2 - group.width / 2) < 1 && text.y === 36, `word centered: ${text.x}+${text.width} in ${group.width}`);
  assert.match(made.notes.join(" | "), /clip's hue from its picture \(200°\)/);
  assert.match(made.notes.join(" | "), /word #[0-9A-F]{6} at \d/);
  // Yours (no show or hide steps of its own) is hidden from 0 s with no show after: the word shows only with the panel.
  const yoursKeys = made.animations.filter(({ layerId }) => layerId === "kill").map(({ animation }) => [animation.kind, animation.start]);
  assert.deepEqual(yoursKeys, [["hide", 0]]);
  assert.deepEqual(group.animations.map((animation) => [animation.name, animation.start]), [["Cut on", 0.5], ["Hide", 1.5]]);
  // A wide fixed text box with a short word: the panel is fitted to the drawn word, inset printed, the same both sides.
  const wide = createLayer("text", { id: "wide", name: "wide", x: 150, y: 150, width: 1100, height: 240, text: "SO", fontSize: 140, textAlign: "left", fill: "#FFFFFF" });
  scene.layers.push(wide);
  const fittedRun = run({ textLayer: "wide", shape: "box", pad: 0.3, turn: 4 });
  const fittedGroup = part(fittedRun, "group"), fittedWord = part(fittedRun, "word");
  assert.ok(fittedGroup.width < 600, `panel ${fittedGroup.width} px wide for a two-letter word in a 1100 px box`);
  assert.ok(Math.abs(fittedWord.x - (fittedGroup.width - fittedWord.width - fittedWord.x)) <= 1, "the same room left and right");
  assert.match(fittedRun.notes.join(" | "), /word centered in it, its drawn box \d+x\d+ px \(your text box 1100x240\), inset 42 px left and right, 25 px top and bottom/);
  // A text box narrower than its word (it broke inside the word): the panel's copy is widened so the word stays on one line.
  scene.layers.push(createLayer("text", { id: "narrow", name: "narrow", x: 150, y: 150, width: 300, height: 240, text: "DEFINITELY.", fontSize: 140, fill: "#FFFFFF" }));
  const narrowRun = run({ textLayer: "narrow", shape: "box", turn: 4 });
  assert.equal(layoutText(part(narrowRun, "word"), defaultFonts).lines.length, 1);
  assert.match(narrowRun.notes.join(" | "), /your text box 300 px is narrower than its word "DEFINITELY\." \(\d+ px drawn\)/);
  scene.layers = scene.layers.filter((layer) => layer.id !== "narrow");
  // A face mark: the share of the face box a panel covers, and of its eye band (25 to 50% down it).
  const marked = { id: "m", type: "video", src: "m.mp4", x: 0, y: 0, width: 1920, height: 1080, subjectBoxes: { src: "m.mp4", boxes: [{ at: 0.5, box: [40, 20, 20, 40], part: "face" }] } };
  // Past the mark's half second the scan's pose head is used; each source keeps its own worst, the mark first.
  const scan = [{ t: 2, faces: [], people: [{ headBox: [0.4, 0.3, 0.1, 0.1] }] }];
  const faceShares = faceCover({ samples: () => scan }, marked, { x: 700, y: 300, width: 600, height: 260 }, 0, 0.5, 2);
  assert.deepEqual(faceShares.map((worst) => [worst.from, Math.round(worst.share * 100), Math.round(worst.eyes.share * 100), worst.at]), [["your mark", 67, 100, 0.5], ["pose scan", 100, 100, 1.83]]);
  // A source with its own show and hide steps keeps them: hidden while the move draws, back after.
  const timed = createLayer("text", { id: "timed", name: "timed", x: 150, y: 600, width: 400, height: 140, text: "GO", fontSize: 120, fill: "#FFFFFF", animations: [{ id: "timed-off", name: "Hide", kind: "hide", start: 4 }] });
  scene.layers.push(timed);
  const timedKeys = run({ textLayer: "timed", shape: "box" }).animations.filter(({ layerId }) => layerId === "timed").map(({ animation }) => [animation.kind, animation.start]);
  assert.deepEqual(timedKeys, [["hide", 0.5], ["show", 1.5]]);
  // A second placement in the scene: its own seed pick, and the count of placements sharing turn, size and side.
  const first = run({ textLayer: "kill", shape: "box" });
  placeMove(scene, { id: "word-panel", name: "word-panel", settings: { textLayer: "kill", shape: "box" } }, first);
  const second = runMove(MOVES["word-panel"], { id: "word-panel-2", input: readMoveInput(MOVES["word-panel"], { textLayer: "kill", shape: "box" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 3, dur: 1, media });
  assert.notEqual(part(second, "group").rotation, part(first, "group").rotation);
  assert.match(second.notes.join(" | "), /seed pick for placement 2 in this scene/);
  assert.match(second.notes.join(" | "), /word-panel placements in this scene: 2; 0 already share this one's turn/);
  const same = runMove(MOVES["word-panel"], { id: "word-panel-3", input: readMoveInput(MOVES["word-panel"], { textLayer: "kill", shape: "box", turn: part(first, "group").rotation }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 3, dur: 1, media });
  assert.match(same.notes.join(" | "), /1 already share this one's turn [-\d.]+°, size \d+x\d+ px and side \(\w+\): word-panel/);
  // Deleting the move's group takes its hide off yours (and the record); an old save with the show at the end is settled on read.
  const gone = applyOperations(createDocument({ id: "d", name: "wp", scenes: [structuredClone(scene)] }), [{ type: "delete_layer", sceneId: "s", layerId: "word-panel-group" }]);
  const after = gone.scenes[0];
  assert.deepEqual(after.layers.find((layer) => layer.id === "kill").animations, []);
  assert.ok(!(after.moves ?? []).some((entry) => entry.id === "word-panel"));
  const old = structuredClone(scene);
  old.layers.find((layer) => layer.id === "kill").animations = [{ id: "word-panel.textLayer-hide", name: "Hide", kind: "hide", start: 0.5 }, { id: "word-panel.textLayer-show", name: "Show", kind: "show", start: 1.5 }];
  const read = parseDocument(createDocument({ id: "d", name: "wp", scenes: [old] })).scenes[0];
  assert.deepEqual(read.layers.find((layer) => layer.id === "kill").animations.map((animation) => [animation.kind, animation.start]), [["hide", 0]]);
  // An old save with only the hide at the start (the move ended with the scene, so no show) is settled too.
  old.layers.find((layer) => layer.id === "kill").animations = [{ id: "word-panel.textLayer-hide", name: "Hide", kind: "hide", start: 0.5 }];
  const readHide = parseDocument(createDocument({ id: "d", name: "wp", scenes: [old] })).scenes[0];
  assert.deepEqual(readHide.layers.find((layer) => layer.id === "kill").animations.map((animation) => [animation.kind, animation.start]), [["hide", 0]]);
  scene.layers = scene.layers.filter((layer) => !["wide", "timed"].includes(layer.id) && layer.move?.instance !== "word-panel");
  scene.layers.find((layer) => layer.id === "kill").animations = [];
  delete scene.moves;
  // No measured hue: the look's accent, said so. Reduced motion fades it on.
  const plain = run({ textLayer: "kill", shape: "box" }, { reduced: true });
  assert.match(plain.notes.join(" | "), /the look's accent/);
  assert.match(plain.notes.join(" | "), /seed pick for placement 1 in this scene, a starting guess/);
  assert.equal(part(plain, "group").animations[0].name, "Fade in");
  // slam lands from 1.25x about the panel's own center: the center stays put while it lands.
  const slam = part(run({ textLayer: "kill", shape: "box", turn: 6, enter: "slam" }), "group");
  const centerAt = (time) => point(worldMatrix(slam, [slam], (layer) => evaluateLayer(layer, time)), slam.width / 2, slam.height / 2);
  const [early, landed] = [centerAt(0.55), centerAt(1.2)];
  assert.ok(Math.hypot(early.x - landed.x, early.y - landed.y) < 0.5, `the center moved from ${JSON.stringify(early)} to ${JSON.stringify(landed)}`);
  // Behind a subject: the group goes under the cut-out; its box covers the right half of the word.
  const box = layoutText(word, defaultFonts);
  const half = (700 + box.width / 2) / 1920;
  scene.layers.push(createLayer("video", { id: "person", name: "person", src: "/api/media/clip-subject.webm", x: 0, y: 0, width: 1920, height: 1080, cutoutOf: "clip", subjectPath: [[0.5, half, 0, 1, 1], [1.5, half, 0, 1, 1]] }));
  const behind = run({ textLayer: "kill", shape: "strip", turn: 0, layer: "clip", subject: "person" });
  assert.deepEqual(behind.added[0].place, { below: "person" });
  assert.ok(behind.tags.includes("type-behind"));
  const covered = behind.notes.find((note) => note.startsWith("covered by person"));
  assert.match(covered, /K 0%, I 0%, L [6-9]\d%, L 100%/);
  assert.match(behind.notes.join(" | "), /over 60% covered: L at 0\.5 s, L at 0\.5 s/);
});

test("tile-ring tiles from other clips play from the move's start, so a ring late in a long video still shows them", () => {
  const scene = sceneFor(1920, 1080, 40);
  const clips = { ...PICTURES, "reel.mp4": { id: "reel.mp4", src: "/api/media/reel.mp4", width: 1920, height: 1080, duration: 5, name: "reel.mp4" } };
  const ring = runMove(MOVES["tile-ring"], { id: "tile-ring", input: readMoveInput(MOVES["tile-ring"], { layer: "clip", pictures: ["reel.mp4"], count: 8 }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 30, dur: 3.2, media: (ref) => clips[ref] });
  const reels = ring.added.map(({ layer }) => layer).filter((layer) => layer.src === "/api/media/reel.mp4");
  assert.equal(reels.length, 4);
  for (const tile of reels) {
    assert.equal(tile.mediaStart, 30);
    assert.equal(tile.mediaFreeze, "last");
    assert.ok(tile.mediaOffset >= 0 && tile.mediaOffset + 3.2 <= 5, "each tile has picture to the end of the move");
  }
});

test("placeMove puts a move in and removeMove takes exactly that out again", () => {
  const scene = sceneFor(1920, 1080);
  const before = structuredClone(scene);
  const made = runExample("mask-through-shape", scene);
  placeMove(scene, { id: "mask-through-shape", name: "mask-through-shape", settings: { at: 1 } }, made);
  assert.deepEqual(scene.moves, [{ id: "mask-through-shape", name: "mask-through-shape", settings: { at: 1 }, tags: ["mask-wipe"], start: made.start, end: made.end }]);
  const order = scene.layers.map((layer) => layer.id);
  assert.ok(order.indexOf("shot-b") > order.indexOf("shot-a"), "the shot being revealed is raised above the other");
  assert.equal(order[order.indexOf("shot-b") - 1], "mask-through-shape-mask", "the mask sits just below what it reveals");
  // delete_layer of everything the move touched drops its record too; one layer left keeps it.
  const doc = (layers) => applyOperations(createDocument({ id: "d", name: "moves", scenes: [{ ...structuredClone(scene), id: "s" }] }),
    layers.map((layerId) => ({ type: "delete_layer", sceneId: "s", layerId }))).scenes[0].moves?.length ?? 0;
  assert.equal(doc(["mask-through-shape-mask"]), 1);
  assert.equal(doc(["mask-through-shape-mask", "mask-through-shape-ring", "shot-a", "shot-b"]), 0);
  removeMove(scene, "mask-through-shape");
  assert.deepEqual(scene.moves, []);
  assert.deepEqual(scene.layers.map((layer) => [layer.id, layer.animations]).sort(), before.layers.map((layer) => [layer.id, layer.animations]).sort());
});

test("check names the techniques a move built, set pieces included, once each", () => {
  // Set pieces only moves make: check finds them from the scene's move records.
  for (const tag of ["tile-ring", "swipe-cards", "logo-match-move", "status-line", "speed-lines", "screen-zoom"]) assert.ok(DETECTABLE_TAGS.includes(tag), `${tag} is detectable`);
  const found = (name) => {
    const scene = sceneFor(1920, 1080);
    const made = runExample(name, scene);
    placeMove(scene, { id: name, name, settings: {} }, made);
    const document = parseDocument(createDocument({ id: "d", name: "moves", scenes: [{ ...scene, id: "scene" }] }));
    return { found: techniquesUsed(kinoTimeline(document, "scene", { fonts: defaultFonts })), made };
  };
  for (const name of ["tile-ring", "swipe-cards", "status-line", "logo-match-move", "speed-lines-phone", "window-punch-in", "lift-focus", "card-into-device", "draw-on"]) {
    const { found: tags, made } = found(name);
    for (const tag of MOVES[name].tags) {
      assert.ok(tags[tag]?.some((entry) => entry.at >= made.start - 0.3 && entry.at <= made.end + 0.3), `${name}: check finds ${tag}`);
    }
  }
  // A tag the document already shows (rgb-split from its two hits) is not counted again.
  const { found: hit } = found("rgb-split-hit");
  assert.equal(hit["rgb-split"].length, 2);
});

test("roll speeds up along its ramp, lands with a hold and a cue per item; swipe-cards ramps its gaps", () => {
  assert.deepEqual(rampTimes(3, 1.6, 0.1, "expo"), [1.6, 0.4, 0.1]);
  assert.deepEqual(rampTimes(3, 1, 0.2, "linear"), [1, 0.6, 0.2]);
  assert.deepEqual(rampTimes(2, 1, 0.2, "none"), [1, 1]);
  const run = (name, fields, at = 0.3, scene = sceneFor(1920, 1080)) => runMove(MOVES[name], { id: name, input: readMoveInput(MOVES[name], fields), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: at, media });
  const made = run("roll", { items: ["a", "b", "c", "d"], land: "KINO", lead: "NEW", first: 1.6, last: 0.1 }, 0.3);
  assert.deepEqual(made.cues.map((cue) => cue.name), ["roll.1", "roll.2", "roll.3", "roll.4", "roll.land"]);
  const gaps = made.cues.slice(1).map((cue, index) => round3(cue.time - made.cues[index].time));
  assert.ok(gaps.every((gap, index) => index === 0 || gap < gaps[index - 1]), `each item shows shorter than the one before: ${gaps}`);
  assert.equal(gaps[0], 1.6);
  assert.ok(made.end - made.cues.at(-1).time >= 1.6, "the land holds");
  // Each item cuts on at its cue; the land and the lead then slide together into one line.
  const parts = Object.fromEntries(made.added.map(({ layer }) => [layer.move.part, layer]));
  assert.equal(run("roll", { items: ["a", "screen-a"] }).added[1].layer.type, "image", "an uploaded picture's name rolls the picture");
  assert.throws(() => run("roll", { items: ["a", "screen-a"], lead: "NEW" }), /lead goes with words only/);
  assert.deepEqual(parts.item2.animations.map((animation) => [animation.kind, animation.start]), [["show", 1.9], ["hide", made.cues[2].time]]);
  const together = parts.item5.animations.find((animation) => animation.name === "Slide together");
  assert.ok(together && together.to.x < together.from.x && parts.lead.animations.some((animation) => animation.name === "Slide together"));
  // The wheel turns every item up a slot per step: the middle one full, its neighbors dim.
  const wheel = run("roll", { items: ["one", "two", "three", "four"], layout: "wheel" });
  const third = wheel.added.find(({ layer }) => layer.move.part === "item3").layer;
  assert.equal(third.opacity, 0, "two slots away it is not shown yet");
  const turns = third.animations.map((animation) => animation.to.opacity);
  assert.deepEqual(turns, [0.32, 1, 0.32, 0], "it comes up dim, is the middle, goes dim above the land, then clears");
  assert.throws(() => run("roll", { layers: ["shot-a", "shot-b"], layout: "wheel" }), /wheel takes items/);
  const short = run("roll", { items: ["one", "two", "three", "four", "five", "six", "seven", "eight"], layout: "wheel", hold: 0.6 }, 0.3, sceneFor(1920, 1080, 8));
  const lastMotion = Math.max(...short.added.flatMap(({ layer }) => layer.animations.filter((animation) => animation.kind !== "hide").map((animation) => animation.start + (animation.duration ?? 0))));
  assert.ok(short.end >= round3(lastMotion), `a short hold still ends after the clearing fade (${short.end} vs ${lastMotion})`);
  // With dur, it lands at dur minus hold; a clip item plays from its own show time, and taking
  // the move away puts the clip's own timing back.
  const reel = sceneFor(1920, 1080, 8);
  const timed = runMove(MOVES.roll, { id: "roll", input: readMoveInput(MOVES.roll, { layers: ["shot-a", "clip", "shot-b"], hold: 2.4 }), scene: reel, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 0.3, dur: 4.8, media });
  assert.equal(timed.cues.at(-1).time, 2.7);
  assert.deepEqual(timed.sets, [{ layerId: "clip", properties: { mediaStart: timed.cues[1].time } }]);
  placeMove(reel, { id: "roll", name: "roll", settings: {} }, timed);
  assert.equal(reel.layers.find((layer) => layer.id === "clip").mediaStart, timed.cues[1].time);
  removeMove(reel, "roll");
  assert.equal(reel.layers.find((layer) => layer.id === "clip").mediaStart, 0);
  // swipe-cards: the gaps shrink from every to last, and a fast card's swipe shrinks to fit,
  // but its YES or NO stays up long enough to read (the reading-time gate needs 0.67 s).
  const swipes = (fields) => run("swipe-cards", { pictures: ["screen-a", "screen-b", "screen-c", "logo"], answers: ["no", "yes", "no"], ...fields }, 0.3, sceneFor(1920, 1080, 12)).added;
  const shows = (added) => added.filter(({ layer }) => /^fill\d$/.test(layer.move.part)).map(({ layer }) => layer.animations.find((animation) => animation.name === "Show").start);
  const steady = shows(swipes({}));
  const fast = swipes({ every: 3, ramp: "expo" });
  const ramped = shows(fast);
  assert.deepEqual(steady.slice(1).map((time, index) => round3(time - steady[index])), [2, 2]);
  const ramp = ramped.slice(1).map((time, index) => round3(time - ramped[index]));
  assert.ok(ramp[0] > ramp[1] && ramp[1] < 1.5, `swipes speed up: ${ramp}`);
  for (const { layer } of fast.filter((entry) => /^answer\d$/.test(entry.layer.move.part))) {
    const stamp = layer.animations.find((animation) => animation.name === "Stamp");
    const fling = layer.animations.find((animation) => /^Swipe/.test(animation.name));
    assert.ok(!("blur" in stamp.from), "the answer stamps on with no blur");
    assert.ok(fling.start - (stamp.start + stamp.duration) >= 0.67, `${layer.text} reads for ${round3(fling.start - stamp.start - stamp.duration)} s`);
  }
});

test("caption-words groups fast words so every group stays long enough to read", () => {
  const fast = ["we", "built", "a", "tiny", "app", "that", "talks", "back"].map((text, index) => ({ text, at: 0.3 + index * 0.15 }));
  const groups = captionGroups(fast, 2.6);
  assert.ok(groups.length < fast.length, "fast words are merged");
  assert.deepEqual(groups.flatMap((group) => group.words), fast, "no word is lost or reordered");
  for (const group of groups) assert.ok(group.end - group.at >= 0.66, `"${group.text}" is on screen ${group.end - group.at} s`);
  // No caption ends on a small word like "the" or "in".
  const judge = [["this", 0.61], ["is", 1.16], ["lowkey", 1.46], ["the", 1.75], ["best", 1.89], ["project", 2.18], ["we", 2.54], ["saw", 2.72], ["in", 2.86], ["this", 2.97], ["hackathon.", 3.11]]
    .map(([text, at]) => ({ text, at }));
  for (const group of captionGroups(judge, 4.2, { energy: "high" })) assert.ok(!/\b(the|in)$/.test(group.text), `"${group.text}" ends on a small word`);
  const slow = ["one", "two", "three"].map((text, index) => ({ text, at: index * 1.2 }));
  assert.equal(captionGroups(slow, 4).length, 3, "slow words stay one at a time");
  // group 1: one word a caption; a word shown under the 0.67 s reading time still takes the next.
  const talk = ["so", "we", "gave", "the", "team"].map((text, index) => ({ text, at: index * 0.85 }));
  assert.deepEqual(captionGroups(talk, 5, { group: 1 }).map((group) => group.text), ["so", "we", "gave", "the", "team"]);
  assert.ok(captionGroups(fast, 2.6, { group: 1 }).every((group) => group.end - group.at >= 0.35));
  // A word a little short holds (the next waits, never over 0.3 s behind) instead of joining.
  const brisk = ["hey", "oak", "take", "me", "home"].map((text, index) => ({ text, at: 3 + index * 0.7 }));
  const singles = captionGroups(brisk, 7, { group: 1, until: 9 });
  assert.ok(singles.length >= 4 && singles.every((group) => group.at - group.words[0].at <= 0.3 + 1e-9), JSON.stringify(singles.map((group) => [group.text, group.at])));
  // Fast speech (4 words a second) never joins into one long line.
  const rapid = ["hey", "oak", "whats", "on", "my", "calendar", "today"].map((text, index) => ({ text, at: 3 + index * 0.25 }));
  assert.ok(captionGroups(rapid, 5, { group: 1, until: 9 }).length >= 3);
  // The move's span starts at its first word, not at its at.
  const scene = sceneFor(1920, 1080, 12);
  const made = runMove(MOVES["caption-words"], { id: "cw", input: readMoveInput(MOVES["caption-words"], { words: brisk, group: 1 }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 0, media });
  assert.equal(made.start, 3);
});

test("caption-words highlight active and entrance pop key each word to when it is said", () => {
  const group = { at: 0.4, end: 2.6, words: [{ text: "so", at: 0.4 }, { text: "we gave", at: 0.8 }, { text: "it eyes.", at: 1.4 }] };
  assert.deepEqual(wordKeys(group).say.delays, [0, 0.4, 0.4, 1, 1], "a timed phrase times each of its words");
  assert.deepEqual(wordKeys(group).said.delays, [0.4, 1, 1, 2.2, 2.2], "the last words keep the accent until the group ends");
  const frame = { width: 1080, height: 1920 };
  const made = runMove(MOVES["caption-words"], {
    id: "c", input: readMoveInput(MOVES["caption-words"], { highlight: "active", entrance: "pop", words: group.words.map((word, index) => (index === 2 ? { ...word, end: 2.6 } : word)) }),
    scene: sceneFor(1080, 1920, 4), style: styleFor({ look: "crisp", frame }), fonts: defaultFonts, start: 0.4, media,
  });
  const scene = createScene({ id: "s", width: 1080, height: 1920, duration: 4, layers: made.added.map(({ layer }) => layer) });
  const layer = parseDocument(createDocument({ id: "d", scenes: [scene] })).scenes[0].layers.find((entry) => entry.move?.part === "w1");
  const plan = textAnimationPlan(layer, defaultFonts);
  const at = (time) => plan.units.map((unit, index) => textAnimationUnitState(plan, index, time));
  // At 1 s "we gave" is said: accent, popped in; "so" sits at 70%; "it eyes." waits in place,
  // shown at 70% and 92% so the line stays centered.
  const [so, we, gave, it] = at(1);
  assert.equal(so.fill.toLowerCase(), "#f4f2eeb3");
  assert.equal(we.fill.toLowerCase(), "#ff6b4aff");
  assert.equal(gave.fill, we.fill);
  assert.equal(it.fill.toLowerCase(), "#f4f2eeb3");
  assert.deepEqual([we.opacity, we.scaleX, it.opacity, it.scaleX], [1, 1, 1, 0.92]);
  // 0.06 s after its onset a word is between 92% and 100%, never past it (no overshoot).
  const popping = at(1.46)[3];
  assert.ok(popping.scaleX > 0.92 && popping.scaleX < 1, String(popping.scaleX));
});

test("rgb-split-hit with kick 0 leaves the scale alone and is not a beat-kick", () => {
  const run = (fields) => runMove(MOVES["rgb-split-hit"], {
    id: "hit", input: readMoveInput(MOVES["rgb-split-hit"], { layer: "shot-a", beats: [2.2], ...fields }), scene: sceneFor(1920, 1080),
    style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media, logo: { media: PICTURES.logo },
  });
  const scales = (made) => made.animations.filter(({ animation }) => "scaleX" in (animation.to ?? {}));
  const kicked = run({});
  assert.ok(kicked.tags.includes("beat-kick"));
  assert.equal(scales(kicked).length, 4, "a kick and a settle on each hit");
  // The kick sets only the scale, so the layer's own moves of x and y go on.
  assert.ok(scales(kicked).every(({ animation }) => !("x" in animation.to) && !("y" in animation.to)));
  const still = run({ kick: 0 });
  assert.deepEqual(still.tags, ["rgb-split", "glitch-hit"]);
  assert.equal(scales(still).length, 0);
  assert.ok(still.animations.some(({ animation }) => animation.effect === "rgb-shift"), "the colors still split");
});

test("speed-lines-phone pushes in after the layer's own rise, from where the rise leaves it", () => {
  const scene = sceneFor(1920, 1080, 6);
  const phone = scene.layers.find((layer) => layer.id === "phone");
  phone.animations = [{ id: "rise", name: "Rise", kind: "custom", start: 1, duration: 0.7, easing: "smooth", from: { y: phone.y + 500, scaleX: 0.7, scaleY: 0.7 }, to: { y: phone.y, scaleX: 1, scaleY: 1 } }];
  const run = (dur) => runMove(MOVES["speed-lines-phone"], {
    id: "drop", input: readMoveInput(MOVES["speed-lines-phone"], { layer: "phone" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }),
    fonts: defaultFonts, start: 1, dur, media,
  });
  const push = run(3.8).animations.find(({ animation }) => animation.name === "Push in").animation;
  assert.equal(push.start, 1.7, "it waits for the rise to end");
  assert.equal(push.from.y, phone.y, "from where the rise leaves the phone");
  assert.equal(push.from.scaleX, 1);
  assert.ok(Math.abs(push.to.scaleX - 1.05) < 1e-6);
  // Too little time after the rise: no push, and the receipt says why.
  const short = run(1.2);
  assert.ok(!short.animations.some(({ animation }) => animation.name === "Push in"));
  assert.ok(short.notes.some((note) => /no push in: phone moves by its own animations until 1.7 s/.test(note)), short.notes.join("; "));
});

test("status-line: a square icon is the tile itself and the brand's name is not written under it", () => {
  const scene = sceneFor(1920, 1080);
  const frame = { width: 1920, height: 1080 };
  const made = runMove(MOVES["status-line"], {
    id: "s", input: readMoveInput(MOVES["status-line"], { icon: "logo", lines: [{ text: "is listening…", at: 0.6 }] }), scene, style: styleFor({ look: "crisp", frame }),
    fonts: defaultFonts, start: 0.3, media, logo: { media: PICTURES.logo, text: "oak" },
  });
  const parts = Object.fromEntries(made.added.map(({ layer }) => [layer.move.part, layer]));
  assert.equal(parts.name, undefined, "no second name under a wordmark icon");
  assert.equal(parts.tile, undefined, "no white plate around the icon");
  assert.equal(parts.icon.width, 216);
  assert.ok(parts.icon.radius > 0, "the icon has rounded corners");
  // By default the line rises on and changes with a cut: no blur anywhere (swap "blur" opts in).
  const two = runMove(MOVES["status-line"], {
    id: "s", input: readMoveInput(MOVES["status-line"], { icon: "logo", lines: [{ text: "is listening…", at: 0.6 }, { text: "is speaking…", at: 2.4 }] }),
    scene: sceneFor(1920, 1080, 5), style: styleFor({ look: "crisp", frame }), fonts: defaultFonts, start: 0.3, media, logo: { media: PICTURES.logo },
  });
  const said = two.added.find(({ layer }) => layer.move.part === "status").layer.animations;
  assert.ok(said.every((animation) => !("blur" in (animation.from ?? {})) && !/blur/.test(animation.in?.preset ?? "")), JSON.stringify(said));
  const right = runMove(MOVES["status-line"], {
    id: "s", input: readMoveInput(MOVES["status-line"], { icon: "logo", side: "right", lines: [{ text: "is listening…", at: 0.6 }] }), scene, style: styleFor({ look: "crisp", frame }),
    fonts: defaultFonts, start: 0.3, media, logo: { media: PICTURES.logo },
  });
  const icon = right.added.find(({ layer }) => layer.move.part === "icon").layer;
  assert.equal(icon.x + icon.width / 2, 1920 - (parts.icon.x + parts.icon.width / 2), "side right mirrors the left column");
  // place bottom-left (a badge): a small tile low in the corner, the line under it on its
  // left edge, and the words switch with a cut.
  const badge = runMove(MOVES["status-line"], {
    id: "s", input: readMoveInput(MOVES["status-line"], { icon: "logo", place: "bottom-left", lines: [{ text: "is controlling…", at: 0.6 }, { text: "is drawing…", at: 2.4 }] }),
    scene: sceneFor(1920, 1080, 5), style: styleFor({ look: "crisp", frame }), fonts: defaultFonts, start: 0.3, media, logo: { media: PICTURES.logo },
  });
  const corner = Object.fromEntries(badge.added.map(({ layer }) => [layer.move.part, layer]));
  assert.ok(corner.icon.width < 130 && corner.icon.x < 200, JSON.stringify([corner.icon.x, corner.icon.width]));
  assert.equal(corner.status.x, corner.icon.x, "the line starts at the tile's left edge");
  assert.ok(corner.status.y > corner.icon.y + corner.icon.height && corner.status.y + corner.status.height > 900, "low in the frame, under the tile");
  assert.ok(corner.status.fontSize < 50, `small type (${corner.status.fontSize} px)`);
  const swap = badge.added.flatMap(({ layer }) => layer.animations).find((animation) => animation.kind === "change-text");
  assert.equal(swap.in.preset, "fade-in");
  // A dip to black already in the scene: the badge leaves as it starts, not over the black.
  const dipped = sceneFor(1920, 1080, 5);
  dipped.layers.push(createLayer("rectangle", { id: "dip", x: 0, y: 0, width: 1920, height: 1080, fill: "#000000", animations: [{ id: "dip.in", kind: "show", start: 4.2 }] }));
  const quiet = runMove(MOVES["status-line"], {
    id: "s", input: readMoveInput(MOVES["status-line"], { icon: "logo", place: "bottom-left", lines: [{ text: "is controlling…", at: 0.6 }, { text: "is drawing…", at: 2.4 }] }),
    scene: dipped, style: styleFor({ look: "crisp", frame }), fonts: defaultFonts, start: 0.3, media, logo: { media: PICTURES.logo },
  });
  assert.ok(quiet.added.every(({ layer }) => layer.animations.some((animation) => animation.kind === "hide" && animation.start === 4.2)), quiet.notes.join("; "));
  // Footage added after it (the same edit or later) goes under the badge; other layers still go on top.
  const placed = sceneFor(1920, 1080, 5);
  placeMove(placed, { id: "s", name: "status-line", settings: {} }, badge);
  const stacked = applyOperations(createDocument({ id: "d", name: "badge", scenes: [placed] }), [
    { type: "add_layer", sceneId: placed.id, layerType: "video", properties: { id: "later-clip", src: "/api/media/clip.mp4", width: 1920, height: 1080 } },
    { type: "add_layer", sceneId: placed.id, layerType: "rectangle", properties: { id: "flash", width: 1920, height: 1080 } },
  ]).scenes[0].layers.map((layer) => layer.move?.part ?? layer.id);
  assert.deepEqual(stacked.slice(-(badge.added.length + 2)), ["later-clip", ...badge.added.map(({ layer }) => layer.move.part), "flash"]);
});

test("caption-words puts its shade under a phone it keeps clear of, so the phone is not darkened", () => {
  const scene = sceneFor(1920, 1080);
  scene.layers.find((layer) => layer.id === "phone").x = 1300;
  const frame = { width: 1920, height: 1080 };
  const made = runMove(MOVES["caption-words"], {
    id: "c", input: readMoveInput(MOVES["caption-words"], { words: [{ text: "turn right", at: 0.5 }, { text: "now.", at: 1.4 }], scrim: true }), scene, style: styleFor({ look: "crisp", frame }),
    fonts: defaultFonts, start: 0.5, media,
  });
  const shade = made.added.find(({ layer }) => layer.move.part === "scrim");
  assert.deepEqual(shade.place, { below: "phone" });
  // The shade hugs the words (a padded, feathered box), never a gradient over the frame.
  const words = made.added.find(({ layer }) => layer.move.part === "w1").layer;
  assert.equal(typeof shade.layer.fill, "string");
  assert.ok(shade.layer.height < 1080 * 0.25 && shade.layer.x < words.x && shade.layer.x + shade.layer.width > words.x + words.width, JSON.stringify(shade.layer));
  // A card in the middle leaves no clear spot: the captions sit over it, and so does the shade.
  const card = sceneFor(1920, 1080);
  Object.assign(card.layers.find((layer) => layer.id === "phone"), { x: 300, width: 1320, y: 100, height: 900 });
  const over = runMove(MOVES["caption-words"], {
    id: "c", input: readMoveInput(MOVES["caption-words"], { words: [{ text: "turn right", at: 0.5 }, { text: "now.", at: 1.4 }], scrim: true }), scene: card, style: styleFor({ look: "crisp", frame }),
    fonts: defaultFonts, start: 0.5, media,
  });
  assert.equal(over.added.find(({ layer }) => layer.move.part === "scrim").place, "top");
  // By default no box: light words in their halo shadow pass contrast over any picture.
  // Words dimmed to 70% (karaoke) could fail over white, so they keep the shade.
  const caption = (fields) => runMove(MOVES["caption-words"], { id: "c", input: readMoveInput(MOVES["caption-words"], { words: [{ text: "turn right", at: 0.5 }], ...fields }),
    scene, style: styleFor({ look: "crisp", frame }), fonts: defaultFonts, start: 0.5, media }).added.map(({ layer }) => layer.move.part);
  assert.ok(!caption({}).includes("scrim"));
  assert.ok(caption({ highlight: "active" }).includes("scrim"));
  assert.ok(!caption({ highlight: "active", scrim: false }).includes("scrim"));
  const sizeOf = (size) => runMove(MOVES["caption-words"], { id: "c", input: readMoveInput(MOVES["caption-words"], { words: [{ text: "hi", at: 0.5 }], size }),
    scene, style: styleFor({ look: "crisp", frame }), fonts: defaultFonts, start: 0.5, media }).added.find(({ layer }) => layer.move.part === "w1").layer.fontSize;
  assert.ok(sizeOf("small") < sizeOf("big") * 0.6, `small ${sizeOf("small")} px, big ${sizeOf("big")} px`);
  const status = runMove(MOVES["status-line"], { id: "s", input: readMoveInput(MOVES["status-line"], { label: "oak", lines: [{ text: "is listening…", at: 0.6 }] }),
    scene, style: styleFor({ look: "crisp", frame }), fonts: defaultFonts, start: 0.3, media });
  assert.ok(!status.added.some(({ layer }) => layer.move.part === "pill"), "no pill behind a light, shadowed status line");
});

test("perceive-insert cuts to the marked subject of the same footage, in sync and muted, then cuts back", () => {
  const frame = { width: 1920, height: 1080 };
  const scene = sceneFor(1920, 1080, 6);
  scene.layers.push(createLayer("video", { id: "street", name: "street", src: "/api/media/street.mp4", x: 0, y: 0, width: 1920, height: 1080, mediaStart: 0, mediaOffset: 10, mediaDuration: 6,
    subjectBoxes: { src: "/api/media/street.mp4", boxes: [{ at: 12.5, box: [60, 20, 20, 20], by: "agent" }] } }));
  const definition = MOVES["perceive-insert"];
  const run = (fields, extra = {}) => runMove(definition, { id: "pi", input: readMoveInput(definition, fields), scene, style: styleFor({ look: "crisp", frame }), fonts: defaultFonts, start: 2, media, ...extra });
  const made = run({ layer: "street" });
  const shot = made.added[0].layer;
  // The box at 60 to 80% x, 20 to 40% y would need 5x: held at 3.2x so the footage stays sharp.
  assert.deepEqual([shot.width, shot.height], [1920 * 3.2, 1080 * 3.2]);
  assert.ok(shot.x <= 0 && shot.x + shot.width >= 1920 && shot.y <= 0 && shot.y + shot.height >= 1080, "the insert covers the frame");
  assert.deepEqual([shot.mediaStart, shot.mediaOffset, shot.volume], [2, 12, 0]);
  assert.deepEqual(shot.animations.map((animation) => [animation.kind, animation.start]), [["show", 2], ["hide", 3]]);
  assert.equal(made.end, 3);
  const pushed = run({ layer: "street", region: [40, 40, 50, 50], entry: "push", label: "bus 42" }, { dur: 1.2 });
  const push = pushed.added[0].layer.animations.find((animation) => animation.id.endsWith(".push"));
  assert.deepEqual([push.start, push.duration, push.from.width, push.to.width], [2, 0.24, 1920, 3840]);
  // The push blurs (no judder) and the region is the insert's subject (no crop_no_subject).
  assert.ok(pushed.added[0].layer.animations.some((animation) => animation.effect === "zoom-blur"));
  assert.deepEqual(pushed.added[0].layer.subjectBoxes.boxes[0].box, [40, 40, 50, 50]);
  assert.ok(pushed.added.some(({ layer }) => layer.text === "bus 42"));
  assert.throws(() => run({ layer: "shot-a" }), /give region/);
});

// Two 1920 × 1080 clips: one with a person marked at the right, one with a face measured at the left.
function compositeScene(width, height) {
  const scene = sceneFor(width, height, 6);
  scene.layers.push(
    createLayer("video", { id: "talk", name: "talk", src: "/api/media/talk.mp4", x: 0, y: 0, width, height, mediaStart: 0, mediaDuration: 6, mediaSourceDuration: 8,
      subjectBoxes: { src: "/api/media/talk.mp4", boxes: [{ at: 1.5, box: [70, 20, 15, 30], by: "agent" }] } }),
    createLayer("video", { id: "react", name: "react", src: "/api/media/react.mp4", x: 0, y: 0, width, height, mediaStart: 5, mediaDuration: 1, mediaOffset: 2, mediaSourceDuration: 8 }));
  return scene;
}
function runComposite(name, fields, scene, extra = {}) {
  const frame = { width: scene.width, height: scene.height };
  return runMove(MOVES[name], { id: name, input: readMoveInput(MOVES[name], fields), scene, style: styleFor({ look: "crisp", frame }), fonts: defaultFonts, start: 1, media,
    fileSize: () => ({ width: 1920, height: 1080 }), samples: (layerId) => (layerId === "react" ? [{ t: 2.5, faces: [[0.1, 0.2, 0.1, 0.2]] }] : []), ...extra });
}
const part = (made, name) => made.added.find((entry) => entry.layer.move.part === name)?.layer;

test("split-screen crops each pane on its clip's marked or measured subject, with a gap of the divider color, the panes arriving one after another", () => {
  const made = runComposite("split-screen", { layers: ["talk", "react"] }, compositeScene(1920, 1080));
  // The plate fills the frame in the divider color; two panes 954.5 px wide with an 11 px gap.
  assert.deepEqual([part(made, "plate").width, part(made, "plate").fill], [1920, "#0B0B0C"]);
  assert.deepEqual([part(made, "pane-1").x, part(made, "pane-1").width, part(made, "pane-2").x], [0, 954.5, 965.5]);
  // talk's marked person (70 to 85% across) stays whole inside its pane; react's measured face pulls its crop left.
  const talk = part(made, "clip-1");
  assert.equal(talk.x, -965);
  assert.ok(talk.x + 0.7 * talk.width >= 0 && talk.x + 0.85 * talk.width <= 954.5, "the marked subject is whole");
  assert.equal(part(made, "clip-2").x, 0);
  // Each copy plays its file from where it is at the start, muted (talk plays underneath with its sound).
  assert.deepEqual([talk.mediaStart, talk.mediaOffset, talk.volume, talk.parentId], [1, 1, 0, "split-screen-pane-1"]);
  assert.equal(part(made, "clip-2").mediaOffset, 2);
  // The second pane shows 0.12 s after the first and slides in from the other side.
  const shows = ["pane-1", "pane-2"].map((name) => part(made, name).animations.find((animation) => animation.kind === "show").start);
  assert.deepEqual(shows, [1, 1.12]);
  const slides = ["pane-1", "pane-2"].map((name) => part(made, name).animations.find((animation) => animation.id.endsWith(".in")).from.y);
  assert.ok(slides[0] < 0 && slides[1] > 0, JSON.stringify(slides));
  // sound:2 lets react's pane be heard (react does not play under the panes then).
  assert.equal(part(runComposite("split-screen", { layers: ["talk", "react"], sound: 2 }, compositeScene(1920, 1080)), "clip-2").volume, 1);
});

test("split-screen slant masks each pane with a leaning outline; a tall frame stacks the panes", () => {
  const made = runComposite("split-screen", { layers: ["talk", "react", "shot-a"], layout: "slant", slant: 10 }, compositeScene(1920, 1080));
  const masks = [1, 2, 3].map((number) => part(made, `mask-${number}`));
  assert.ok(masks.every((mask) => mask.isMask && mask.type === "path" && /^M.* Z$/.test(mask.path)));
  assert.ok(["pane-1", "pane-2", "pane-3"].every((name) => part(made, name).isMaskGroup === true));
  // The middle pane's top edge sits right of its bottom edge (the dividers lean).
  const [[topLeft], , , [bottomLeft]] = masks[1].path.split(/[MLZ]/).filter((piece) => piece.trim()).map((piece) => piece.trim().split(" ").map(Number));
  assert.ok(topLeft > bottomLeft, masks[1].path);
  const tall = runComposite("split-screen", { layers: ["talk", "react"] }, compositeScene(1080, 1920));
  assert.deepEqual([part(tall, "pane-1").width, part(tall, "pane-2").y > part(tall, "pane-1").y], [1080, true]);
});

test("picture-in-picture puts the clip in a bordered, rounded inset in the safe corner over the full shot, cropped on its face, and pops it in", () => {
  const made = runComposite("picture-in-picture", { layer: "react" }, compositeScene(1920, 1080));
  // One holder (pip) carries the border and the inset, so a move or a fix keeps them together.
  const pip = part(made, "pip");
  const inset = part(made, "inset");
  const border = part(made, "border");
  // 30% of the width at the clip's 16:9, at the top right: the 5 px border's outer edge sits on the safe area's edge (96 px right, 54 px top).
  assert.deepEqual([inset.width, inset.height, inset.clipContent, inset.radius > 0], [576, 324, true, true]);
  assert.deepEqual([pip.x + pip.width, pip.y, pip.width, border.parentId, inset.parentId], [1920 - 96, 54, 586, pip.id, pip.id]);
  assert.deepEqual([border.x, border.width, border.fill, inset.x], [0, pip.width, "#FFFFFF", 5]);
  assert.equal(part(made, "clip").parentId, inset.id);
  const pop = pip.animations.find((animation) => animation.id.endsWith(".in"));
  assert.deepEqual([pop.from.scaleX, pop.to.scaleX, pop.duration], [0.88, 1, 0.35]);
  const square = runComposite("picture-in-picture", { layer: "react", corner: "bottom-left", rounded: false, border: 0, shape: "square" }, compositeScene(1920, 1080));
  assert.deepEqual([part(square, "inset").width, part(square, "inset").height, part(square, "inset").radius, part(square, "pip").x], [576, 576, 0, 96]);
});

// The scene's layers with `talk` wrapped in a camera group, the way frame leaves a clip.
function cameraScene(width, height) {
  const scene = compositeScene(width, height);
  scene.layers.push(createLayer("group", { id: "talk-camera", name: "talk-camera", x: 0, y: 0, width, height }));
  scene.layers.find((layer) => layer.id === "talk").parentId = "talk-camera";
  return scene;
}

test("split-screen and picture-in-picture take a clip frame wrapped in a camera group, and say which clips are cropped on a guess", () => {
  const split = runComposite("split-screen", { layers: ["talk", "react"] }, cameraScene(1920, 1080));
  assert.equal(part(split, "clip-1").src, "/api/media/talk.mp4");
  assert.match(split.notes.join(" "), /1 talk-camera on its marked subject/);
  const inset = runComposite("picture-in-picture", { layer: "talk" }, cameraScene(1920, 1080));
  assert.equal(part(inset, "clip").src, "/api/media/talk.mp4");
  assert.throws(() => runComposite("split-screen", { layers: ["react", "react"] }, cameraScene(1920, 1080)), /once/);
  // A clip with no mark and no measured face is cropped on its center: the note opens with the call that fixes it.
  const scene = compositeScene(1920, 1080);
  scene.layers.push(createLayer("video", { id: "plain", name: "plain", src: "/api/media/plain.mp4", x: 0, y: 0, width: 1920, height: 1080, mediaStart: 0, mediaDuration: 6, mediaSourceDuration: 8 }));
  assert.match(runComposite("split-screen", { layers: ["talk", "plain"] }, scene).notes.join(" "), /^look \{mode:"source", layer:"plain"\} then mark_subject \{layer:"plain", t:1, box:\[x,y,w,h\]\}: pane 2 is cropped on its center/);
  assert.match(runComposite("picture-in-picture", { layer: "plain" }, scene).notes.join(" "), /look \{mode:"source", layer:"plain"\} then mark_subject .*: the inset is cropped on its center/);
  assert.throws(() => runComposite("split-screen", { layers: ["talk", "react"], sound: 3 }, compositeScene(1920, 1080)), /sound 1 to 2, or 0 for none/);
});

test("a pane's clip that starts mid-move is muted at its own layer, and a copy never runs past its file", () => {
  const scene = compositeScene(1920, 1080);
  // react starts at 2.5 s, inside the move (1 to 4 s); its file has 3 s left from offset 5.
  Object.assign(scene.layers.find((layer) => layer.id === "react"), { mediaStart: 2.5, mediaDuration: 1.5, mediaOffset: 5, mediaSourceDuration: 8 });
  Object.assign(scene.layers.find((layer) => layer.id === "talk"), { mediaDuration: 2.5 });
  const made = runComposite("split-screen", { layers: ["talk", "react"] }, scene);
  const sound = made.animations.filter((entry) => entry.layerId === "react").map((entry) => [entry.animation.start, entry.animation.to.volume]);
  assert.deepEqual(sound, [[2.5, 0], [4, 1]]);
  const heard = { ...scene.layers.find((layer) => layer.id === "react"), animations: made.animations.filter((entry) => entry.layerId === "react").map((entry) => entry.animation) };
  assert.deepEqual([2.6, 3.5, 4.2].map((time) => volumeAt(heard, time)), [0, 0, 1]);
  assert.match(made.notes.join(" "), /talk plays under the panes with its own sound until 2.5 s, then silence; react muted from 2.5 s/);
  // A copy of a clip whose file ends 1 s after its offset holds the last frame instead of running on.
  scene.layers.find((layer) => layer.id === "talk").mediaSourceDuration = 2;
  const ends = runComposite("split-screen", { layers: ["talk", "react"] }, scene);
  assert.deepEqual([part(ends, "clip-1").mediaDuration, part(ends, "clip-1").mediaFreeze], [1, "last"]);
});

test("four panes and the default inset pass same_motion and cut_off_at_rest, and a pane margin is held to the safe area", async () => {
  const build = (name, fields) => {
    const scene = compositeScene(1280, 720);
    const made = runComposite(name, fields, scene);
    placeMove(scene, { id: name, name, settings: {} }, made);
    return { scene, made };
  };
  const check = async (scene) => {
    const document = parseDocument(createDocument({ id: "d", name: "composite", scenes: [{ ...scene, id: "scene" }] }));
    const { findings } = await runQuality(kinoTimeline(document, "scene", { fonts: defaultFonts }), { codes: ["same_motion", "cut_off_at_rest"], pixels: false });
    return findings.map((finding) => `${finding.rule} ${finding.itemId}`);
  };
  const four = build("split-screen", { layers: ["talk", "react", "shot-a", "shot-b"] });
  assert.deepEqual(await check(four.scene), []);
  const framed = build("split-screen", { layers: ["talk", "react"], margin: 24, radius: 16 });
  assert.deepEqual(await check(framed.scene), []);
  assert.match(framed.made.notes.join(" "), /margin 24px raised to the safe area/);
  assert.equal(part(framed.made, "pane-1").x, 64);
  const inset = build("picture-in-picture", { layer: "shot-a" });
  assert.deepEqual(await check(inset.scene), []);
  // The clip that already fills the frame above the main shot: the note opens with the call that puts it below.
  const scene = compositeScene(1280, 720);
  scene.layers.push(createLayer("video", { id: "far", name: "far", src: "/api/media/far.mp4", x: 0, y: 0, width: 1280, height: 720, mediaStart: 0, mediaDuration: 6, mediaSourceDuration: 8 }));
  assert.match(runComposite("picture-in-picture", { layer: "far" }, scene).notes.join(" "), /^move_layers \{layers:\["far"\], position:"bottom"\}/);
});

test("voice-type sets a spoken line from the transcript, each word on as it is said, held after the last", async () => {
  const { spokenLine } = await import("./blocks/moves/footage.js");
  const scene = sceneFor(1920, 1080, 6);
  scene.layers.push(createLayer("audio", { id: "vo", name: "vo", src: "/api/media/vo.wav", mediaStart: 1, mediaDuration: 5, mediaOffset: 0 }));
  const transcript = { words: [{ text: "Um,", start: 0.1, end: 0.3 }, { text: "I", start: 0.4, end: 0.5 }, { text: "can", start: 0.6, end: 0.8 }, { text: "see", start: 0.9, end: 1.2 }, { text: "the", start: 1.3, end: 1.4 }, { text: "bus.", start: 1.5, end: 1.9 }] };
  const words = spokenLine(scene, scene.layers.at(-1), transcript, "see the bus");
  assert.deepEqual(words, [{ text: "see", at: 1.9, end: 2.2 }, { text: "the", at: 2.3, end: 2.4 }, { text: "bus.", at: 2.5, end: 2.9 }]);
  assert.throws(() => spokenLine(scene, scene.layers.at(-1), transcript, "see a car"), /not said/);
  const definition = MOVES["voice-type"];
  const style = styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } });
  const made = runMove(definition, { id: "vt", input: readMoveInput(definition, { words, over: "plate" }), scene, style, fonts: defaultFonts, start: 0, media });
  const placed = made.added.filter(({ layer }) => layer.type === "text").map(({ layer }) => layer);
  assert.deepEqual(placed.map((layer) => layer.text), ["see", "the", "bus."]);
  assert.deepEqual(placed.map((layer) => layer.animations.find((animation) => animation.kind === "show").start), [1.9, 2.3, 2.5]);
  assert.ok(placed.every((layer) => layer.animations.find((animation) => animation.kind === "hide").start === 3.7), "the line holds 0.8 s after the last word");
  assert.equal(placed[2].fill, style.colors.accent);
  assert.ok(placed[0].x < placed[1].x && placed[1].x < placed[2].x && placed[0].fontSize >= 100, "big, in reading order");
  assert.equal(made.end, 3.7);
  // Over footage the shade hugs the line: a full-frame dim fading in failed luma_jump on real footage.
  const over = runMove(definition, { id: "vt", input: readMoveInput(definition, { words }), scene, style, fonts: defaultFonts, start: 0, media });
  assert.ok(over.added.find(({ layer }) => layer.move.part === "back").layer.height < 1080 / 2);
});

test("type-on's caret jumps letter to letter at any speed without a speed_jump; a hand-made jump on another layer still has one", async () => {
  // 40 letters a second: each caret step used to glide 0.03 s and meet the next one, read as one move.
  const scene = sceneFor(1920, 1080);
  const made = runMove(MOVES["type-on"], { id: "type-on", input: readMoveInput(MOVES["type-on"], { layer: "prompt", cps: 40 }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 0.3, media });
  placeMove(scene, { id: "type-on", name: "type-on", settings: {} }, made);
  const slide = (id, start, from, to) => ({ id, name: "Slide", kind: "custom", start, duration: 0.5, easing: "linear", unit: "layer", stagger: 0, order: "forward", from: { x: from }, to: { x: to } });
  const chip = createLayer("rectangle", { id: "chip", name: "chip", x: 100, y: 900, width: 120, height: 60, fill: "#FFFFFF", animations: [slide("chip.a", 1, 100, 160), slide("chip.b", 1.5, 160, 900)] });
  const document = parseDocument(createDocument({ id: "d", name: "typed", scenes: [{ ...scene, layers: [...scene.layers, chip] }] }));
  const { findings } = await runQuality(kinoTimeline(document, "s", { fonts: defaultFonts }), { codes: ["speed_jump"], pixels: false });
  assert.deepEqual(findings.map((finding) => finding.itemId), ["chip"]);
});

test("type-on types each letter at its keystroke, the caret steps to the last letter's advance, the field grows and each word cues", () => {
  const made = runExample("type-on", sceneFor(1920, 1080));
  const letters = made.animations.find((entry) => entry.animation.id === "type-on.text-letters").animation;
  assert.equal(letters.unit, "letters");
  // About 14 letters a second, a word pause after each space ("Find issues"), never two keys at once.
  const gaps = letters.delays.slice(1).map((delay, index) => round3(delay - letters.delays[index]));
  assert.ok(gaps.every((gap) => gap > 0 && gap <= 0.18), `keystroke gaps ${gaps}`);
  assert.ok(gaps[4] - gaps[3] > 0.04, "the letter after a space waits the word pause");
  const caret = made.added.find((entry) => entry.layer.move.part === "caret").layer;
  const steps = caret.animations.filter((entry) => /\.k\d+$/.test(entry.id));
  assert.ok(steps.length > 20 && steps.every((step, index) => index === 0 || step.to.x > steps[index - 1].to.x), "the caret moves right letter by letter");
  assert.ok(caret.animations.some((entry) => entry.id.includes("idle-off")), "it blinks after the typing");
  const grow = made.animations.filter((entry) => entry.layerId === "prompt-field");
  assert.ok(grow.length && grow.at(-1).animation.to.width > 480, "the field widens to keep the text inside it");
  assert.deepEqual([made.cues[0].name, made.cues.at(-1).name, made.cues.length], ["type-on.1", "type-on.typed", 5]);
  // A short dur speeds the typing up to fit; a picture layer is refused.
  const definition = MOVES["type-on"];
  const options = { id: "type-on", scene: sceneFor(1920, 1080), style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 0.3, media };
  const quick = runMove(definition, { ...options, input: readMoveInput(definition, { layer: "prompt" }), dur: 1.5 });
  assert.equal(quick.end, 1.8);
  assert.match(quick.notes.join(" "), /to fit dur 1.5/);
  // A dur shorter than the wait still types every letter before the end.
  const tight = runMove(definition, { ...options, input: readMoveInput(definition, { layer: "prompt" }), dur: 0.4 });
  const typed = tight.animations.find((entry) => entry.animation.id === "type-on.text-letters").animation;
  assert.ok(typed.start + typed.delays.at(-1) + typed.duration <= tight.end + 1e-6, `last letter at ${typed.start + typed.delays.at(-1)}, end ${tight.end}`);
  // A gradient text gives the caret its first stop's color.
  const gradient = sceneFor(1920, 1080);
  gradient.layers.find((layer) => layer.id === "prompt").fill = { type: "linear", angle: 90, stops: [{ offset: 0, color: "#FFB000" }, { offset: 1, color: "#FF4D94" }] };
  const tinted = runMove(definition, { ...options, scene: gradient, input: readMoveInput(definition, { layer: "prompt" }) });
  assert.equal(tinted.added.find((entry) => entry.layer.move.part === "caret").layer.fill, "#FFB000");
  assert.throws(() => runMove(definition, { ...options, input: { layer: "phone" } }), /give a text layer/);
  // The typed line stays to the scene's end; only until takes it (and its field) away.
  const gone = (made) => made.animations.find((entry) => entry.animation.id === "type-on.text-gone")?.animation.start;
  assert.equal(gone(quick), undefined);
  assert.equal(made.animations.find((entry) => entry.animation.id === "type-on.field-gone"), undefined);
  const kept = runMove(definition, { ...options, input: readMoveInput(definition, { layer: "prompt", until: 4.2 }) });
  assert.deepEqual([gone(kept), kept.end], [4.2, 4.2]);
  const boxed = runMove(definition, { ...options, input: readMoveInput(definition, { layer: "prompt", field: "prompt-field", until: 4.2 }) });
  assert.equal(boxed.animations.find((entry) => entry.animation.id === "type-on.field-gone")?.animation.start, 4.2);
  // plain: no caret, wait, hold or key cues; 200 letters a second is allowed and the last letter lands on the asked end.
  const plain = runMove(definition, { ...options, input: readMoveInput(definition, { layer: "prompt", plain: true, cps: 200, wordPause: 0 }) });
  assert.ok(!plain.added.some((entry) => entry.layer.move?.part === "caret"), "no caret");
  assert.ok(plain.cues.every((cue) => !/^type-on\.\d/.test(cue.name)), "no key cues");
  const fast = plain.animations.find((entry) => entry.animation.id === "type-on.text-letters").animation;
  assert.equal(fast.start, 0.3);
  assert.ok(Math.abs(fast.delays.at(-1) - ([..."Find issues with loading"].length - 1) / 200) < 0.005, `last delay ${fast.delays.at(-1)}`);
  const exact = runMove(definition, { ...options, input: readMoveInput(definition, { layer: "prompt", plain: true, cps: 60 }), dur: 0.5 });
  const exactLetters = exact.animations.find((entry) => entry.animation.id === "type-on.text-letters").animation;
  assert.ok(exactLetters.start + exactLetters.delays.at(-1) + exactLetters.duration <= exact.end + 1e-6, "the last letter lands by the asked end");
  // highlight: the newest letter lands in the highlight color and is on its own fill after highlightFor.
  const lit = runMove(definition, { ...options, input: readMoveInput(definition, { layer: "prompt", highlight: "#FFD23F", highlightFor: 0.1 }) });
  const flash = lit.animations.find((entry) => entry.animation.id === "type-on.text-highlight").animation;
  const litLetters = lit.animations.find((entry) => entry.animation.id === "type-on.text-letters").animation;
  assert.deepEqual([flash.from.fill, flash.to.fill, flash.unit, flash.start], ["#FFD23F", sceneFor(1920, 1080).layers.find((layer) => layer.id === "prompt").fill, "letters", round3(litLetters.start + 0.1)]);
  assert.deepEqual(flash.delays, litLetters.delays);
  assert.ok(!made.animations.some((entry) => entry.animation.id === "type-on.text-highlight"), "off unless asked");
});

test("stream holds the hot color on the newest words and settles the rest; rewrite blurs the old words out; decode settles random same-case letters into any text", () => {
  const scene = sceneFor(1920, 1080);
  const made = runExample("stream", scene);
  const arrive = made.animations.find((entry) => entry.animation.id === "stream.text-arrive").animation;
  const settle = made.animations.find((entry) => entry.animation.id === "stream.text-settle").animation;
  // "Find issues with loading": 4 words at 4 a second; each settles two words after it arrives.
  assert.deepEqual([arrive.unit, arrive.stagger, arrive.to.fill, settle.from.fill, settle.to.fill], ["words", 0.25, "#FF6B4A", "#FF6B4A", "#EDEEF0"]);
  assert.equal(round3(settle.start - arrive.start), 0.5);
  assert.equal(made.end, round3(0.3 + 0.25 * 5 + 0.375));
  const plan = textAnimationPlan({ ...scene.layers.find((layer) => layer.id === "prompt"), animations: [arrive, settle] }, defaultFonts);
  const fillAt = (index, time) => String(textAnimationUnitState(plan, index, time).fill).toUpperCase();
  assert.equal(fillAt(2, 0.3 + 0.25 * 2 + 0.2), "#FF6B4A", "the newest word is still hot");
  assert.equal(fillAt(0, 1.6), "#EDEEF0", "an earlier word has settled to the text's color");
  const style = styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } });
  assert.throws(() => runMove(MOVES.stream, { id: "s1", input: readMoveInput(MOVES.stream, { layer: "prompt", from: "red" }), scene, style, fonts: defaultFonts, start: 0, media }), /not accent, accent2, dim/);
  // Letters count every space too (the renderer gives each its turn), so the last letter settles by the end.
  const letters = runMove(MOVES.stream, { id: "s1", input: readMoveInput(MOVES.stream, { layer: "prompt", unit: "letters" }), scene, style, fonts: defaultFonts, start: 0.3, dur: 0.8, media });
  const lettersSettle = letters.animations.find((entry) => entry.animation.id === "s1.text-settle").animation;
  assert.ok(lettersSettle.start + lettersSettle.stagger * ([..."Find issues with loading"].length - 1) + lettersSettle.duration <= letters.end + 1e-6);
  // A secondary line at part opacity streams to that opacity, not to full.
  const faint = sceneFor(1920, 1080);
  faint.layers.find((layer) => layer.id === "prompt").opacity = 0.6;
  const faded = runMove(MOVES.stream, { id: "s1", input: readMoveInput(MOVES.stream, { layer: "prompt", from: "dim" }), scene: faint, style, fonts: defaultFonts, start: 0.3, media });
  assert.deepEqual([faded.animations[0].animation.to.opacity, faded.animations[1].animation.to.opacity], [0.24, 0.6]);
  const swapped = runExample("rewrite", scene);
  const out = swapped.animations.find((entry) => entry.animation.id === "rewrite.text-out").animation;
  assert.ok(out.to.blur > 0 && out.to.opacity === 0, "the old words blur out");
  // The layer's own words (shown from 0) stay long enough to read: 24 characters at 20 a second.
  assert.equal(out.start, 1.2);
  const copy = swapped.added.find((entry) => entry.layer.move.part === "new").layer;
  assert.equal(copy.text, "Optimistic loading refactor");
  assert.equal(copy.animations.find((entry) => entry.id.endsWith(".arrive")).unit, "letters");
  // After type-on hid the line (2.66 s), nothing blurs out: the new words draw and stream from the start.
  const typed = sceneFor(1920, 1080);
  typed.layers.find((layer) => layer.id === "prompt").animations = [{ id: "t.gone", ...hideAt(2.66) }];
  const late = runMove(MOVES.rewrite, { id: "r", input: readMoveInput(MOVES.rewrite, { layer: "prompt", new: "Loading fixed", rate: 7 }), scene: typed, style, fonts: defaultFonts, start: 2.75, dur: 1.4, media });
  const fresh = late.added.find((entry) => entry.layer.move.part === "new").layer;
  assert.deepEqual([fresh.visible, fresh.opacity, fresh.animations.find((entry) => entry.id.endsWith(".arrive")).start], [true, 1, 2.75]);
  assert.ok(!late.animations.some((entry) => entry.animation.id === "r.text-out") && /not showing at 2.75 s/.test(late.notes.join(" ")));
  // A dur that would squeeze the words past reading speed is refused with the dur that reads.
  assert.throws(() => runMove(MOVES.rewrite, { id: "r", input: readMoveInput(MOVES.rewrite, { layer: "prompt", new: "Loading fixed" }), scene, style, fonts: defaultFonts, start: 0.3, dur: 1.4, media }), /16.7 words a second .* give dur 1.5 s or more \(2.\d s at 4 a second\)/);
  const decoded = runExample("decode", scene);
  const noise = decoded.added.find((entry) => entry.layer.move.part === "noise").layer;
  assert.equal(noise.role, "decor");
  assert.match(noise.text, /^[A-Z][a-z]{3} [a-z]{6} [a-z]{4} [a-z]{7}$/, "random letters keep each letter's case");
  const last = noise.animations.filter((entry) => entry.kind === "change-text").at(-1);
  assert.ok(last.text.startsWith("Find issues with"), "the letters settle left to right");
  assert.ok(decoded.animations.find((entry) => entry.animation.id === "decode.text-in").animation.start < decoded.end, "the layer is full before the noise hides");
  // from:"dots": only dots, dashes and spaces grow into the letters; the default stays random letters.
  const dotted = runMove(MOVES.decode, { id: "decode", input: readMoveInput(MOVES.decode, { layer: "prompt", from: "dots" }), scene, style, fonts: defaultFonts, start: 0.3, media });
  const dotNoise = dotted.added.find((entry) => entry.layer.move.part === "noise").layer;
  const dotSteps = dotNoise.animations.filter((entry) => entry.kind === "change-text");
  assert.match(dotNoise.text, /^[ .-]+$/, "the first frame is dots, dashes and gaps");
  assert.ok(dotSteps.some((entry) => /^[A-Za-z]+[ .-]*[.-]/.test(entry.text)) && /^Find issues w/.test(dotSteps.at(-1).text), "dots grow, then the letters settle left to right");
});

test("assemble scatters each letter by its own seeded offset, turn and size and settles them into the word; out flies them apart", () => {
  const scene = sceneFor(1920, 1080);
  const prompt = scene.layers.find((layer) => layer.id === "prompt");
  const made = runExample("assemble", scene);
  const { layerId, animation } = made.animations.find((entry) => entry.animation.id === "assemble.text-in");
  const fade = made.animations.find((entry) => entry.animation.id === "assemble.text-fade-in").animation;
  assert.deepEqual([layerId, made.animations.length, animation.unit, animation.textAnchor, animation.kind], ["prompt", 2, "letters", "letters", "in"]);
  // The letters show fast, so the scatter is seen, and with the same stagger as their flight.
  assert.ok(fade.duration < 0.2 && fade.stagger === animation.stagger && !fade.scatter);
  assert.deepEqual([animation.scatter.x, animation.scatter.y, animation.scatter.rotation, animation.scatter.scale], [60, 80, 30, 0.5]);
  // The scatter survives a save: the document keeps it on the animation.
  const saved = parseDocument(JSON.stringify(createDocument({ scenes: [createScene({ id: "s", name: "S", layers: [{ ...prompt, animations: [animation] }] })] })));
  assert.deepEqual(saved.scenes[0].layers[0].animations[0].scatter, animation.scatter);
  const plan = textAnimationPlan({ ...prompt, animations: [animation, fade] }, defaultFonts);
  const at = (index, time) => textAnimationUnitState(plan, index, time);
  // Mid-flight every letter is somewhere else, turned and sized its own way; at the end all are home.
  const early = [0, 1, 2].map((index) => at(index, 0.35));
  assert.equal(new Set(early.map((state) => Math.round(state.x))).size, 3, "the letters start at different places");
  assert.ok(early.some((state) => Math.abs(state.rotation) > 1) && early.some((state) => Math.abs(state.scaleX - 1) > 0.05));
  for (const index of [0, 5, 23]) {
    const home = at(index, made.end + 0.01);
    assert.deepEqual([round3(home.x), round3(home.y), round3(home.rotation), round3(home.scaleX), home.opacity, home.blur], [prompt.x, prompt.y, 0, 1, 1, 0]);
  }
  assert.ok(made.end - made.start <= 1.2, "the word has formed in about a second");
  assert.equal(runExample("assemble", scene).animations[0].animation.scatter.seed, animation.scatter.seed, "the same seed scatters the same way");
  assert.notEqual(runExample("assemble", scene, { seed: 2 }).animations[0].animation.scatter.seed, animation.scatter.seed);
  assert.ok(at(0, 0.3 + fade.duration).opacity === 1 && Math.abs(at(0, 0.3 + fade.duration).y - prompt.y) > 5, "a letter is full while still away");
  const style = styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } });
  const apart = runMove(MOVES.assemble, { id: "a", input: readMoveInput(MOVES.assemble, { layer: "prompt", mode: "out" }), scene, style, fonts: defaultFonts, start: 1, media });
  const fly = apart.animations.find((entry) => entry.animation.id === "a.text-out").animation;
  const gone = apart.animations.find((entry) => entry.animation.id === "a.text-fade-out").animation;
  assert.deepEqual([fly.kind, fly.to.blur > 0, gone.to.opacity, round3(gone.start + gone.duration)], ["out", true, 0, round3(fly.start + fly.duration)]);
  assert.equal(apart.animations.find((entry) => entry.animation.id === "a.text-hide").animation.start, apart.end);
  const calm = runExample("assemble", scene, { reduced: true });
  assert.deepEqual(Object.keys(calm.animations[0].animation.from), ["opacity"], "reduced motion only fades");
  assert.throws(() => readMoveInput(MOVES.assemble, { layer: "prompt", spread: { x: 10, z: 4 } }), /spread is \{x\?, y\?, angle\?, scale\?\}/);
});

test("split_image cuts a picture into clipped pieces in place; build-in resolves them top-down after the empty beat", async () => {
  const { splitImage } = await import("./splitImage.js");
  const scene = createScene({ id: "s", name: "Scene", width: 1920, height: 1080, duration: 5, layers: [
    createLayer("image", { id: "app", name: "app", src: "/api/media/app.png", x: 160, y: 90, width: 1600, height: 900 }),
  ] });
  const made = splitImage(scene, "app", [{ name: "row2", rect: [5, 40, 90, 10] }, { name: "row1", rect: [5, 20, 90, 10] }], { source: { width: 1000, height: 562 } });
  assert.deepEqual(made.pieces, ["app-row2", "app-row1"]);
  const piece = made.layers.find((layer) => layer.id === "app-row1");
  const pixels = made.layers.find((layer) => layer.id === "app-row1-px");
  // The piece's box is its part of the picture; the whole picture inside sits exactly where it was.
  assert.deepEqual([piece.type, piece.clipContent, piece.x, piece.y, piece.width, piece.height], ["group", true, 240, 270, 1440, 90]);
  assert.deepEqual([pixels.parentId, piece.x + pixels.x, piece.y + pixels.y, pixels.width, pixels.height, pixels.src], ["app-row1", 160, 90, 1600, 900, "/api/media/app.png"]);
  assert.ok(!made.layers.some((layer) => layer.id === "app"));
  assert.match(made.notes.join(" "), /1\.6x its pixels/);
  assert.throws(() => splitImage(scene, "app", [{ name: "a", rect: [50, 0, 60, 10] }]), /inside 0 to 100/);

  const next = { ...scene, layers: made.layers };
  const definition = MOVES["build-in"];
  const built = runMove(definition, {
    id: "build", input: readMoveInput(definition, { layers: ["app-row2", "app-row1"], empty: 0.6, finish: "resolve" }), scene: next,
    style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media,
  });
  const resolve = built.animations.filter((entry) => entry.animation.name === "Resolve");
  assert.deepEqual(resolve.map((entry) => [entry.layerId, entry.animation.start]), [["app-row1", 1.6], ["app-row2", 1.8]]);
  assert.deepEqual(resolve[0].animation.from, { opacity: 0.3, blur: 6, y: 280.8 });
  assert.deepEqual(resolve[0].animation.to, { opacity: 1, blur: 0, y: 270 });
  assert.deepEqual(resolve.map((entry) => entry.animation.duration), [0.4, 0.424]);
  assert.equal(built.end, 2.224);
  assert.ok(built.animations.some((entry) => entry.layerId === "app-row1" && entry.animation.kind === "show" && entry.animation.start === 1.6));
  // Five equal rows alone in a scene still pass the blocking same_motion gate: later rows settle longer.
  const rows = splitImage(scene, "app", [0, 1, 2, 3, 4].map((index) => ({ name: `r${index}`, rect: [0, index * 12, 100, 12] })));
  const rowScene = { ...scene, layers: rows.layers };
  const rowMade = runMove(definition, {
    id: "rows", input: readMoveInput(definition, { layers: rows.pieces, empty: 0.6 }), scene: rowScene,
    style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 0, media,
  });
  placeMove(rowScene, { id: "rows", name: "build-in", settings: {} }, rowMade);
  const rowDocument = parseDocument(createDocument({ id: "d", name: "rows", scenes: [{ ...rowScene, id: "scene" }] }));
  assert.deepEqual(sameMotion(kinoTimeline(rowDocument, "scene", { fonts: defaultFonts }), { sceneName: "Scene" }), []);
});

test("carry tweens one layer's box, radius and fill into the next's, crossfades in the middle third and the join into it is no speed_jump", async () => {
  const slide = { id: "tile-in", name: "Slide", kind: "custom", start: 0, duration: 1, easing: [0.4, 0, 1, 1], unit: "layer", stagger: 0, order: "forward", from: { y: 0 }, to: { y: 300 } };
  const scene = createScene({ id: "scene", name: "Scene", width: 1920, height: 1080, duration: 3, layers: [
    createLayer("rectangle", { id: "tile", name: "tile", x: 800, y: 300, width: 320, height: 320, radius: 72, fill: "#2A2D33", animations: [slide] }),
    createLayer("rectangle", { id: "pill", name: "pill", x: 860, y: 900, width: 200, height: 60, radius: 30, fill: "#FFFFFF" }),
  ] });
  const made = runMove(MOVES.carry, { id: "carry", input: readMoveInput(MOVES.carry, { from: "tile", to: "pill" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media });
  placeMove(scene, { id: "carry", name: "carry", settings: {} }, made);
  const at = (id, time) => evaluateLayer(scene.layers.find((layer) => layer.id === id), time);
  // Both ride one box: the tile's at the start, the pill's (radius and fill too) at the end.
  for (const id of ["tile", "pill"]) {
    assert.deepEqual([at(id, 1).x, at(id, 1).y, at(id, 1).width, at(id, 1).radius], [800, 300, 320, 72]);
    assert.deepEqual([at(id, 1.5).x, at(id, 1.5).y, at(id, 1.5).width, at(id, 1.5).radius, at(id, 1.5).fill.toUpperCase()], [860, 900, 200, 30, "#FFFFFF"]);
  }
  // The pill is hidden until the middle third and drawn over the tile, which then fades and hides.
  assert.deepEqual([at("pill", 0.5).opacity, at("pill", 1.15).opacity, at("pill", 1.34).opacity], [0, 0, 1]);
  assert.ok(scene.layers.findIndex((layer) => layer.id === "pill") > scene.layers.findIndex((layer) => layer.id === "tile"));
  assert.equal(at("tile", 1.3).opacity, 1);
  assert.equal(at("tile", 1.6).visible, false);
  // The tile was already sliding when the carry took over: its joins are a hand-off, not a speed_jump.
  // A linear move that starts as the carry lands (at almost no speed) is still a jump.
  const jumps = async (layers) => {
    const document = parseDocument(createDocument({ id: "d", name: "carry", scenes: [{ ...scene, layers }] }));
    const { findings } = await runQuality(kinoTimeline(document, "scene", { fonts: defaultFonts }), { codes: ["speed_jump"], pixels: false });
    return findings.map((finding) => finding.itemId);
  };
  // Also when another move made the tile (its animations are found by id, not by the layer's move).
  assert.deepEqual(await jumps(scene.layers.map((layer) => (layer.id === "tile" ? { ...layer, move: { name: "status-line", instance: "line", part: "tile" } } : layer))), []);
  const away = { id: "pill-away", name: "Away", kind: "custom", start: 1.5, duration: 0.5, easing: "linear", unit: "layer", stagger: 0, order: "forward", from: { x: 860 }, to: { x: 1400 } };
  assert.deepEqual(await jumps(scene.layers.map((layer) => (layer.id === "pill" ? { ...layer, animations: [...layer.animations, away] } : layer))), ["pill"]);
  // toRect: the card lands centered in the phone's screen and stays on top; the phone rides around it.
  const phone = sceneFor(1920, 1080);
  placeMove(phone, { id: "carry", name: "carry", settings: {} }, runExample("carry", phone));
  const order = (id) => phone.layers.findIndex((layer) => layer.id === id);
  assert.ok(order("app-card") > order("phone"));
  const card = evaluateLayer(phone.layers[order("app-card")], 1.2);
  const device = evaluateLayer(phone.layers[order("phone")], 1.2);
  assert.ok(Math.abs(card.x + card.width / 2 - (device.x + device.width / 2)) < 1 && card.opacity === 1 && device.opacity === 1, JSON.stringify([card, device].map(({ x, y, width, height, scaleX, opacity }) => ({ x, y, width, height, scaleX, opacity }))));
  // A second carry out of the phone takes the landed card along into the pill, then both go.
  phone.layers.push(createLayer("rectangle", { id: "pill", name: "pill", x: 760, y: 495, width: 400, height: 90, radius: 45, fill: "#F2F2F2" }));
  const again = runMove(MOVES.carry, { id: "carry-2", input: readMoveInput(MOVES.carry, { from: "phone", to: "pill" }), scene: phone, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 2.1, dur: 0.5, media });
  assert.match(again.notes.join(" "), /app-card rides along/);
  // Both held to 2.3 s, inside the carry: each stays until the move hides it, and the two shows have their own IDs (the document reads).
  const held = structuredClone(phone);
  for (const layer of held.layers) if (layer.id === "phone" || layer.id === "app-card") layer.animations.push({ id: `${layer.id}.held`, name: "Hide", kind: "hide", start: 2.3 });
  placeMove(held, { id: "carry-2", name: "carry", settings: {} }, runMove(MOVES.carry, { id: "carry-2", input: readMoveInput(MOVES.carry, { from: "phone", to: "pill" }), scene: held, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 2.1, dur: 0.5, media }));
  const heldLayers = parseDocument(createDocument({ id: "d", name: "held", scenes: [held] })).scenes[0].layers;
  for (const id of ["phone", "app-card"]) assert.ok(visibleByOperations(heldLayers.find((layer) => layer.id === id).animations, 2.5), `${id} shows until the carry hides it`);
  placeMove(phone, { id: "carry-2", name: "carry", settings: {} }, again);
  const box = (id, time) => { const state = evaluateLayer(phone.layers[order(id)], time); const w = state.width * state.scaleX, h = state.height * state.scaleY; return { cx: state.x + state.width / 2, cy: state.y + state.height / 2, w, h, opacity: state.opacity, visible: state.visible }; };
  const [ridden, landed] = [box("app-card", 2.55), box("phone", 2.55)];
  assert.ok(Math.abs(ridden.cx - landed.cx) < 40 && ridden.w < landed.w * 1.05, JSON.stringify({ ridden, landed }));
  assert.equal(box("app-card", 2.7).visible, false);
  assert.ok(order("pill") > order("app-card"), "the pill fades in over the card it takes along");
  // to: a split_image piece inside a laid-out group lands at its place on screen (in its group's
  // coordinates); a plain layer in a group names the group and the toRect for it.
  const layout = createScene({ id: "scene", name: "Scene", width: 1920, height: 1080, duration: 3, layers: [
    createLayer("rectangle", { id: "tile", name: "tile", x: 800, y: 300, width: 320, height: 320, fill: "#2A2D33" }),
    createLayer("group", { id: "shot", name: "shot", x: 100, y: 50, width: 1720, height: 980 }),
    createLayer("group", { id: "shot-view", name: "shot-view", parentId: "shot", x: 20, y: 60, width: 800, height: 700, clipContent: true }),
    createLayer("rectangle", { id: "shot-view-px", name: "shot-view-px", parentId: "shot-view", x: 0, y: 0, width: 800, height: 700 }),
    createLayer("rectangle", { id: "shot-num", name: "shot-num", parentId: "shot", x: 900, y: 60, width: 400, height: 100 }),
  ] });
  const onto = (to) => runMove(MOVES.carry, { id: "carry", input: readMoveInput(MOVES.carry, { from: "tile", to }), scene: layout, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media });
  placeMove(layout, { id: "carry", name: "carry", settings: {} }, onto("shot-view"));
  const view = layout.layers.find((layer) => layer.id === "shot-view");
  const [startState, endState] = [evaluateLayer(view, 1), evaluateLayer(view, 1.5)];
  // Its center on screen starts on the tile's (960, 460) and ends at its own place (520, 460), unscaled.
  const center = (state) => [Math.round(100 + state.x + state.width / 2), Math.round(50 + state.y + state.height / 2), Math.round(state.scaleX * 1000) / 1000];
  assert.deepEqual([center(startState).slice(0, 2), center(endState)], [[960, 460], [520, 460, 1]]);
  assert.ok(layout.layers.findIndex((layer) => layer.id === "shot") > layout.layers.findIndex((layer) => layer.id === "tile"), "the piece's group goes over the tile");
  assert.throws(() => onto("shot-num"), /give to: "shot" with toRect: \[52\.3, 6\.1, 23\.3, 10\.2\]/);
  // A piece whose group is scaled (ui-plane on the group) names the group's toRect too.
  layout.layers.find((layer) => layer.id === "shot").scaleX = 1.1;
  assert.throws(() => onto("shot-view"), /scaled or turned .*give to: "shot" with toRect: \[1\.2, 6\.1, 46\.5, 71\.4\]/);
});

test("ui-plane tilts the UI over a void with a falloff that moves with it, rests, swings flat; the vignette hides nothing; frame sees through the tilt; stays sharp; lands flat after frame", async () => {
  const scene = sceneFor(1920, 1080);
  const made = runExample("ui-plane", scene);
  assert.deepEqual(made.added.map(({ layer, place }) => [layer.move.part, place]), [["void", { below: "shot-b" }], ["falloff", { above: "shot-b" }], ["vignette", { above: "ui-plane-falloff" }]]);
  const plane = Object.fromEntries(made.animations.filter(({ layerId }) => layerId === "shot-b").map(({ animation }) => [animation.name, animation]));
  assert.ok(plane["Plane drift"].from.rotateX === 32 && plane["Plane drift"].from.rotateY === 18, "the linear angle: 32 degrees back, turned away to the right");
  // The drift comes to rest just before the swing, so the swing starts from still (no speed_jump).
  assert.ok(plane["Plane drift"].start + plane["Plane drift"].duration < 2.6 - 0.02);
  assert.deepEqual([plane["Swing flat"].start, plane["Swing flat"].to.rotateX, plane["Swing flat"].to.rotateY, plane["Swing flat"].to.rotation], [2.6, 0, 0, 0]);
  const falloff = made.added[1].layer;
  assert.deepEqual(falloff.animations.find((animation) => animation.name === "Plane drift").to, plane["Plane drift"].to, "the falloff is tilted and moved with the plane");
  placeMove(scene, { id: "ui-plane", name: "ui-plane", settings: {} }, made);
  const document = parseDocument(createDocument({ id: "d", name: "plane", scenes: [{ ...scene, id: "scene" }] }));
  const model = kinoTimeline(document, "scene", { fonts: defaultFonts });
  assert.equal(model.items.find((item) => item.id === "ui-plane-vignette").opaque, false, "a gradient that is clear in the middle is not a plate");
  // frame under tilt: the top of a plane tipped back is further away, so framing it zooms in more.
  const cam = createLayer("group", { id: "cam", x: 0, y: 0, width: 1920, height: 1080 });
  const tilted = { ...createLayer("image", { id: "ui", x: 460, y: 240, width: 1000, height: 600, parentId: "cam" }), rotateX: 32, perspective: 1500 };
  const fit = (layer, rect) => frameTransform({ group: cam, layer, layers: [cam, layer], rect, frame: { width: 1920, height: 1080 } }).scaleX;
  assert.ok(fit(tilted, [0, 0, 100, 20]) > fit(tilted, [0, 80, 100, 20]) * 1.1);
  const flat = { ...tilted, rotateX: 0 };
  assert.equal(fit(flat, [0, 0, 100, 20]), fit(flat, [0, 80, 100, 20]));
  // A full-frame 1920 px screenshot stays under 1.3x through the drift, its end and the pushed flat pose.
  const WALL = { width: 1920, height: 1080 };
  const sharp = async (duration, fields) => {
    const shot = sceneFor(1920, 1080, duration);
    shot.layers = shot.layers.filter((layer) => layer.id === "shot-b"); // shot-a would cover it
    const run = runMove(MOVES["ui-plane"], { id: "ui-plane", input: readMoveInput(MOVES["ui-plane"], fields), scene: shot, style: styleFor({ look: "crisp", frame: WALL }), fonts: defaultFonts, start: 0.3, dur: null, media: (ref) => (ref === "/api/media/wall.png" ? { ...WALL, src: ref } : media(ref)) });
    placeMove(shot, { id: "ui-plane", name: "ui-plane", settings: {} }, run);
    const sharpDocument = parseDocument(createDocument({ id: "d", name: "plane", scenes: [{ ...shot, id: "scene" }] }));
    const { findings } = await runQuality(kinoTimeline(sharpDocument, "scene", { fonts: defaultFonts }), { codes: ["soft_upscale"], pixels: false, context: { mediaSizes: { "/api/media/wall.png": WALL } } });
    return findings.map((finding) => finding.measured);
  };
  assert.deepEqual(await sharp(8, { layer: "shot-b" }), []);
  assert.deepEqual(await sharp(5, { layer: "shot-b", flat: 2.6 }), []);
  // frame (a camera group zoomed 2x at 1.2 s) then the swing: the camera goes home, the plane lands centered at 90%.
  const framed = document.scenes[0];
  framed.layers = groupLayers(document, "scene", ["shot-b", "ui-plane-falloff"], { id: "shot-b-camera" }).layers;
  const group = framed.layers.find((layer) => layer.id === "shot-b-camera");
  group.animations = [{ id: "zoom", name: "Camera move", kind: "custom", start: 1.2, duration: 0.7, easing: "expo-out", unit: "layer", stagger: 0, order: "forward", from: { x: group.x, y: group.y, scaleX: 1, scaleY: 1 }, to: { x: group.x - 900, y: group.y - 500, scaleX: 2, scaleY: 2 } }];
  assert.equal(homeCamera(group, framed.layers, { width: 1920, height: 1080 }), 1);
  const landed = (() => {
    const shotB = framed.layers.find((layer) => layer.id === "shot-b");
    const matrix = worldMatrix(shotB, framed.layers, (layer) => evaluateLayer(layer, 2.6 + 0.45));
    const [a, b] = [point(matrix, 0, 0), point(matrix, shotB.width, shotB.height)];
    return { cx: (a.x + b.x) / 2, cy: (a.y + b.y) / 2, height: (b.y - a.y) / 1080 };
  })();
  assert.ok(Math.abs(landed.cx - 960) < 2 && Math.abs(landed.cy - 540) < 2 && Math.abs(landed.height - 0.9) < 0.01, JSON.stringify(landed));
  // A roll item: a group of split_image pieces at 0.8x of a 720 px recording, hidden 1-1.8 s.
  // The void and vignette hide and show with it, and the flat plane stays at or under 1.3x its pixels.
  const rec = createScene({ id: "rec", name: "Scene", width: 1920, height: 1080, duration: 5, layers: [
    createLayer("group", { id: "lidar", name: "lidar", x: 660, y: 340, width: 600, height: 400, animations: [{ ...hideAt(1), id: "h" }, { id: "s", name: "Show", kind: "show", start: 1.8 }] }),
    createLayer("group", { id: "lidar-view", name: "lidar-view", parentId: "lidar", x: 0, y: 0, width: 600, height: 400, clipContent: true }),
    createLayer("image", { id: "lidar-px", name: "lidar-px", parentId: "lidar-view", src: "/api/media/rec.png", x: 0, y: 0, width: 576, height: 1024 }),
  ] });
  const onRec = runMove(MOVES["ui-plane"], { id: "ui-plane", input: readMoveInput(MOVES["ui-plane"], { layer: "lidar", flat: 2.6 }), scene: rec, style: styleFor({ look: "crisp", frame: WALL }), fonts: defaultFonts, start: 0.3, media, fileSize: (src) => (src === "/api/media/rec.png" ? { width: 720, height: 1280 } : null) });
  const recVoid = onRec.added.find(({ layer }) => layer.move.part === "void").layer;
  assert.deepEqual([0.5, 1.2, 2].map((time) => evaluateLayer(recVoid, time).visible), [true, false, true]);
  assert.match(onRec.notes.join(" "), /flat at 2\.6 s: the plane lands at [\d.]+x, \d+% of the frame \(not 90%: lidar-px in lidar shows its 720x1280 px file at 0\.8x/);
  const pushed = onRec.animations.find(({ animation }) => animation.name === "Slow push").animation.to.scaleX;
  assert.ok(pushed * 0.8 <= 1.3 && pushed * 0.8 > 1.2, String(pushed));
});

test("accent-hit flashes one word in two frames and decays back in 4-8; light-sweep crosses once; reduced is a plain color change; no same_motion, flashing or spring_on_fade", async () => {
  const drift = { id: "line-drift", name: "Drift", kind: "custom", start: 0, duration: 3, easing: [0.37, 0, 0.63, 1], unit: "layer", stagger: 0, order: "forward", from: { y: 500 }, to: { y: 480 } };
  const build = () => createScene({ id: "scene", name: "Scene", width: 1920, height: 1080, duration: 3, layers: [
    createLayer("text", { id: "line", name: "line", x: 460, y: 500, width: 1000, height: 120, text: "careful, bicycle ahead.", fontSize: 96, textResize: "width-height", fill: "#FFFFFF", animations: [drift] }),
    createLayer("text", { id: "mark", name: "mark", x: 800, y: 760, width: 300, height: 140, text: "oak", fontSize: 120, textResize: "width-height", fill: "#FFFFFF" }),
  ] });
  const style = styleFor({ look: "crisp", brand: { colors: { bg: "#0B0B0D", text: "#FFFFFF", accent: "#FF4F9A" } }, frame: { width: 1920, height: 1080 } });
  const run = (scene, name, fields, start, reduced = false) => runMove(MOVES[name], { id: name, input: readMoveInput(MOVES[name], fields), scene, style, fonts: defaultFonts, start, media, reduced });
  const scene = build();
  const hit = run(scene, "accent-hit", { layer: "line", word: "bicycle" }, 1);
  const sweep = run(scene, "light-sweep", { layer: "mark", width: "40px" }, 1.5);
  const [overlay] = hit.added.map(({ layer }) => layer);
  // Only "bicycle" takes the brand accent; the rest of the copy is transparent, and the line keeps its color.
  assert.deepEqual(overlay.textStyleRanges, [{ start: 9, end: 16, style: { fill: "#FF4F9A" } }]);
  assert.equal(overlay.fill, "#00000000");
  placeMove(scene, { id: "accent-hit", name: "accent-hit", settings: {} }, hit);
  placeMove(scene, { id: "light-sweep", name: "light-sweep", settings: {} }, sweep);
  const at = (id, time) => evaluateLayer(scene.layers.find((layer) => layer.id === id), time);
  assert.deepEqual([at("accent-hit-overlay", 0.9).opacity, at("accent-hit-overlay", 1.067).opacity, at("accent-hit-overlay", 1.15).opacity], [0, 1, 1]);
  const decayFrames = Math.round((hit.end - 1.167) * 30);
  assert.ok(decayFrames >= 4 && decayFrames <= 8, String(decayFrames));
  assert.equal(at("accent-hit-overlay", hit.end + 0.01).visible, false);
  // The copy rides the line's drift, so the word stays on its letters.
  assert.equal(at("accent-hit-overlay", 1.1).y, at("line", 1.1).y);
  const glow = overlay.animations.filter((animation) => animation.effect === "glow");
  assert.deepEqual(glow.map((animation) => [animation.to.radius, animation.to.color, animation.keepStill]), [[30, "#FF4F9A", "off"], [30, "#FF4F9A", "off"]]);
  // The sweep's brightest stop crosses the wordmark once, left to right, at one speed.
  const peak = (time) => at("light-sweep-overlay", time).fill.stops[2].offset;
  const peaks = [1.6, 1.9, 2.2, 2.5].map(peak);
  assert.ok(peaks.every((value, index) => index === 0 || value > peaks[index - 1]), JSON.stringify(peaks));
  assert.ok(Math.abs((peaks[2] - peaks[1]) - (peaks[3] - peaks[2])) < 0.02, JSON.stringify(peaks));
  assert.equal(at("light-sweep-overlay", 1.4).visible, false);
  assert.deepEqual(sweep.tags, ["light-sweep"]);
  // A full-frame plate 1174 px high (a clip pushed in past 1080): the halo takes the glow's largest radius, 400.
  const tall = build();
  tall.layers.push(createLayer("rectangle", { id: "plate", name: "plate", x: -83, y: -47, width: 2087, height: 1174, fill: "#334455" }));
  const halo = run(tall, "light-sweep", { layer: "plate" }, 1).added.flatMap(({ layer }) => layer.animations).find((animation) => animation.name === "Halo");
  assert.equal(halo.to.radius, 400);
  // Reduced motion: no glow and no sweep, the word just turns the color and back.
  const calm = [run(build(), "accent-hit", { layer: "line" }, 1, true), run(build(), "light-sweep", { layer: "mark" }, 1, true)];
  for (const made of calm) {
    const animations = made.added.flatMap(({ layer }) => layer.animations);
    assert.ok(animations.every((animation) => animation.kind !== "effect" && typeof animation.from?.fill !== "object"), animations.map((animation) => animation.name).join());
  }
  // Reduced and short: the color's on and off never overlap.
  const short = runMove(MOVES["light-sweep"], { id: "light-sweep", input: readMoveInput(MOVES["light-sweep"], { layer: "mark" }), scene: build(), style, fonts: defaultFonts, start: 1, dur: 0.4, media, reduced: true }).added[0].layer.animations;
  const [on, off] = ["Color on", "Color off"].map((name) => short.find((animation) => animation.name === name));
  assert.ok(on.start + on.duration <= off.start + 1e-9 && off.start + off.duration <= 1.4 + 1e-9, JSON.stringify([on, off]));
  // A styled bigger word keeps its size in the copy, so the hit lands on the real letters; a
  // blur-slide entrance (y and blur) still carries the copy; a fade during the hit is refused.
  const big = createLayer("text", { id: "big", name: "big", x: 200, y: 300, width: 1500, height: 300, text: "watch the BIG bicycle", fontSize: 96, textResize: "width-height", fill: "#FFFFFF",
    textStyleRanges: [{ start: 10, end: 13, style: { fontSize: 160, fontWeight: 800, fill: "#FFD84F" } }] });
  big.animations = [presetAnimation("blur-slide", big, 0.8)];
  const styled = build();
  styled.layers.push(big);
  const bigHit = run(styled, "accent-hit", { layer: "big", word: "bicycle" }, 1);
  const bigCopy = bigHit.added[0].layer;
  assert.deepEqual(bigCopy.textStyleRanges.map(({ style }) => style), [{ fontSize: 160, fontWeight: 800 }, { fill: "#FF4F9A" }]);
  const lines = (layer) => layoutText(layer, defaultFonts).lines.map((line) => [Math.round(line.width), Math.round(line.y ?? 0)]);
  assert.deepEqual(lines(bigCopy), lines(big));
  placeMove(styled, { id: "accent-hit", name: "accent-hit", settings: {} }, bigHit);
  const styledAt = (id) => evaluateLayer(styled.layers.find((layer) => layer.id === id), 1.05);
  assert.ok(styledAt("big").y !== big.y && styledAt("accent-hit-overlay").y === styledAt("big").y, `${styledAt("big").y} ${styledAt("accent-hit-overlay").y}`);
  const faded = build();
  faded.layers[1].animations = [{ id: "out", name: "Fade", kind: "out", start: 1, duration: 0.5, easing: "ease-in", from: { opacity: 1 }, to: { opacity: 0 } }];
  assert.throws(() => run(faded, "accent-hit", { layer: "mark" }, 1.2), /mark fades during the move/);
  assert.throws(() => run(build(), "accent-hit", { layer: "line", word: "car" }, 1), /"car" is not in/);
  assert.throws(() => run(build(), "accent-hit", { layer: "line", color: "pink" }, 1), /hex color/);
  // check: the hit is one flash (no flashing candidate), and the copies add no same_motion or spring_on_fade.
  const document = parseDocument(createDocument({ id: "d", name: "accent", scenes: [scene] }));
  const model = kinoTimeline(document, "scene", { fonts: defaultFonts });
  assert.deepEqual(flashCandidates(model), []);
  const { findings } = await runQuality(model, { codes: ["same_motion", "spring_on_fade", "linear_motion", "easing_repeat", "flashing"], pixels: false });
  assert.deepEqual(findings.map((finding) => `${finding.rule} ${finding.itemId}`), []);
});

test("cursor glides on an arc to a layer, squishes 3% and presses the target 2.5% at the click; a drag grabs the layer and it follows a beat behind", () => {
  const scene = sceneFor(1920, 1080);
  const run = (fields) => runMove(MOVES.cursor, { id: "cursor", input: readMoveInput(MOVES.cursor, fields), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 0.5, media });
  assert.deepEqual(readMoveInput(MOVES.cursor, { to: [[10, 20], { layer: "phone", point: [50, 10] }] }).to, [{ point: [10, 20] }, { layer: "phone", point: [50, 10] }]);
  assert.throws(() => readMoveInput(MOVES.cursor, { to: [1, 2, 3] }), /a layer, \[x, y\]/);
  const click = run({ to: "app-card" });
  const pointer = click.added.find(({ layer }) => layer.id === "cursor-pointer").layer;
  const anim = (layer, name) => layer.animations.find((entry) => entry.id === `${layer.id}.${name}`);
  // Two curves for x and y: the path bows; the hotspot lands on the card's middle.
  assert.notDeepEqual(anim(pointer, "leg1-x").easing, anim(pointer, "leg1-y").easing);
  const card = scene.layers.find((layer) => layer.id === "app-card");
  const k = 65 / 24;
  assert.ok(Math.abs(anim(pointer, "leg1-x").to.x + 7.75 * k - (card.x + card.width / 2)) < 0.2 && Math.abs(anim(pointer, "leg1-y").to.y + k - (card.y + card.height / 2)) < 0.2);
  assert.equal(anim(pointer, "press1").to.scaleX, 0.97);
  const pressed = click.animations.find(({ animation }) => animation.id === "cursor.target-press1");
  assert.deepEqual([pressed.layerId, pressed.animation.to.scaleX, pressed.animation.start], ["app-card", 0.975, anim(pointer, "press1").start]);
  assert.deepEqual(click.cues, [{ name: "cursor.click", time: pressed.animation.start }]);
  // A drag closes the hand on the card, the card lifts and follows the pointer 0.07 s behind, then drops.
  const drag = run({ drag: "app-card", to: [1400, 700] });
  const dragged = drag.added.find(({ layer }) => layer.id === "cursor-pointer").layer;
  const follow = drag.animations.find(({ animation }) => animation.id === "cursor.drag-follow1-x").animation;
  assert.equal(round3(follow.start - anim(dragged, "leg2-x").start), 0.07);
  assert.equal(round3(follow.to.x - follow.from.x), round3(anim(dragged, "leg2-x").to.x - anim(dragged, "leg2-x").from.x));
  assert.deepEqual(drag.cues.map((cue) => cue.name), ["cursor.grab", "cursor.drop"]);
  assert.ok(drag.added.some(({ layer }) => layer.id === "cursor-grab") && !drag.animations.some(({ animation }) => animation.id === "cursor.target-press1"));
  // The lifted card rides above the highest layer it crosses.
  assert.deepEqual(drag.raises, [{ layerId: "app-card", aboveId: "prompt" }]);
  // A target that is hidden at the click, or turned, is refused.
  const swap = (properties) => { const before = { ...card }; Object.assign(card, properties); try { run({ to: "app-card" }); } finally { Object.assign(card, before); } };
  assert.throws(() => swap({ visible: false }), /app-card is not on screen at/);
  assert.throws(() => swap({ rotation: 8 }), /cannot aim at app-card: .*turned/);
});

test("impact-accent runs only at a cue that motivates its kind; a shake peaks on the hit's frame and is under 30% by the 4th", () => {
  const scene = sceneFor(1920, 1080);
  const definition = MOVES["impact-accent"];
  // song-drop-1 is fit_music's (fitted); song-drop-2 was set by hand. onset-1..5: a fill 0.2 s apart before fill-1.
  const fill = [3.0, 3.2, 3.4, 3.6, 3.8].map((time, index) => ({ name: `onset-${index + 1}`, time, kind: "onset" }));
  const cues = [{ name: "hit-1", time: 2, kind: "marker", layer: "clip", media: 2 }, { name: "beat-5", time: 2, kind: "beat" }, { name: "song-drop-1", time: 3, kind: "marker", fitted: true }, { name: "song-drop-2", time: 2.6, kind: "marker" }, ...fill, { name: "fill-1", time: 4, kind: "marker" }, { name: "mark-1", time: 1, kind: "marker" }];
  const events = [{ kind: "impact", how: "contact", dir: "right", confidence: 0.8, at: 2.03, media: 2.03, layer: "clip" }];
  const run = (kind, at, start, { own = [], align, dur = null } = {}) => {
    const shots = { ...scene, layers: scene.layers.map((layer) => (layer.id === "clip" ? { ...layer, animations: own } : layer)) };
    return runMove(definition, { id: "hit", input: readMoveInput(definition, { kind, layer: "clip" }), scene: shots, align, dur,
      style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start, media, cueFacts: { at, cues, events } });
  };
  // A time in seconds takes the reason measured within 3 frames (the cue before the bare footage
  // event), and sits on it; with none near, a small accent whose receipt gives the distance.
  const late = run("shake", 2.07, 2.07);
  assert.deepEqual(late.trigger, { cue: "hit-1", at: 2, motive: "impact", weight: 0.8, kind: "shake" });
  assert.ok(late.animations.every(({ animation }) => animation.start >= 2 - 1e-6 && animation.start < 2.01), "it starts on the cue's frame, not 2 frames late");
  assert.match(late.notes.join(" "), /at 2\.07 s → cue:hit-1 at 2 s \(0\.07 s earlier, an impact in the footage\)/);
  // A bare footage event (no cue marks it): the shake sits on it and the receipt gives the cue effect_fit reads.
  const bare = runMove(definition, { id: "hit", input: readMoveInput(definition, { kind: "shake", layer: "clip" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }),
    fonts: defaultFonts, start: 2.06, media, cueFacts: { at: 2.06, cues: [], events } });
  assert.match(bare.notes.join(" "), /at 2\.06 s → an impact in clip at 2\.03 s .*set_cues \{cues:\[\{name:"hit-1", layer:"clip", media:2\.03\}\]\}, then at "cue:hit-1"/);
  const far = run("flash", 1.4, 1.4);
  assert.equal(far.trigger, undefined);
  assert.match(far.notes.join(" "), /at 1\.4 s: no measured reason within 3 frames, a small flash \(weight 0\.3\); the nearest flash reason, cue:song-drop-1 \(a song seam\), is 1\.6 s later; a cut within 3 frames is its reason for effect_fit/);
  assert.throws(() => run("dip", 2, 2), /at 2 is a time, not a reason/);
  assert.throws(() => run("shake", "cue:beat-5", 2), /beat number, not a reason.*cue:hit-1/);
  assert.throws(() => run("flash", "cue:hit-1", 2), /an impact in the footage; flash needs .*try at "cue:song-drop-1"/);
  assert.throws(() => run("shake", "cue:hit-1+0.1", 2.1), /never late/);
  assert.throws(() => run("flash", "cue:song-drop-2", 2.6), /set by hand, not measured: song seams and rests come from fit_music.*try at "cue:song-drop-1"/);
  // align and dur would move it off its cue (align end with dur 1.5 s would put it 1.5 s early).
  assert.throws(() => run("flash", "cue:song-drop-1", 3, { align: "end", dur: 1.5 }), /takes no align or dur/);
  assert.throws(() => run("flash", "cue:song-drop-1", 3, { align: "end" }), /takes no align or dur/);
  const x = (made, own, t) => evaluateLayer({ ...scene.layers.find((layer) => layer.id === "clip"), animations: [...own, ...made.animations.map((entry) => entry.animation)] }, t).x;
  const shake = run("shake", "cue:hit-1", 2);
  // It names its reason, which effect_fit reads from the move's record.
  assert.deepEqual(shake.trigger, { cue: "hit-1", at: 2, motive: "impact", weight: 0.8, kind: "shake" });
  const swing = [0, 1, 2, 3].map((frame) => Math.abs(x(shake, [], 2 + frame / 30)));
  const size = 1920 * 0.018;
  assert.ok(Math.max(swing[0], swing[1]) >= size * 0.95, `the hit's frame is the peak (${swing.map(round3)})`);
  assert.ok(swing[3] < 0.3 * size, `under 30% by the 4th frame (${round3(swing[3])} of ${size})`);
  assert.ok(Math.abs(x(shake, [], 2.5)) < 0.01, "nothing is held after it");
  // The shake adds to the shot's own place: a pan that ended before it stays where it ended, a drift through it goes on.
  const pan = [{ id: "pan", name: "pan", kind: "custom", start: 0, duration: 1, easing: "linear", from: { x: 0 }, to: { x: -120 } }];
  const panned = run("shake", "cue:hit-1", 2, { own: pan });
  assert.deepEqual([2.5, 4].map((t) => round3(x(panned, pan, t))), [-120, -120]);
  assert.ok(Math.abs(x(panned, pan, 2) + 120) >= size * 0.95, "it shakes around where the pan left it");
  const drift = [{ id: "clip.hold", name: "drift", kind: "custom", start: 0, duration: 5, easing: "linear", from: { x: 0 }, to: { x: 40 } }];
  const drifting = run("shake", "cue:hit-1", 2, { own: drift });
  assert.deepEqual([3, 4].map((t) => round3(x(drifting, drift, t))), [24, 32]);
  // A song seam carries a shake too (effect_fit's reasons): it bumps up and down, sized by the seam; a cue with nothing measured is refused.
  const seamShake = run("shake", "cue:song-drop-1", 3);
  assert.deepEqual(seamShake.trigger, { cue: "song-drop-1", at: 3, motive: "seam", weight: 1, kind: "shake" });
  assert.deepEqual(Object.keys(seamShake.animations[0].animation.behavior.oscillate.amount), ["y"]);
  assert.throws(() => run("shake", "cue:mark-1", 1), /cue:mark-1 has nothing measured at it; shake needs an impact in the footage or a song seam or a top accent/);
  // A cue that is a seam (weight 1) and a footage hit (0.8) at once: the shake follows the hit's direction.
  const both = runMove(definition, { id: "hit", input: readMoveInput(definition, { kind: "shake", layer: "clip" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 3, media,
    cueFacts: { at: "cue:song-drop-1", cues, events: [{ ...events[0], at: 3.03, media: 3.03 }] } });
  assert.deepEqual([both.trigger.motive, Object.keys(both.animations[0].animation.behavior.oscillate.amount)], ["impact", ["x"]]);
  assert.match(runMove(definition, { id: "hit", input: readMoveInput(definition, { kind: "shake", layer: "clip" }), scene, reduced: true, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 3, media, cueFacts: { at: "cue:song-drop-1", cues, events } }).notes.join(" "), /none in reduced motion/);
  // A seam flash lifts the shot's own exposure (its colors carry it) by the cue's weight, 1 frame early.
  const flash = run("flash", "cue:song-drop-1", 3).animations.map((entry) => entry.animation);
  assert.deepEqual(flash.map((animation) => [animation.effect, round3(animation.start), animation.to.stops]), [["color-grade", round3(3 - 1 / 30), 2], ["color-grade", 3, 0]]);
  // A strobe over a fill 0.2 s apart lights at most 3 times in any second, the last on the cue.
  const lit = run("strobe", "cue:fill-1", 4).animations.map((entry) => entry.animation).filter((animation) => animation.name === "Strobe up").map((animation) => round3(animation.start + animation.duration));
  assert.equal(lit.at(-1), 4);
  assert.ok(lit.every((at) => lit.filter((other) => other >= at && other < at + 1).length <= 3), `at most 3 flashes a second (${lit})`);
  // kind hit: parts one frame apart, as many and as strong as the cue's weight; a weak accent gets 2 small ones, not a refusal.
  const hit = (at, start) => runMove(definition, { id: "hit", input: readMoveInput(definition, { kind: "hit", layer: "clip" }), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start, media,
    shotColor: () => ({ h: 170, s: 0.6, l: 0.5, tones: { at: [0.1, 0.2], gaps: [0.02, 0.004] } }), samples: () => [0, 1, 2, 3, 4, 5].map((t) => ({ t, faces: [[0.45, 0.3, 0.1, 0.15]] })),
    cueFacts: { at, cues: [...cues, { name: "accent-3", time: 1.5, kind: "accent", rank: 3, weight: 0.3 }], events } });
  const parts = (made) => {
    const on = (pattern) => made.animations.filter((entry) => pattern.test(entry.animation.id)).map((entry) => entry.animation);
    const light = on(/flash-up$/)[0];
    const burst = made.added[0]?.layer.animations.find((animation) => animation.id.endsWith(".burst"));
    return { peak: light?.to.stops, recolor: on(/hit-recolor$/)[0]?.to, starts: [light && light.start + light.duration, on(/hit-blur$/)[0]?.start, on(/hit-recolor$/)[0]?.start, burst?.start, on(/-shake$/)[0]?.start].filter((at) => at !== undefined).map(round3) };
  };
  const dropHit = hit("cue:song-drop-1", 3);
  const drop = parts(dropHit);
  // The shake starts on the cue's frame at the shot's place (no jump there), and swings from the next frame.
  assert.deepEqual(drop.starts, [0, 1, 2, 3, 0].map((frame) => round3(3 + frame / 30)));
  const y = (t) => evaluateLayer({ ...scene.layers.find((layer) => layer.id === "clip"), animations: dropHit.animations.map((entry) => entry.animation) }, t).y;
  assert.ok(Math.abs(y(3) - y(3 - 1e-6)) <= 0.5 && Math.abs(y(3 + 1 / 30) - y(3)) > 0.5 * 0.02 * 1920, `no jump on the cue's frame, a swing after it (${[y(3 - 1e-6), y(3), y(3 + 1 / 30)].map(round3)})`);
  // The recolor splits its tones where the shot's own luma splits in thirds, its blend inside the empty range there,
  // as the light leaves them lifted at its middle frame; without a measurement it keeps the first guess.
  assert.deepEqual(recolorSplit({ at: [0.1, 0.2], gaps: [0.02, 0.03] }), { threshold1: 0.1, threshold2: 0.2, softness: 0.02, contrast: 1 });
  // Footage (no empty range at either split) blends across the whole distance between the splits.
  assert.equal(recolorSplit({ at: [0.2, 0.5], gaps: [0.004, 0.008] }).softness, 0.3);
  assert.equal(recolorSplit(undefined), null);
  assert.ok(drop.recolor.threshold1 > 0.1 && drop.recolor.threshold2 > drop.recolor.threshold1 + 0.04 && drop.recolor.contrast === 1, `lifted thirds (${drop.recolor.threshold1}, ${drop.recolor.threshold2})`);
  assert.match(dropHit.notes.join(" "), /tones split at luma [\d.]+ and [\d.]+, nearest the thirds of clip's picture lifted [\d.]+ stops by the light/);
  const weak = parts(hit("cue:accent-3", 1.5));
  assert.equal(weak.starts.length, 2);
  assert.ok(drop.peak > weak.peak, `the drop's light (${drop.peak} stops) is above the weak accent's (${weak.peak})`);
  // A raw time within 3 frames of a cue is that cue (its trigger is recorded, so effect_fit reads it); farther it stays a bare time.
  const snapped = hit(3.08, 3.08);
  assert.deepEqual([snapped.trigger?.cue, snapped.trigger?.at, snapped.start >= 3 - 3 / 30], ["song-drop-1", 3, true]);
  assert.match(snapped.notes.join(" "), /3\.08 → cue:song-drop-1 at 3 s \(0\.08 s earlier\)/);
  assert.equal(hit(3.5, 3.5).trigger, undefined, "a time far from every cue has no trigger");
});

test("speed-ramp slows the clip into the cue, lands the new speed on it and comes back to its own speed; it refuses a cue the clip does not reach", () => {
  const scene = sceneFor(1920, 1080);
  const made = runExample("speed-ramp", scene);
  const speeds = made.animations.map(({ layerId, animation }) => [layerId, animation.id, round3(animation.start), round3(animation.start + animation.duration), animation.from.speed, animation.to.speed]);
  assert.deepEqual(speeds, [
    ["clip", "speed-ramp.layer-into", 0.9, 1.1, 1, 0.35],
    ["clip", "speed-ramp.layer-hit", round3(1.5 - 2 / 30), 1.5, 0.35, 1.5],
    ["clip", "speed-ramp.layer-back", 2.1, 2.3, 1.5, 1],
  ]);
  const clip = { ...scene.layers.find((layer) => layer.id === "clip"), animations: made.animations.map((entry) => entry.animation) };
  assert.deepEqual([0.5, 1.3, 1.8, 3].map((t) => round3(evaluateLayer(clip, t).speed ?? 1)), [1, 0.35, 1.5, 1]);
  assert.deepEqual([made.start, made.end, made.added.length], [0.9, 2.3, 0]);
  const run = (fields, start, { on = scene, reduced = false } = {}) => runMove(MOVES["speed-ramp"], { id: "ramp", input: readMoveInput(MOVES["speed-ramp"], fields), scene: on, reduced, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start, media });
  const withClip = (fields) => ({ ...scene, layers: scene.layers.map((layer) => (layer.id === "clip" ? { ...layer, ...fields } : layer)) });
  assert.throws(() => run({ layer: "clip", over: 1 }, 0.5), /clip must play from -0.5 s to the cue at 0.5 s/);
  assert.throws(() => run({ layer: "shot-a" }, 2), /shot-a is a picture; give a video layer/);
  // The file's own end counts: a 2 s file, or 2 s left after an offset of 6, has ended by 3 s.
  assert.throws(() => run({ layer: "clip" }, 3, { on: withClip({ mediaSourceDuration: 2 }) }), /clip must play from 2.4 s to the cue at 3 s \(its file ends/);
  assert.throws(() => run({ layer: "clip" }, 3, { on: withClip({ mediaOffset: 6 }) }), /clip must play from 2.4 s/);
  // A second ramp inside the first one's span is refused: the clip's own speed is not known there.
  const first = run({ layer: "clip" }, 2);
  assert.throws(() => run({ layer: "clip" }, 2.5, { on: withClip({ animations: first.animations.map((entry) => entry.animation) }) }), /clip already changes speed from 1\.93\d* s to 2 s .*give an at outside it/);
  // Slow into the cue: the footage after it runs late, and the receipt says by how much; land:"moment" moves mediaOffset so the cue keeps its file moment.
  assert.match(first.notes.join(" "), /file 1\.6\d* s on the cue, 0\.3\d* s behind the unramped clip/);
  const landed = run({ layer: "clip", land: "moment" }, 2);
  const moved = { ...scene.layers.find((layer) => layer.id === "clip"), ...landed.sets[0].properties, animations: landed.animations.map((entry) => entry.animation) };
  assert.ok(Math.abs(mediaFrameState(moved, 2).sourceTime - 2) < 0.01, `file ${mediaFrameState(moved, 2).sourceTime} s on the cue`);
  // Reduced motion keeps slow motion but never speeds the clip up.
  assert.deepEqual(run({ layer: "clip", before: 2, after: 3 }, 2, { reduced: true }).animations, []);
  assert.deepEqual(run({ layer: "clip", before: 0.5, after: 2 }, 2, { reduced: true }).animations.map(({ animation }) => animation.to.speed), [0.5, 1]);
});

test("velocity eases the clip's speed between keys on beats, reads the area under that curve, and sets in-betweens, blur and sound", () => {
  const scene = sceneFor(1920, 1080);
  const run = (fields, { bpm = null, reduced = false, holds = () => null, on = scene } = {}) => runMove(MOVES.velocity, { id: "vel", input: readMoveInput(MOVES.velocity, { layer: "clip", ...fields }), scene: on, reduced, bpm, holds, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media });
  // Drawn footage (its file holds each drawing 2 frames) holds its drawings unless inbetween says otherwise.
  const drawn = run({ speeds: [2, 0.3], times: [0, 0.5] }, { holds: () => ({ frames: 2, fps: 23.976, repeated: 0.48 }) });
  assert.deepEqual(drawn.sets, [], "the clip already shows each frame whole (nearest)");
  assert.match(drawn.notes.join(" "), /in-betweens hold \(drawn on twos: holds each drawing whole; new frames between drawings tear their lines\)/);
  assert.equal(run({ speeds: [2, 0.3], times: [0, 0.5], inbetween: "flow" }, { holds: () => ({ frames: 3 }) }).sets[0].properties.mediaInterpolation, "flow");
  assert.match(run({ speeds: [2, 0.3], times: [0, 0.5] }, { holds: () => ({ frames: 1 }) }).notes.join(" "), /in-betweens flow \(the file holds no drawings: new frames\)/);
  // 120 bpm: beats [0, 1, 2] after 1 s are 1, 1.5 and 2 s; the clip reaches 3x in 2 frames ending on the first key.
  const made = run({ speeds: [3, 0.25, 3], beats: [0, 1, 2], blur: 180, sound: "mute" }, { bpm: 120 });
  assert.deepEqual(made.animations.map(({ animation }) => [round3(animation.start), round3(animation.start + animation.duration), animation.from.speed, animation.to.speed]),
    [[round3(1 - 2 / 30), 1, 1, 3], [1, 1.5, 3, 0.25], [1.5, 2, 0.25, 3]]);
  const clip = { ...scene.layers.find((layer) => layer.id === "clip"), ...made.sets[0].properties, animations: made.animations.map((entry) => entry.animation) };
  assert.deepEqual([clip.mediaInterpolation, clip.mediaMotionBlur, clip.volume], ["flow", 180, 0]);
  // Eased in and out: the speed sits near each key, and the file read is the area under the curve.
  assert.deepEqual([1, 1.1, 1.5, 1.9, 2].map((t) => round3(evaluateLayer(clip, t).speed)), [3, round3(evaluateLayer(clip, 1.1).speed), 0.25, round3(evaluateLayer(clip, 1.9).speed), 3]);
  assert.ok(evaluateLayer(clip, 1.1).speed > 2.5 && evaluateLayer(clip, 1.9).speed > 2.5, "an eased key holds its speed near it");
  let area = 0;
  for (let t = 1; t < 2; t += 0.0005) area += evaluateLayer(clip, t + 0.00025).speed * 0.0005;
  const read = mediaFrameState(clip, 2).sourceTime - mediaFrameState(clip, 1).sourceTime;
  assert.ok(Math.abs(read - area) < 0.002, `file read ${read} s against the area ${area} s`);
  assert.match(made.notes.join(" "), /3x at 1 s, 0\.25x at 1\.5 s, 3x at 2 s \(120 bpm\).*in-betweens flow.*motion blur 180°.*its sound is muted/);
  // Seconds snap to half beats of the tempo; without a tempo they stay as given.
  const snapped = run({ speeds: [2, 0.5], times: [0, 0.3] }, { bpm: 120 }).animations.at(-1).animation;
  assert.equal(round3(snapped.start + snapped.duration), 1.25, "0.3 s after at snaps to the half beat at 0.25 s");
  assert.equal(round3(run({ speeds: [2, 0.5], times: [0, 0.3] }).animations.at(-1).animation.duration), 0.3);
  assert.throws(() => run({ speeds: [2, 0.5], beats: [0, 1] }), /no tempo/);
  assert.throws(() => run({ speeds: [2, 0.5, 2], times: [0, 1] }), /3 speeds need 3 times/);
  assert.throws(() => run({ speeds: [16, 16], times: [0, 1.5] }), /must play from .* to the last key/);
  // A last key within a frame past the clip's last frame (file 2 s long, at 1 s: it ends at 2 s) moves back to it and says so;
  // further past, the refusal names the latest the key can sit, and the retry sends that.
  const ends = { ...scene, layers: scene.layers.map((layer) => (layer.id === "clip" ? { ...layer, mediaSourceDuration: 2 } : layer)) };
  const near = run({ speeds: [1, 1], times: [0, 1.02] }, { on: ends });
  assert.ok(near.animations.at(-1).animation.start + near.animations.at(-1).animation.duration <= 2 + 1e-6);
  assert.match(near.notes.join(" "), /clip ended 0\.0\d* s before its last key \(1\.02 s after at\), so the last key now sits at (1|0\.99\d*) s after at \(2 s on the scene's clock\)/);
  assert.throws(() => run({ speeds: [1, 1], times: [0, 1.5] }, { on: ends }), /the latest the last key can sit is (1|0\.99\d*) s after at/);
  // A clip that starts exactly at `at` plays from the first key: it is not read 2 frames earlier.
  const flush = { ...scene, layers: scene.layers.map((layer) => (layer.id === "clip" ? { ...layer, mediaStart: 1, mediaOffset: 0 } : layer)) };
  assert.ok(run({ speeds: [2, 0.5], times: [0, 1] }, { on: flush }).animations.length, "a clip that starts exactly at at plays from the first key");
  // Reduced motion never runs the clip faster than its own speed; sound follows by default.
  const calm = run({ speeds: [3, 0.5], times: [0, 0.5] }, { reduced: true });
  assert.deepEqual(calm.animations.map(({ animation }) => animation.to.speed), [0.5]);
  assert.match(calm.notes.join(" "), /follows the speed/);
});

test("beat-repeat replays one file moment as muted copies on each beat, each a step bigger, marked as the move's own", () => {
  const scene = sceneFor(1920, 1080);
  const made = runExample("beat-repeat", scene);
  const copies = made.added.map(({ layer }) => layer);
  assert.deepEqual(copies.map((layer) => [layer.id, layer.mediaStart, layer.mediaOffset, layer.mediaDuration, layer.volume, layer.scaleX]), [
    ["beat-repeat-r1", 1, 1, 0.3, 0, 1], ["beat-repeat-r2", 1.5, 1, 0.3, 0, 1.05], ["beat-repeat-r3", 2, 1, 0.3, 0, 1.1], ["beat-repeat-r4", 2.5, 1, 0.3, 0, 1.15],
  ]);
  assert.ok(copies.every((layer) => layer.move.name === "beat-repeat" && layer.src === "/api/media/clip.mp4"));
  assert.deepEqual(copies[1].animations.map((animation) => [animation.kind, animation.start]), [["show", 1.5], ["hide", 1.8]]);
  assert.deepEqual([made.start, made.end], [1, 2.8]);
  const run = (fields, options = {}) => runMove(MOVES["beat-repeat"], { id: "rep", input: readMoveInput(MOVES["beat-repeat"], fields), scene, style: styleFor({ look: "crisp", frame: { width: 1920, height: 1080 } }), fonts: defaultFonts, start: 1, media, ...options });
  // count without every takes one beat of the song's tempo; flip mirrors every other replay.
  const beats = run({ layer: "clip", count: 3, flip: "alternate", from: 4 }, { bpm: 120 }).added.map(({ layer }) => [layer.mediaStart, layer.mediaOffset, layer.scaleX]);
  assert.deepEqual(beats, [[1, 4, 1], [1.5, 4, -1], [2, 4, 1]]);
  assert.throws(() => run({ layer: "clip", count: 3 }), /give every .* no tempo/);
  assert.throws(() => run({ layer: "clip", times: [0.5] }), /0.5 s must come after 1 s/);
  assert.throws(() => run({ layer: "clip", times: [2], from: 7.9, length: 0.5 }), /runs past the file's end \(8 s\)/);
  // A replay on the scene's last instant would show nothing.
  assert.throws(() => run({ layer: "clip", count: 3, every: 2 }), /last replay at 5 s leaves no frame before the scene's end/);
  // Reduced motion: cuts only, no growth or mirroring.
  assert.deepEqual(run({ layer: "clip", count: 4, every: 0.25, flip: "alternate", scaleStep: 0.1 }, { reduced: true }).added.map(({ layer }) => layer.scaleX), [1, 1, 1, 1]);
  // A replay shows the moment as the clip shows it at at: backwards, or after a speed change.
  const same = (fields, clip, at, t) => {
    const on = { ...scene, layers: scene.layers.map((layer) => (layer.id === "clip" ? { ...layer, ...clip } : layer)) };
    const copy = run({ layer: "clip", ...fields }, { scene: on, start: at }).added[0].layer;
    return [mediaFrameState(on.layers.find((layer) => layer.id === "clip"), t).sourceTime, mediaFrameState(copy, t).sourceTime].map(round3);
  };
  const [back, replay] = same({ count: 2, every: 1 }, { mediaReverse: true }, 2, 2.1);
  assert.ok(Math.abs(back - replay) < 0.01, `backwards ${back} and ${replay}`);
  const ramp = [{ id: "r.into", name: "slow", kind: "custom", start: 1, duration: 0.2, easing: "linear", from: { speed: 1 }, to: { speed: 0.5 } }];
  const [slow, again] = same({ count: 2, every: 1 }, { animations: ramp }, 3, 3.1);
  assert.ok(Math.abs(slow - again) < 0.01, `after a ramp ${slow} and ${again}`);
});

test("delete_animation pair: true takes the others the same move made on that layer; without it they stay, and your own animation has no partner", () => {
  const scene = sceneFor(1920, 1080);
  placeMove(scene, { id: "blur-dissolve", name: "blur-dissolve", settings: {} }, runExample("blur-dissolve", scene));
  const document = createDocument({ id: "d", name: "moves", scenes: [{ ...scene, id: "s" }] });
  const ids = (doc) => doc.scenes[0].layers.find((layer) => layer.id === "shot-b").animations.map((animation) => animation.id);
  const before = ids(document);
  assert.ok(before.includes("blur-dissolve.to-in") && before.includes("blur-dissolve.to-focus"), before.join(", "));
  const one = applyOperations(document, [{ type: "delete_animation", sceneId: "s", layerId: "shot-b", animationId: "blur-dissolve.to-in" }]);
  assert.deepEqual(ids(one), before.filter((id) => id !== "blur-dissolve.to-in"));
  const both = applyOperations(document, [{ type: "delete_animation", sceneId: "s", layerId: "shot-b", animationId: "blur-dissolve.to-in", pair: true }]);
  assert.deepEqual(ids(both), before.filter((id) => !id.startsWith("blur-dissolve.to-")));
  // The other shot's animations (role from) stay: a pair is one layer and one role.
  assert.ok(both.scenes[0].layers.find((layer) => layer.id === "shot-a").animations.some((animation) => animation.id.startsWith("blur-dissolve.from-")));
  assert.deepEqual(animationPartners({ id: "x", animations: [{ id: "mine", kind: "in" }, { id: "title.in", kind: "in" }] }, { id: "mine" }), []);
});

test("a layer hidden by one move can be revealed cleanly by a later move without blanking its first appearance (rendered proof)", async () => {
  const { Resvg } = await import("@resvg/resvg-js");
  const { renderSceneSvg } = await import("./render.js");
  const { bareGaps } = await import("./quality/bareGaps.js");
  const W = 160;
  const H = 90;
  const style = styleFor({ look: "crisp", frame: { width: W, height: H } });
  const makeScene = () => createScene({
    id: "loop", name: "Loop", width: W, height: H, duration: 9, background: "#000000",
    layers: [
      createLayer("rectangle", { id: "wall", name: "wall", x: 0, y: 0, width: W, height: H, fill: "#D83030" }),
      createLayer("rectangle", { id: "s1", name: "s1", x: 0, y: 0, width: W, height: H, fill: "#2070D8" }),
      createLayer("rectangle", { id: "s3", name: "s3", x: 0, y: 0, width: W, height: H, fill: "#28A860" }),
    ],
  });
  const apply = (scene, id, name, fields, start) => {
    const def = MOVES[name];
    const made = runMove(def, { id, input: readMoveInput(def, fields), scene, style, fonts: defaultFonts, start, media });
    placeMove(scene, { id, name, settings: { at: start, ...fields } }, made);
  };

  // Forward order: wall leaves at 1 s, s1 hands to s3 at 4 s, s3 pulls back to wall at 6.9 s.
  const scene = makeScene();
  apply(scene, "into-s1", "zoom-through", { from: "wall", to: "s1", blur: false }, 1);
  apply(scene, "to-s3", "zoom-through", { from: "s1", to: "s3", blur: false }, 4);
  apply(scene, "back-out", "zoom-through", { from: "s3", to: "wall", reverse: true, blur: false }, 6.9);

  const wall = () => scene.layers.find((layer) => layer.id === "wall");
  // Before Move 1: wall is visible at full opacity and rest pose.
  const early = evaluateLayer(wall(), 0.5);
  assert.deepEqual([early.visible, early.opacity, early.scaleX, early.x], [true, 1, 1, 0]);
  // During Move 1 push: still visible and pushing in.
  const pushing = evaluateLayer(wall(), 1.25);
  assert.ok(pushing.visible && pushing.opacity === 1 && pushing.scaleX > 1.2);
  // Between moves: hidden.
  assert.equal(evaluateLayer(wall(), 3).visible, false);
  // After Move 2: visible again, pulling back and settling to rest pose.
  const pulling = evaluateLayer(wall(), 6.95);
  assert.ok(pulling.visible && pulling.opacity === 1 && pulling.scaleX > 1.2);
  const returned = evaluateLayer(wall(), 7.6);
  assert.deepEqual([returned.visible, returned.opacity, returned.scaleX, returned.x, returned.y], [true, 1, 1, 0, 0]);

  // Rendered pixel proof: red wall at 0.5 s, blue s1 at 3 s, green s3 at 5.5 s, red wall again at 7.6 s.
  const centerRgb = (sc, t) => {
    const pixels = new Resvg(renderSceneSvg(sc, t)).render().pixels;
    const offset = (Math.floor(H / 2) * W + Math.floor(W / 2)) * 4;
    return [pixels[offset], pixels[offset + 1], pixels[offset + 2]];
  };
  assert.deepEqual(centerRgb(scene, 0.5), [216, 48, 48], "rendered frame at 0.5 s shows the wall");
  assert.deepEqual(centerRgb(scene, 3), [32, 112, 216], "rendered frame at 3 s shows s1");
  assert.deepEqual(centerRgb(scene, 5.5), [40, 168, 96], "rendered frame at 5.5 s shows s3");
  assert.deepEqual(centerRgb(scene, 7.6), [216, 48, 48], "rendered frame at 7.6 s shows the wall again");
  assert.deepEqual(bareGaps(scene, { fps: 30, edges: true }), [], "no bare background across the two-move loop");

  // Order independence: adding the later reveal move first and the earlier hide move second gives the same result.
  const reversed = makeScene();
  apply(reversed, "back-out", "zoom-through", { from: "s3", to: "wall", reverse: true, blur: false }, 6.9);
  apply(reversed, "to-s3", "zoom-through", { from: "s1", to: "s3", blur: false }, 4);
  apply(reversed, "into-s1", "zoom-through", { from: "wall", to: "s1", blur: false }, 1);
  assert.deepEqual(centerRgb(reversed, 0.5), [216, 48, 48]);
  assert.deepEqual(centerRgb(reversed, 3), [32, 112, 216]);
  assert.deepEqual(centerRgb(reversed, 7.6), [216, 48, 48]);

  // Cross-move combinations: zoom-through (fades opacity + scales off-center) followed by whip-pan (only moves x),
  // and whip-pan (no opacity animation) followed by mask-through-shape.
  const twoShot = () => createScene({ ...makeScene(), layers: makeScene().layers.slice(0, 2) });
  const cross = twoShot();
  apply(cross, "into-s1", "zoom-through", { from: "wall", to: "s1", point: [80, 20], blur: false }, 1);
  apply(cross, "whip-back", "whip-pan", { from: "s1", to: "wall", direction: "left", smear: 0 }, 5);
  const crossEarly = evaluateLayer(cross.layers.find((layer) => layer.id === "wall"), 0.5);
  const crossBack = evaluateLayer(cross.layers.find((layer) => layer.id === "wall"), 6);
  assert.deepEqual([crossEarly.visible, crossEarly.opacity, crossEarly.x, crossEarly.scaleX], [true, 1, 0, 1]);
  assert.deepEqual([crossBack.visible, crossBack.opacity, crossBack.x, crossBack.y, crossBack.scaleX], [true, 1, 0, 0, 1]);
  assert.deepEqual(centerRgb(cross, 0.5), [216, 48, 48]);
  assert.deepEqual(centerRgb(cross, 6), [216, 48, 48]);

  const masked = twoShot();
  apply(masked, "whip-out", "whip-pan", { from: "wall", to: "s1", direction: "left", smear: 0 }, 1);
  apply(masked, "reveal", "mask-through-shape", { from: "s1", to: "wall", shape: "circle", ring: 0 }, 5);
  assert.deepEqual(centerRgb(masked, 0.5), [216, 48, 48], "mask-through-shape mask is off before its start so wall draws whole at 0.5 s");
  assert.deepEqual(centerRgb(masked, 3), [32, 112, 216]);
  assert.deepEqual(centerRgb(masked, 6.2), [216, 48, 48], "mask-through-shape reveals wall again after earlier whip-pan");
});
