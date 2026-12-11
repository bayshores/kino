// Script layers' frames drawn by the sandboxed Electron worker (script-frames.mjs): pixels from the
// frame's values and progress, pixel ratio, repeatable randomness, no network, the time limit, error
// phases, empty frames, image inputs and WebGL. All tests share one worker process.
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { after, test } from "node:test";
import { createCanvas, loadImage } from "@napi-rs/canvas";
import { createScriptRenderer } from "./script-frames.mjs";
import { checkGlbModel, gltfRefusal } from "./glb-model.mjs";
import { lacksWebgl, CUBE_SCRIPT, makeGlb } from "./glb.test.support.mjs";
import { checkRiveFile } from "./rive-file.mjs";
import { RIVE_PLAYER_SCRIPT } from "../engine/rivePlayer.js";

const require = createRequire(import.meta.url);
function electronSkip() {
  if (process.platform === "linux" && !process.env.DISPLAY && !process.env.WAYLAND_DISPLAY) return "Electron needs a display (CI runs under xvfb-run)";
  try { return existsSync(require("electron")) ? false : "Electron is not installed"; } catch { return "Electron is not installed"; }
}
const skip = electronSkip();
const renderer = createScriptRenderer();
after(() => renderer.close());

const frameAt = (time, values = {}, duration = 2, width = 40, height = 20) =>
  ({ time, duration, progress: Math.min(1, time / duration), values, width, height });

async function pixels(png) {
  const image = await loadImage(png);
  const canvas = createCanvas(image.width, image.height);
  const context = canvas.getContext("2d");
  context.drawImage(image, 0, 0);
  const data = context.getImageData(0, 0, image.width, image.height).data;
  return { width: image.width, height: image.height, at: (x, y) => [...data.subarray((y * image.width + x) * 4, (y * image.width + x) * 4 + 4)] };
}

const BAR = `export default function setup(layer) {
  const ctx = layer.canvas.getContext("2d");
  return function draw(frame) {
    ctx.fillStyle = frame.values.tint.css;
    ctx.fillRect(0, 0, frame.width * frame.progress, frame.height);
  };
}`;
const tint = { r: 1, g: 0, b: 0, a: 1, css: "rgb(255 0 0 / 1)" };

test("a module fills a bar from frame.values and frame.progress, at two times", { skip }, async () => {
  const [early, late] = await renderer.render({ script: BAR, width: 40, height: 20, frames: [frameAt(0.5, { tint }), frameAt(1.5, { tint })] });
  const one = await pixels(early.png), two = await pixels(late.png);
  assert.equal(early.empty, false);
  assert.deepEqual([one.width, one.height], [40, 20]);
  assert.deepEqual(one.at(5, 10), [255, 0, 0, 255]);
  assert.deepEqual(one.at(15, 10), [0, 0, 0, 0], "a quarter of 40 px is 10 px");
  assert.deepEqual(two.at(25, 10), [255, 0, 0, 255]);
  assert.deepEqual(two.at(35, 10), [0, 0, 0, 0]);
});

test("pixel ratio 2 doubles the PNG with the same drawing code", { skip }, async () => {
  const [frame] = await renderer.render({ script: BAR, width: 40, height: 20, pixelRatio: 2, frames: [frameAt(0.5, { tint })] });
  const picture = await pixels(frame.png);
  assert.deepEqual([picture.width, picture.height], [80, 40]);
  assert.deepEqual(picture.at(18, 30), [255, 0, 0, 255]);
  assert.deepEqual(picture.at(22, 30), [0, 0, 0, 0]);
});

