// An agent reaches a shape's zig zag and offset path through edit.
import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { HAND_DRAWN_EASING } from "../engine/doodle.js";
import { easingAt } from "../engine/easing.js";
import { createDocument, createLayer, createScene, parseDocument } from "../engine/model.js";
import { exportScene } from "./export.mjs";
import { readImage, startTestServer } from "./media.test.support.mjs";

let server;
before(async () => { server = await startTestServer(); });
after(() => server?.stop());

async function agent(verb, body = {}) {
  const response = await server.api(`/api/agent/${verb}`, { method: "POST", body });
  assert.equal(response.status, 200, `${verb} answers 200`);
  return response.json();
}

test("edit sets and animates zig zag and offset fields, and refuses them on text or with a bad join", async () => {
  const document = parseDocument(createDocument({ id: "badge", name: "badge", scenes: [createScene({ id: "main", name: "Main", width: 160, height: 120, duration: 2,
    layers: [createLayer("text", { id: "word", name: "Word", text: "hi" })] })] }));
  assert.equal((await server.api("/api/projects", { method: "POST", body: { document } })).status, 201);
  const layers = async () => (await (await server.api("/api/projects/badge")).json()).document.scenes[0].layers;
  const made = await agent("edit", { project: "badge", ops: [
    { op: "add_layer", layerType: "ellipse", name: "Badge", properties: { x: 20, y: 20, width: 80, height: 80, zigzagSize: 6, zigzagCount: 8, zigzagPoints: "smooth" } },
    { op: "update_layer", layer: "Badge", properties: { offsetAmount: 4, offsetJoin: "round" } },
    { op: "add_animation", layer: "Badge", animation: { kind: "custom", name: "Grow", start: 0, duration: 1, from: { offsetAmount: 0 }, to: { offsetAmount: 10 } } }] });
  assert.equal(made.isError, undefined, made.text);
  const badge = (await layers()).find((layer) => layer.name === "Badge");
  assert.deepEqual([badge.zigzagSize, badge.zigzagCount, badge.zigzagPoints, badge.offsetAmount, badge.offsetJoin], [6, 8, "smooth", 4, "round"]);
  assert.deepEqual(badge.animations[0].to, { offsetAmount: 10 });
  const onText = await agent("edit", { project: "badge", ops: [{ op: "update_layer", layer: "Word", properties: { zigzagSize: 4 } }] });
  assert.equal(onText.isError, true);
  assert.match(onText.text, /zig zag/);
  const badJoin = await agent("edit", { project: "badge", ops: [{ op: "update_layer", layer: "Badge", properties: { offsetJoin: "sharp" } }] });
  assert.equal(badJoin.isError, true);
  assert.match(badJoin.text, /miter/);
  const swirl = await agent("edit", { project: "badge", ops: [
    { op: "add_layer", layerType: "star", name: "Swirl", properties: { x: 20, y: 20, width: 80, height: 80, roundCorners: 4, bloatAmount: -0.3, twistX: 5 } },
    { op: "add_animation", layer: "Swirl", animation: { kind: "custom", name: "Turn", start: 0, duration: 1, from: { twistAngle: 0 }, to: { twistAngle: 180 } } }] });
  assert.equal(swirl.isError, undefined, swirl.text);
  const star = (await layers()).find((layer) => layer.name === "Swirl");
  assert.deepEqual([star.roundCorners, star.bloatAmount, star.twistX, star.animations[0].to.twistAngle], [4, -0.3, 5, 180]);
  const tooMuch = await agent("edit", { project: "badge", ops: [{ op: "update_layer", layer: "Swirl", properties: { bloatAmount: 2 } }] });
  assert.equal(tooMuch.isError, true);
  assert.match(tooMuch.text, /bloatAmount/);
  // A star has no radius: it means roundCorners.
  const radius = await agent("edit", { project: "badge", ops: [{ op: "update_layer", layer: "Swirl", properties: { radius: 9 } }] });
  assert.equal(radius.isError, undefined, radius.text);
  assert.equal((await layers()).find((layer) => layer.name === "Swirl").roundCorners, 9);
  // A splatter is a plain path layer; a roughen added without a style is torn paper.
  const splat = await agent("edit", { project: "badge", ops: [
    { op: "add_layer", layerType: "ellipse", name: "Ink", splatter: { seed: 2 }, properties: { x: 10, y: 10, width: 100, height: 100 } },
    { op: "add_layer", layerType: "path", name: "Ink2", generate: "splatter", properties: { color: "#E8358F" } },
    { op: "add_layer", layerType: "rectangle", name: "Tear", properties: { width: 160, height: 30, roughenSize: 8 } }] });
  assert.equal(splat.isError, undefined, splat.text);
  const [ink, ink2, tear] = ["Ink", "Ink2", "Tear"].map(async (name) => (await layers()).find((layer) => layer.name === name));
  assert.deepEqual([(await ink).type, (await ink).fill, (await ink2).fill.toLowerCase(), (await ink2).width, (await tear).roughenStyle], ["path", "#111111", "#e8358f", 360, "torn"]);
  assert.match((await ink).path, /^M[\d.]+/);
  const reseed = await agent("edit", { project: "badge", ops: [{ op: "update_layer", layer: "Ink", properties: { splatter: { seed: 3, style: "splash" } } }] });
  assert.equal(reseed.isError, undefined, reseed.text);
  assert.notEqual((await layers()).find((layer) => layer.name === "Ink").path, (await ink).path);
  const wrong = await agent("edit", { project: "badge", ops: [{ op: "update_layer", layer: "Swirl", properties: { splatter: true } }] });
  // The refusal's next call is that add_layer, not an update of the star.
  assert.match(wrong.text, /path layer/);
  assert.match(JSON.parse(wrong.text).next, /"op":"add_layer","layerType":"path","name":"Swirl splat"/);
  // The first roughen an update gives a saved layer is torn too; one that has a roughen keeps its look.
  const ragged = await agent("edit", { project: "badge", ops: [{ op: "update_layer", layer: "Badge", properties: { roughenSize: 5 } }] });
  assert.equal(ragged.isError, undefined, ragged.text);
  assert.equal((await layers()).find((layer) => layer.name === "Badge").roughenStyle, "torn");
});