test("a canvas the script sizes a pixel short (three.js floors width times ratio) still gives the frame's size; further off names both sizes", { skip }, async () => {
  // 40 x 20 at ratio 0.333 is 13 x 7 rounded, 13 x 6 floored (as three.js's setSize does).
  const sized = (size) => `export default function setup(layer) {
    layer.canvas.width = ${size}(layer.width * layer.pixelRatio);
    layer.canvas.height = ${size}(layer.height * layer.pixelRatio);
    const ctx = layer.canvas.getContext("2d");
    return () => { ctx.setTransform(1, 0, 0, 1, 0, 0); ctx.fillStyle = "#ff0000"; ctx.fillRect(0, 0, layer.canvas.width, layer.canvas.height); };
  }`;
  const [floored] = await renderer.render({ script: sized("Math.floor"), width: 40, height: 20, pixelRatio: 0.333, frames: [frameAt(0.5)] });
  assert.ok(floored.png, floored.error?.message);
  const picture = await pixels(floored.png);
  assert.deepEqual([picture.width, picture.height], [13, 7]);
  assert.deepEqual(picture.at(12, 6), [255, 0, 0, 255], "the picture is scaled to the frame, no empty row");
  const [doubled] = await renderer.render({ script: sized("2 * Math.round"), width: 40, height: 20, pixelRatio: 0.333, frames: [frameAt(0.5)] });
  assert.match(doubled.error.message, /^The script made layer\.canvas 26 by 14 pixels where this frame is 13 by 7 \(layer\.width and layer\.height times layer\.pixelRatio\)/);
  assert.equal(doubled.error.time, 0.5);
});

test("Math.random, Date.now and performance.now give the same picture again and in reverse order", { skip }, async () => {
  const script = `export default function setup(layer) {
    const ctx = layer.canvas.getContext("2d");
    return (frame) => {
      if (Date.now() !== frame.time * 1000 || performance.now() !== frame.time * 1000) throw new Error("clock");
      ctx.fillStyle = "#fff";
      for (let i = 0; i < 30; i += 1) ctx.fillRect(Math.random() * 40, Math.random() * 20, 2, 2);
      ctx.fillRect(Date.now() / 100, 0, 1, 1);
    };
  }`;
  const frames = [frameAt(0.25), frameAt(1)];
  const first = await renderer.render({ script, width: 40, height: 20, frames });
  const again = await renderer.render({ script, width: 40, height: 20, frames });
  const reversed = (await renderer.render({ script, width: 40, height: 20, frames: [...frames].reverse() })).reverse();
  for (const result of [...first, ...again, ...reversed]) assert.ok(result.png, result.error?.message);
  assert.ok(!first[0].png.equals(first[1].png), "the two times differ");
  for (const index of [0, 1]) {
    assert.ok(first[index].png.equals(again[index].png));
    assert.ok(first[index].png.equals(reversed[index].png));
  }
});

test("crypto.getRandomValues and randomUUID repeat for the same frame, as Math.random does", { skip }, async () => {
  const script = `export default function setup(layer) {
    const ctx = layer.canvas.getContext("2d");
    return () => {
      const bytes = crypto.getRandomValues(new Uint8Array(20));
      ctx.fillStyle = "#fff";
      for (let i = 0; i < 20; i += 1) if (bytes[i] > 127) ctx.fillRect(i * 2, 0, 2, 20);
      if (crypto.randomUUID().length !== 36) throw new Error("uuid");
    };
  }`;
  const [first] = await renderer.render({ script, width: 40, height: 20, frames: [frameAt(0.5)] });
  const [again] = await renderer.render({ script, width: 40, height: 20, frames: [frameAt(0.5)] });
  assert.ok(first.png, first.error?.message);
  assert.equal(first.empty, false);
  assert.ok(first.png.equals(again.png));
});

test("a clip, a style and an open path one frame leaves never reach the next frame", { skip }, async () => {
  // The first frame (time 0) clips to a corner and leaves a red fill and a path open; any later
  // frame only fills, so a leak would show as a clipped or red picture.
  const script = `export default function setup(layer) {
    const ctx = layer.canvas.getContext("2d");
    return (frame) => {
      if (frame.time === 0) {
        ctx.save(); ctx.beginPath(); ctx.rect(0, 0, 4, 4); ctx.clip();
        ctx.fillStyle = "#ff0000"; ctx.globalAlpha = 0.5; ctx.beginPath(); ctx.rect(0, 0, 40, 20);
        return;
      }
      ctx.fill();
      ctx.fillStyle = ctx.fillStyle === "#000000" ? "#00ff00" : "#0000ff";
      ctx.fillRect(0, 0, 40, 20);
    };
  }`;
  const [, later] = await renderer.render({ script, width: 40, height: 20, frames: [frameAt(0), frameAt(1)] });
  const picture = await pixels(later.png);
  assert.deepEqual(picture.at(30, 15), [0, 255, 0, 255], "full size, opaque, default fill style");
});

test("the network is out of reach: fetch, WebSocket and an image fail and no request leaves the session", { skip }, async () => {
  const script = `export default function setup(layer) {
    const ctx = layer.canvas.getContext("2d");
    return async () => {
      let reached = false;
      try { await fetch("https://example.com/kino-script-test"); reached = true; } catch {}
      await new Promise((done) => {
        try {
          const socket = new WebSocket("wss://example.com/kino-script-test");
          socket.onopen = () => { reached = true; done(); };
          socket.onerror = socket.onclose = done;
        } catch { done(); }
      });
      try { await createImageBitmap(await (await fetch("http://127.0.0.1:9/x.png")).blob()); reached = true; } catch {}
      ctx.fillStyle = reached ? "#f00" : "#0f0";
      ctx.fillRect(0, 0, 40, 20);
    };
  }`;
  const [frame] = await renderer.render({ script, width: 40, height: 20, frames: [frameAt(0)] });
  assert.deepEqual((await pixels(frame.png)).at(1, 1), [0, 255, 0, 255], frame.error?.message);
  const seen = await renderer.networkLog();
  const outside = seen.allowed.filter((url) => !/^(kino-script:\/\/app\/(host|frame)\.html|blob:|data:)/.test(url));
  assert.deepEqual(outside, [], "only the worker's own pages and in-memory URLs were let through");
  assert.ok(seen.allowed.some((url) => url.startsWith("kino-script://app/frame.html")), "the session hook saw the page's own requests");
});

test("the module cannot reach the page around it, Node, storage, new windows or another page", { skip }, async () => {
  const script = `export default function setup(layer) {
    const ctx = layer.canvas.getContext("2d");
    const reached = [];
    const tries = {
      parent: () => parent.document.title, top: () => top.location.href, opener: () => opener.document,
      storage: () => localStorage.length, cookie: () => document.cookie, idb: () => indexedDB.open("x"),
    };
    for (const [name, attempt] of Object.entries(tries)) { try { attempt(); reached.push(name); } catch {} }
    if (typeof require !== "undefined" || typeof process !== "undefined") reached.push("node");
    try { if (window.open("https://example.com/")) reached.push("window"); } catch {}
    try { top.location.href = "https://example.com/"; reached.push("navigate"); } catch {}
    return () => { if (reached.length) throw new Error("reached " + reached.join(", ")); ctx.fillRect(0, 0, 4, 4); };
  }`;
  const [first] = await renderer.render({ script, width: 40, height: 20, frames: [frameAt(0)] });
  assert.equal(first.empty, false, first.error?.message);
  const leaving = "export default function setup() { location.href = \"https://example.com/\"; return () => {}; }";
  const [left] = await renderer.render({ script: leaving, width: 40, height: 20, frames: [frameAt(0.5)] });
  assert.match(left.error.message, /^The script tried to open another page \(https:\/\/example\.com\/\)/);
  const seen = await renderer.networkLog();
  assert.deepEqual(seen.allowed.filter((url) => /^(https?|wss?|file):/.test(url)), []);
});

test("a draw that never returns fails as too long at its time, and the next render works", { skip }, async () => {
  const script = `export default function setup(layer) {
    const ctx = layer.canvas.getContext("2d");
    return (frame) => { if (frame.time > 1) while (true) {} ctx.fillRect(0, 0, 4, 4); };
  }`;
  const [stuck, after] = await renderer.render({ script, width: 40, height: 20, frames: [frameAt(1.2), frameAt(0.5)] });
  assert.deepEqual(stuck.error, { message: "script took too long at 1.20 s", phase: "draw", time: 1.2 });
  assert.match(after.error.message, /^not drawn/);
  const [next] = await renderer.render({ script, width: 40, height: 20, frames: [frameAt(0.5)] });
  assert.equal(next.empty, false, next.error?.message);
});