test("a pen stroke reaches the agent: a pressure-shaped, tapered outline that draws on with a tapered tip, boils by seed, and look draws what export does", async () => {
  const document = parseDocument(createDocument({ id: "pen", name: "pen", scenes: [createScene({ id: "main", name: "Main", width: 320, height: 120, duration: 2, background: "#000000" })] }));
  assert.equal((await server.api("/api/projects", { method: "POST", body: { document } })).status, 201);
  const made = await agent("edit", { project: "pen", ops: [{ op: "add_layer", layerType: "path", name: "mark", properties: { x: 20, y: 40, width: 280, height: 40,
    path: "M0 20 L280 20", fillEnabled: false, stroke: "#ffffff", penSize: 16, penTaperStart: 0.1, penTaperEnd: 0.3, penJitter: 2, penBoil: 10, penSeed: 4 },
  animations: [{ preset: "draw-on", start: 0, duration: 1 }] }] });
  assert.equal(made.isError, undefined, made.text);
  const saved = parseDocument((await (await server.api("/api/projects/pen")).json()).document);
  const mark = saved.scenes[0].layers.find((layer) => layer.name === "mark");
  assert.deepEqual([mark.penSize, mark.penBoil, mark.animations[0].to.strokeEnd], [16, 10, 1]);
  assert.match((await agent("library", { topic: "op", name: "add_layer" })).text, /\bpen\b/);
  assert.match((await agent("library", { topic: "rules", name: "pen" })).text, /penTaperEnd/);
  const look = async (t) => {
    const frame = await agent("look", { project: "pen", scene: "main", mode: "frame", t, width: 320 });
    assert.equal(frame.isError, undefined, frame.text);
    return readImage(Buffer.from(frame.images[0].data, "base64"));
  };
  const lit = (image, x) => Array.from({ length: image.height }, (_, y) => image.pixel(x, y)[0] > 128).filter(Boolean).length;
  const same = (a, b) => Array.from({ length: a.height }, (_, y) => Array.from({ length: a.width }, (_, x) => a.pixel(x, y).join() === b.pixel(x, y).join()).every(Boolean)).every(Boolean);
  // Drawn: the width follows the pressure and tapers to the stroke's end (x 300).
  const drawn = await look(1.5);
  const widths = [70, 110, 150, 190, 230].map((x) => lit(drawn, x));
  assert.ok(Math.max(...widths) - Math.min(...widths) >= 2, `widths vary: ${widths}`);
  assert.ok(lit(drawn, 298) <= Math.max(...widths) / 3, `the end tapers: ${lit(drawn, 298)} of ${Math.max(...widths)} px`);
  // The boil: one picture a step (1.5 and 1.55 s are step 15), a new one the next step.
  assert.ok(same(drawn, await look(1.55)), "the same boil step draws the same stroke");
  assert.ok(!same(drawn, await look(1.65)), "the next boil step draws a new stroke");
  // Half drawn: the tip of the drawn part is a point, not a square cut.
  const half = await look(0.5);
  const tip = Array.from({ length: 320 }, (_, x) => x).filter((x) => lit(half, x) > 0).at(-1);
  assert.ok(tip > 60 && tip < 290, `the stroke is drawing on (tip at ${tip})`);
  assert.ok(lit(half, tip - 2) <= 4 && lit(half, tip - 40) >= 8, `tip ${lit(half, tip - 2)} px, behind it ${lit(half, tip - 40)} px`);
  // look and the export draw the same pixels.
  for (const [t, frame] of [[0.5, half], [1.5, drawn]]) {
    const exported = await readImage((await exportScene(saved.scenes[0], { format: "png", time: t, width: 320 })).buffer);
    assert.ok(same(frame, exported), `look and export match at ${t} s`);
  }
});