test("a syntax error and a thrown error give their message, phase, time and line", { skip }, async () => {
  const [broken] = await renderer.render({ script: "export default function setup(layer) {\n  return (frame => {;\n}", width: 40, height: 20, frames: [frameAt(0.5)] });
  assert.equal(broken.error.phase, "load");
  assert.equal(broken.error.time, 0.5);
  assert.match(broken.error.message, /SyntaxError/);
  assert.equal(typeof broken.error.line, "number");
  const thrower = "export default function setup(layer) {\n  return (frame) => {\n    throw new Error(\"no bar at \" + frame.time);\n  };\n}";
  const [thrown] = await renderer.render({ script: thrower, width: 40, height: 20, frames: [frameAt(0.75)] });
  assert.deepEqual(thrown.error, { message: "no bar at 0.75", phase: "draw", time: 0.75, line: 3, column: 11 });
});

test("a module that draws nothing reports an empty frame", { skip }, async () => {
  const script = "export default function setup(layer) { layer.canvas.getContext(\"2d\"); return () => {}; }";
  const [frame] = await renderer.render({ script, width: 40, height: 20, frames: [frameAt(0)] });
  assert.equal(frame.empty, true);
});

test("an image input arrives as an ImageBitmap the module can draw", { skip }, async () => {
  const canvas = createCanvas(4, 4);
  const context = canvas.getContext("2d");
  context.fillStyle = "#0000ff";
  context.fillRect(0, 0, 4, 4);
  const script = `export default function setup(layer) {
    const ctx = layer.canvas.getContext("2d");
    return (frame) => {
      if (!(frame.values.photo instanceof ImageBitmap)) throw new Error("not a bitmap");
      ctx.drawImage(frame.values.photo, 0, 0, frame.width, frame.height);
    };
  }`;
  const [frame] = await renderer.render({ script, width: 40, height: 20, frames: [frameAt(0, { photo: null })], images: { photo: canvas.toBuffer("image/png") } });
  assert.deepEqual((await pixels(frame.png)).at(20, 10), [0, 0, 255, 255], frame.error?.message);
});

test("a .glb model input draws with the supplied 3D library: its color, an embedded texture, a turn, no request out", { skip }, async (t) => {
  if (await lacksWebgl(renderer)) return t.skip("webgl2 is not available in the hidden window");
  const at = (time) => ({ ...frameAt(time, { model: null }, 2, 80, 60) });
  const [red, turned] = await renderer.render({ script: CUBE_SCRIPT, width: 80, height: 60, frames: [at(0), at(0.25)], models: { model: makeGlb() } });
  const [one, two] = [await pixels(red.png), await pixels(turned.png)];
  const [r, g, b] = one.at(40, 30);
  assert.ok(r > 150 && g < 60 && b < 60, `the cube's red at the middle, not ${one.at(40, 30)} (${red.error?.message})`);
  assert.deepEqual(one.at(1, 1), [0, 0, 0, 0], "transparent around the cube");
  assert.notDeepEqual(one.at(40, 30), two.at(40, 30), "the turn changes the shading");
  const [again] = await renderer.render({ script: CUBE_SCRIPT, width: 80, height: 60, frames: [at(0)], models: { model: makeGlb() } });
  assert.ok(red.png.equals(again.png), "the same frame gives the same pixels");
  const [textured] = await renderer.render({ script: CUBE_SCRIPT, width: 80, height: 60, frames: [at(0)], models: { model: makeGlb({ texture: "#00ff00" }) } });
  const [tr, tg] = (await pixels(textured.png)).at(40, 30);
  assert.ok(tg > 150 && tr < 60, "the embedded texture's green, read from a blob: URL in the frame");
  const seen = await renderer.networkLog();
  assert.deepEqual(seen.allowed.filter((url) => !/^(kino-script:\/\/app\/(host|frame)\.html|blob:|data:)/.test(url)), []);
  assert.deepEqual(seen.cancelled, []);
});

test("a .glb that needs another file or a decoder is refused at import with the fix", () => {
  assert.deepEqual(checkGlbModel(makeGlb()), { meshes: 1, nodes: 1, materials: 1, images: 0, animations: 0 });
  assert.throws(() => checkGlbModel(makeGlb({ extensionsRequired: ["KHR_draco_mesh_compression"] })), /uses Draco mesh compression.*export the model again as one self-contained \.glb/);
  assert.throws(() => checkGlbModel(makeGlb({ externalUri: "cube.bin" })), /points to another file \(cube\.bin\)/);
  assert.match(gltfRefusal(JSON.stringify({ asset: { version: "2.0" }, buffers: [{ uri: "scene.bin", byteLength: 4 }] })), /^This \.gltf points to other files \(scene\.bin\).*self-contained \.glb/);
});

const truck = readFileSync(new URL("../tests/fixtures/rive/truck.riv", import.meta.url));
const riveAt = (time, values = {}, width = 160, height = 90) =>
  frameAt(time, { file: null, artboard: "", animation: "", speed: 1, fit: "contain", ...values }, 3, width, height);

test("a .riv plays with the bundled Rive player: moments differ, a time repeats after a seek back, pixel ratio 2 is the same picture doubled", { skip }, async () => {
  const [early, late, again] = await renderer.render({ script: RIVE_PLAYER_SCRIPT, width: 160, height: 90, models: { file: truck }, frames: [riveAt(0.5), riveAt(1.5), riveAt(0.5)] });
  assert.equal(early.empty, false, early.error?.message);
  assert.ok(!early.png.equals(late.png), "1.5 s shows another moment");
  assert.ok(early.png.equals(again.png), "0.5 s after 1.5 s gives the same pixels");
  const [doubled] = await renderer.render({ script: RIVE_PLAYER_SCRIPT, width: 160, height: 90, pixelRatio: 2, models: { file: truck }, frames: [riveAt(0.5)] });
  const [big] = await renderer.render({ script: RIVE_PLAYER_SCRIPT, width: 320, height: 180, models: { file: truck }, frames: [riveAt(0.5, {}, 320, 180)] });
  const [one, two] = [await pixels(doubled.png), await pixels(big.png)];
  for (const [x, y] of [[160, 90], [40, 150], [280, 30]]) assert.deepEqual(one.at(x, y), two.at(x, y), `pixel ${x},${y}`);
  const [machine] = await renderer.render({ script: RIVE_PLAYER_SCRIPT, width: 160, height: 90, models: { file: truck }, frames: [riveAt(1, { animation: "drive" })] });
  assert.equal(machine.empty, false, `the state machine "drive" draws: ${machine.error?.message}`);
  const seen = await renderer.networkLog();
  assert.deepEqual(seen.allowed.filter((url) => !/^(kino-script:\/\/app\/(host|frame)\.html|blob:|data:)/.test(url)), []);
});

test("a Rive name the file lacks fails with the names it has; a picture the file would download fails with the fix", { skip }, async () => {
  const [wrong] = await renderer.render({ script: RIVE_PLAYER_SCRIPT, width: 160, height: 90, models: { file: truck }, frames: [riveAt(0, { animation: "run" })] });
  assert.match(wrong.error.message, /artboard "Truck" has no animation or state machine "run"; its animations: "bounce", "idle", "curves"; its state machines: "drive"/);
  const hosted = readFileSync(new URL("../tests/fixtures/rive/hosted_png_asset.riv", import.meta.url));
  const [outside] = await renderer.render({ script: RIVE_PLAYER_SCRIPT, width: 160, height: 90, models: { file: hosted }, frames: [riveAt(0)] });
  assert.match(outside.error.message, /this \.riv loads some\.png from outside the file; in Rive, export it again with its pictures and fonts embedded/);
});