test("a doodle circle goes around a text layer added in the same edit, draws on in stroke order, and its seed picks the variant", async () => {
  const document = parseDocument(createDocument({ id: "ring", name: "ring", scenes: [createScene({ id: "main", name: "Main", width: 480, height: 240, duration: 2, background: "#000000" })] }));
  assert.equal((await server.api("/api/projects", { method: "POST", body: { document } })).status, 201);
  const made = await agent("edit", { project: "ring", ops: [
    { op: "add_layer", layerType: "text", name: "title", properties: { text: "SALE", x: 170, y: 90, fontSize: 48, fill: "#ffffff" } },
    { op: "add_layer", layerType: "path", name: "ring", properties: { doodle: { kind: "circle", around: "title", pad: 10, seed: 3 }, color: "#ff0000" },
      animations: [{ preset: "draw-on", start: 0.2, duration: 0.8 }] }] });
  assert.equal(made.isError, undefined, made.text);
  assert.match(made.text, /send the doodle again/);
  // No easing named: the draw-on gets a hand's speed (the receipt says so), and half the time draws about half the mark.
  assert.match(made.text, /no easing given, so the draw-on runs at a hand's speed/);
  const layers = async () => parseDocument((await (await server.api("/api/projects/ring")).json()).document).scenes[0].layers;
  const ring = (await layers()).find((layer) => layer.name === "ring");
  assert.deepEqual(ring.animations[0].easing, HAND_DRAWN_EASING);
  // The doodle keeps what it was drawn around, so check can say when that layer moves (doodle_off_target).
  const title = (await layers()).find((layer) => layer.name === "title");
  assert.deepEqual([ring.doodleFrom.kind, ring.doodleFrom.layer, ring.doodleFrom.box.length], ["circle", title.id, 4]);
  const atHalf = easingAt(ring.animations[0].easing, 0.5);
  assert.ok(atHalf > 0.4 && atHalf < 0.65, `${Math.round(atHalf * 100)}% drawn at half time (expo-out, the trim default, has ${Math.round(easingAt("expo-out", 0.5) * 100)}%)`);
  assert.deepEqual([ring.type, ring.stroke.toLowerCase(), ring.fillEnabled, ring.penOrder, ring.animations[0].to.strokeEnd], ["path", "#ff0000", false, "sequence", 1]);
  const frame = async (t) => readImage(Buffer.from((await agent("look", { project: "ring", scene: "main", mode: "frame", t, width: 480 })).images[0].data, "base64"));
  const red = ([r, g, b]) => r > 150 && g < 90 && b < 90, white = ([r, g, b]) => r > 150 && g > 150 && b > 150;
  const drawn = await frame(1.5);
  const where = (test) => { const found = []; for (let y = 0; y < 240; y += 1) for (let x = 0; x < 480; x += 1) if (test(drawn.pixel(x, y))) found.push([x, y]); return found; };
  const ink = where(white), mark = where(red);
  const box = (points) => ({ left: Math.min(...points.map(([x]) => x)), right: Math.max(...points.map(([x]) => x)), top: Math.min(...points.map(([, y]) => y)), bottom: Math.max(...points.map(([, y]) => y)) });
  const text = box(ink), loop = box(mark);
  // The ring is drawn on every side of the text, and none of it lands on the letters' box.
  assert.ok(loop.left < text.left && loop.right > text.right && loop.top < text.top && loop.bottom > text.bottom, `ring ${JSON.stringify(loop)} around text ${JSON.stringify(text)}`);
  assert.equal(mark.filter(([x, y]) => x >= text.left && x <= text.right && y >= text.top && y <= text.bottom).length, 0, "no ring pixel on the text");
  // Half way through the draw-on only part of the ring shows.
  const half = await frame(0.6);
  let shown = 0;
  for (const [x, y] of mark) if (red(half.pixel(x, y))) shown += 1;
  assert.ok(shown > mark.length * 0.15 && shown < mark.length * 0.85, `half drawn: ${shown} of ${mark.length} px`);
  // The same seed draws the same path, another seed another.
  const again = await agent("edit", { project: "ring", ops: [{ op: "update_layer", layer: "ring", properties: { doodle: { kind: "circle", around: "title", pad: 10, seed: 3 } } }] });
  assert.equal(again.isError, undefined, again.text);
  assert.equal((await layers()).find((layer) => layer.name === "ring").path, ring.path);
  await agent("edit", { project: "ring", ops: [{ op: "update_layer", layer: "ring", properties: { doodle: { kind: "circle", around: "title", pad: 10, seed: 4 } } }] });
  assert.notEqual((await layers()).find((layer) => layer.name === "ring").path, ring.path);
  const wrong = await agent("edit", { project: "ring", ops: [{ op: "update_layer", layer: "title", properties: { doodle: "underline" } }] });
  assert.match(wrong.text, /doodle draws a path layer/);
  // An easing the agent names is kept.
  const named = await agent("edit", { project: "ring", ops: [{ op: "add_animation", layer: "ring", preset: "trim", start: 1.2, duration: 0.5, easing: "linear" }] });
  assert.equal(named.isError, undefined, named.text);
  assert.doesNotMatch(named.text, /hand's speed/);
  assert.equal((await layers()).find((layer) => layer.name === "ring").animations.at(-1).easing, "linear");
});

test("poses reach the agent: a doodle's seeded variants loop on twos, look draws what export does, and Lottie holds a key a drawing", async () => {
  const document = parseDocument(createDocument({ id: "poses", name: "poses", scenes: [createScene({ id: "main", name: "Main", width: 320, height: 160, duration: 2, background: "#000000" })] }));
  assert.equal((await server.api("/api/projects", { method: "POST", body: { document } })).status, 201);
  const made = await agent("edit", { project: "poses", ops: [{ op: "add_layer", layerType: "path", name: "arrow",
    properties: { x: 40, y: 20, width: 240, height: 120, doodle: { kind: "arrow", poses: 3 }, poses: { every: 0.25 }, stroke: "#ffffff" } }] });
  assert.equal(made.isError, undefined, made.text);
  assert.match(made.text, /3 poses, one every 0.25 s/);
  assert.match((await agent("library", { topic: "rules", name: "poses" })).text, /pingpong/);
  assert.doesNotMatch((await agent("check", { project: "poses" })).text, /held_static/, "a looping drawing is motion");
  const scene = parseDocument((await (await server.api("/api/projects/poses")).json()).document).scenes[0];
  const arrow = scene.layers[0];
  assert.deepEqual([arrow.frameRate, arrow.animations[0].keys.length, arrow.animations[0].behavior.loop.mode], [12, 4, "cycle"]);
  const look = async (t) => readImage(Buffer.from((await agent("look", { project: "poses", scene: "main", mode: "frame", t, width: 320 })).images[0].data, "base64"));
  const same = (a, b) => Array.from({ length: a.height }, (_, y) => Array.from({ length: a.width }, (_, x) => a.pixel(x, y).join() === b.pixel(x, y).join()).every(Boolean)).every(Boolean);
  // 0.3 and 0.32 s are one drawing (1/12 s steps); 0.4 s is the next in-between.
  const held = await look(0.3);
  assert.ok(same(held, await look(0.32)), "a drawing holds for its step");
  assert.ok(!same(held, await look(0.4)), "the next step draws a new in-between");
  assert.ok(same(held, await readImage((await exportScene(scene, { format: "png", time: 0.3, width: 320 })).buffer)), "look and export draw the same in-between");
  // Lottie at 24 fps: the pen outline is a held key a drawing, every second frame.
  const lottie = JSON.parse((await exportScene(scene, { format: "lottie", fps: 24, width: 320, height: 160 })).buffer.toString("utf8"));
  const pens = [];
  const walk = (value) => { if (Array.isArray(value)) value.forEach(walk); else if (value && typeof value === "object") { if (value.ty === "gr" && / Pen$/.test(value.nm)) pens.push(value); Object.values(value).forEach(walk); } };
  walk(lottie.layers);
  const keys = pens.flatMap((group) => group.it).filter((item) => item.ty === "sh").flatMap((shape) => shape.ks.k);
  assert.ok(keys.length > 10 && keys.every((key) => key.h === 1 && key.t % 2 === 0), `held keys on even frames: ${keys.map((key) => key.t).slice(0, 12)}`);
});

test("a hatch fill reaches the agent: edit sets fillStyle, look draws fill-colored strokes inside the shape and none outside it, and export draws the same pixels", async () => {
  const document = parseDocument(createDocument({ id: "hatch", name: "hatch", scenes: [createScene({ id: "main", name: "Main", width: 320, height: 200, duration: 2, background: "#000000" })] }));
  assert.equal((await server.api("/api/projects", { method: "POST", body: { document } })).status, 201);
  const made = await agent("edit", { project: "hatch", ops: [{ op: "add_layer", layerType: "ellipse", name: "disc", properties: { x: 60, y: 20, width: 200, height: 160,
    fill: "#ff0000", fillStyle: "crosshatch", hatchGap: 12, hatchAngle: -30, penSeed: 2 } }] });
  assert.equal(made.isError, undefined, made.text);
  const saved = parseDocument((await (await server.api("/api/projects/hatch")).json()).document);
  const disc = saved.scenes[0].layers.find((layer) => layer.name === "disc");
  assert.deepEqual([disc.fillStyle, disc.hatchGap, disc.hatchAngle], ["crosshatch", 12, -30]);
  assert.match((await agent("library", { topic: "rules", name: "hatch" })).text, /hatchGap/);
  const refused = await agent("edit", { project: "hatch", ops: [{ op: "update_layer", layer: "disc", properties: { fillStyle: "stripes" } }] });
  assert.match(refused.text, /fillStyle: must be[^]*crosshatch/);
  const frame = await agent("look", { project: "hatch", scene: "main", mode: "frame", t: 0, width: 320 });
  assert.equal(frame.isError, undefined, frame.text);
  const image = await readImage(Buffer.from(frame.images[0].data, "base64"));
  const count = (test) => {
    let n = 0;
    for (let y = 0; y < image.height; y += 1) for (let x = 0; x < image.width; x += 1) if (image.pixel(x, y)[0] > 100 && test(x, y)) n += 1;
    return n;
  };
  // The disc is centered at (160, 100) with radii 100 and 80; the pen reaches under 4 px past its edge.
  const outside = (x, y) => ((x - 160) / 104) ** 2 + ((y - 100) / 84) ** 2 > 1;
  assert.equal(count(outside), 0, "no hatch outside the shape");
  const inside = count((x, y) => !outside(x, y)), area = Math.round(Math.PI * 100 * 80);
  assert.ok(inside > area * 0.08 && inside < area * 0.6, `lines fill part of the disc (${inside} of ${area} px)`);
  const exported = await readImage((await exportScene(saved.scenes[0], { format: "png", time: 0, width: 320 })).buffer);
  const same = Array.from({ length: image.height }, (_, y) => Array.from({ length: image.width }, (_, x) => image.pixel(x, y).join() === exported.pixel(x, y).join()).every(Boolean)).every(Boolean);
  assert.ok(same, "look and export draw the same pixels");
});