test("a .riv is checked at import: a Rive header of format 7, else one sentence with the fix", () => {
  assert.deepEqual(checkRiveFile(truck), { version: "7.0" });
  assert.throws(() => checkRiveFile(Buffer.from("\x89PNG\r\n\x1a\n0000", "latin1")), /not a Rive file \(\.riv\): it does not start with RIVE/);
  assert.throws(() => checkRiveFile(Buffer.from([0x52, 0x49, 0x56, 0x45, 6, 0, 1, 0])), /uses Rive format 6; kino's player reads format 7/);
  assert.throws(() => checkRiveFile(Buffer.from([0x52, 0x49, 0x56, 0x45, 0x87, 0x80, 0x80, 0x80])), /cut short/);
});

test("a webgl2 context clears to a color, when the hidden window has WebGL 2", { skip }, async (t) => {
  const script = `export default function setup(layer) {
    const gl = layer.canvas.getContext("webgl2");
    if (!gl) throw new Error("no webgl2");
    return () => { gl.clearColor(0, 0, 1, 1); gl.clear(gl.COLOR_BUFFER_BIT); };
  }`;
  const [frame] = await renderer.render({ script, width: 40, height: 20, frames: [frameAt(0)] });
  if (frame.error?.message === "no webgl2") return t.skip("webgl2 is not available in the hidden window");
  t.diagnostic("webgl2 is available in the hidden window");
  assert.deepEqual((await pixels(frame.png)).at(20, 10), [0, 0, 255, 255], frame.error?.message);
});

test("aborting a script render mid-draw stops the stuck worker immediately and unblocks queued renders", async (t) => {
  const { EventEmitter } = await import("node:events");
  const { PassThrough } = await import("node:stream");
  const png4x4 = createCanvas(4, 4).toBuffer("image/png").toString("base64");
  let spawned = 0;
  let killed = 0;
  const fakeSpawn = () => {
    spawned += 1;
    const workerNum = spawned;
    const child = Object.assign(new EventEmitter(), {
      pid: 100000 + workerNum,
      exitCode: null,
      stdin: new PassThrough(),
      stdout: new PassThrough(),
      stderr: new PassThrough(),
      unref() {},
      kill() {
        killed += 1;
        this.exitCode = 1;
        this.emit("exit", 1, "SIGKILL");
        this.emit("close", 1, "SIGKILL");
      },
    });
    queueMicrotask(() => child.stdout.write(`${JSON.stringify({ type: "ready" })}\n`));
    let buf = "";
    child.stdin.setEncoding("utf8");
    child.stdin.on("data", (chunk) => {
      buf += chunk;
      let idx;
      while ((idx = buf.indexOf("\n")) !== -1) {
        const msg = JSON.parse(buf.slice(0, idx));
        buf = buf.slice(idx + 1);
        if (msg.type === "mount") child.stdout.write(`${JSON.stringify({ id: msg.id, ok: true })}\n`);
        // Worker 1 hangs on draw until aborted; worker 2 responds immediately.
        else if (msg.type === "draw" && workerNum > 1) child.stdout.write(`${JSON.stringify({ id: msg.id, ok: true, png: png4x4, empty: false })}\n`);
      }
    });
    return child;
  };
  const custom = createScriptRenderer({ spawn: fakeSpawn, electronExecutable: process.execPath });
  t.after(() => custom.close());
  const controller = new AbortController();
  const started = Date.now();
  const first = custom.render({ script: "export default () => () => {};", width: 4, height: 4, frames: [frameAt(0)], signal: controller.signal });
  const second = custom.render({ script: "export default () => () => {};", width: 4, height: 4, frames: [frameAt(0.5)] });
  setTimeout(() => controller.abort(), 30);
  await assert.rejects(first, { name: "AbortError" });
  assert.ok(Date.now() - started < 2000, "aborted draw returns immediately without waiting for backstop");
  assert.ok(killed >= 1, "stuck worker was stopped on abort");
  const [frame] = await second;
  assert.ok(frame.png, "queued render completes on a fresh worker");
});

test("alternating between 5 scripts across 3 batches mounts each script once with strict isolation", { skip }, async (t) => {
  const multi = createScriptRenderer({ workers: 1, maxSlots: 6 });
  t.after(() => multi.close());
  const palette = [
    ["a", "#ff0000", [255, 0, 0, 255]],
    ["b", "#00ff00", [0, 255, 0, 255]],
    ["c", "#0000ff", [0, 0, 255, 255]],
    ["d", "#ffff00", [255, 255, 0, 255]],
    ["e", "#00ffff", [0, 255, 255, 255]],
  ];
  const makeScript = (id, hex) => `export default function setup(layer) {
    globalThis.__kinoSlotTag = "${id}";
    const ctx = layer.canvas.getContext("2d");
    return (frame) => {
      if (globalThis.__kinoSlotTag !== "${id}") throw new Error("cross-slot state leak: " + globalThis.__kinoSlotTag);
      ctx.fillStyle = "${hex}";
      ctx.fillRect(0, 0, Math.max(4, frame.width * frame.progress), frame.height);
    };
  }`;
  const scripts = palette.map(([id, hex, rgba]) => ({ id, rgba, script: makeScript(id, hex) }));
  for (const batchTimes of [[0.2, 0.4], [0.8, 1.0], [1.4, 1.6]]) {
    for (const item of scripts) {
      const results = await multi.render({ script: item.script, width: 40, height: 20, name: item.id, frames: batchTimes.map((time) => frameAt(time)) });
      for (const result of results) {
        assert.ok(result.png, result.error?.message);
        const pic = await pixels(result.png);
        assert.deepEqual(pic.at(1, 10), item.rgba, `script ${item.id} drew its own isolated color`);
      }
    }
  }
  const stats = multi.stats();
  assert.equal(stats.workersSpawned, 1, "single-worker pool spawns once");
  assert.equal(stats.mounts, 5, "each of the 5 scripts mounted once across 3 batches");
  assert.equal(stats.draws, 30, "5 scripts x 6 frames drawn");
  assert.equal(stats.evictions, 0, "no evictions under maxSlots");
});

test("LRU eviction unmounts the oldest slot past maxSlots and remounts cleanly later", { skip }, async (t) => {
  const lru = createScriptRenderer({ workers: 1, maxSlots: 3 });
  t.after(() => lru.close());
  const solid = (hex) => `export default function setup(layer) {
    const ctx = layer.canvas.getContext("2d");
    return () => { ctx.fillStyle = "${hex}"; ctx.fillRect(0, 0, 40, 20); };
  }`;
  const A = solid("#ff0000"), B = solid("#00ff00"), C = solid("#0000ff"), D = solid("#ffff00");
  const drawOne = async (script, expected) => {
    const [res] = await lru.render({ script, width: 40, height: 20, frames: [frameAt(0.5)] });
    assert.ok(res.png, res.error?.message);
    assert.deepEqual((await pixels(res.png)).at(10, 10), expected);
  };
  await drawOne(A, [255, 0, 0, 255]);
  await drawOne(B, [0, 255, 0, 255]);
  await drawOne(C, [0, 0, 255, 255]);
  assert.equal(lru.stats().mounts, 3);
  assert.equal(lru.stats().evictions, 0);
  // Touch A so B becomes the least-recently-used slot.
  await drawOne(A, [255, 0, 0, 255]);
  assert.equal(lru.stats().mounts, 3, "touching A is a cache hit");
  // Mounting D exceeds maxSlots=3 and evicts B.
  await drawOne(D, [255, 255, 0, 255]);
  assert.equal(lru.stats().mounts, 4);
  assert.equal(lru.stats().evictions, 1);
  assert.equal(lru.stats().cachedSlots, 3);
  // C and A are still cached (zero extra mounts).
  await drawOne(C, [0, 0, 255, 255]);
  await drawOne(A, [255, 0, 0, 255]);
  assert.equal(lru.stats().mounts, 4, "C and A stayed warm after B was evicted");
  // B was evicted, so requesting B remounts cleanly (evicting D).
  await drawOne(B, [0, 255, 0, 255]);
  assert.equal(lru.stats().mounts, 5);
  assert.equal(lru.stats().evictions, 2);
  assert.equal(lru.stats().cachedSlots, 3);
});

test("distinct scripts run in parallel across affinity-routed workers while single-script usage spawns only 1 worker", async (t) => {
  const { EventEmitter } = await import("node:events");
  const { PassThrough } = await import("node:stream");
  const png4x4 = createCanvas(4, 4).toBuffer("image/png").toString("base64");
  const makeFakePool = () => {
    let spawned = 0, closedCount = 0, inFlight = 0, maxInFlight = 0;
    const drawWorkerBySlot = new Map();
    const spawn = () => {
      spawned += 1;
      const workerNum = spawned;
      let exited = false;
      const child = Object.assign(new EventEmitter(), {
        pid: 200000 + workerNum,
        exitCode: null,
        stdin: new PassThrough(),
        stdout: new PassThrough(),
        stderr: new PassThrough(),
        unref() {},
        kill() {
          if (exited) return;
          exited = true;
          closedCount += 1;
          this.exitCode = 0;
          this.emit("exit", 0, null);
          this.emit("close", 0, null);
        },
      });
      child.stdin.on("end", () => child.kill());
      queueMicrotask(() => child.stdout.write(`${JSON.stringify({ type: "ready" })}\n`));
      let buf = "";
      child.stdin.setEncoding("utf8");
      child.stdin.on("data", (chunk) => {
        buf += chunk;
        let idx;
        while ((idx = buf.indexOf("\n")) !== -1) {
          const msg = JSON.parse(buf.slice(0, idx));
          buf = buf.slice(idx + 1);
          if (msg.type === "mount") {
            child.stdout.write(`${JSON.stringify({ id: msg.id, ok: true })}\n`);
          } else if (msg.type === "draw") {
            inFlight += 1;
            if (inFlight > maxInFlight) maxInFlight = inFlight;
            if (!drawWorkerBySlot.has(msg.slot)) drawWorkerBySlot.set(msg.slot, new Set());
            drawWorkerBySlot.get(msg.slot).add(workerNum);
            setTimeout(() => {
              inFlight -= 1;
              if (!exited) child.stdout.write(`${JSON.stringify({ id: msg.id, ok: true, png: png4x4, empty: false })}\n`);
            }, 35);
          }
        }
      });
      return child;
    };
    return { spawn, getSpawned: () => spawned, getClosed: () => closedCount, getMaxInFlight: () => maxInFlight, drawWorkerBySlot };
  };

  // Single script lazily spawns only 1 worker even when called concurrently.
  const singleEnv = makeFakePool();
  const single = createScriptRenderer({ spawn: singleEnv.spawn, electronExecutable: process.execPath, workers: 4 });
  t.after(() => single.close());
  const oneScript = "export default () => () => {};";
  await Promise.all([
    single.render({ script: oneScript, width: 4, height: 4, frames: [frameAt(0)] }),
    single.render({ script: oneScript, width: 4, height: 4, frames: [frameAt(0.5)] }),
  ]);
  assert.equal(single.stats().workersSpawned, 1, "single script spawns only 1 worker");
  assert.equal(single.stats().mounts, 1, "single script mounts once");
  await single.close();
  assert.equal(singleEnv.getClosed(), 1, "single worker exited cleanly on close");

  // 3 distinct scripts run concurrently across 3 workers and stick to their affinity workers on batch 2.
  const multiEnv = makeFakePool();
  const pool = createScriptRenderer({ spawn: multiEnv.spawn, electronExecutable: process.execPath, workers: 3 });
  t.after(() => pool.close());
  const scripts = [0, 1, 2].map((i) => `export default () => () => { /* s${i} */ };`);
  await Promise.all(scripts.map((script) => pool.render({ script, width: 4, height: 4, frames: [frameAt(0)] })));
  assert.equal(pool.stats().workersSpawned, 3, "3 concurrent scripts grow the pool to 3 workers");
  assert.ok(multiEnv.getMaxInFlight() >= 2, `distinct scripts ran in parallel (maxInFlight=${multiEnv.getMaxInFlight()})`);
  assert.equal(pool.stats().mounts, 3);
  await Promise.all(scripts.map((script) => pool.render({ script, width: 4, height: 4, frames: [frameAt(0.5)] })));
  assert.equal(pool.stats().mounts, 3, "batch 2 hit cached slots on each script's affinity worker");
  for (const workers of multiEnv.drawWorkerBySlot.values()) {
    assert.equal(workers.size, 1, "each script always routed to the same affinity worker");
  }
  await pool.close();
  assert.equal(multiEnv.getClosed(), 3, "all 3 workers exited cleanly with zero leaks");
  assert.equal(pool.stats().activeWorkers, 0);
});
